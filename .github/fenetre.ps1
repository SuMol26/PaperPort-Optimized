# Trouve la vraie fenêtre du programme. `MainWindowHandle` ne convient pas : la boucle
# d'événements crée d'abord une fenêtre technique, vide, que Windows compte comme principale.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class Fenetre {
    delegate bool Visite(IntPtr w, IntPtr p);
    [DllImport("user32.dll")] static extern bool EnumWindows(Visite v, IntPtr p);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder s, int n);
    public static IntPtr Trouve(int processus) {
        IntPtr trouvee = IntPtr.Zero;
        EnumWindows((w, p) => {
            uint pid; GetWindowThreadProcessId(w, out pid);
            var titre = new StringBuilder(64); GetWindowText(w, titre, 64);
            if (pid == processus && IsWindowVisible(w) && titre.ToString() == "Liasse") { trouvee = w; return false; }
            return true;
        }, IntPtr.Zero);
        return trouvee;
    }
}
'@

function Wait-Window($app) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt 60) {
        if ($app.HasExited) { throw "Le programme s'est arrêté (code $($app.ExitCode))." }
        $window = [Fenetre]::Trouve($app.Id)
        if ($window -ne 0) { return $window }
        Start-Sleep -Milliseconds 5
    }
    throw 'Aucune fenêtre après 60 secondes.'
}

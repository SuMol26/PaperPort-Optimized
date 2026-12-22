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
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr w, uint message, IntPtr a, IntPtr b);
    // Ce que fait la croix : WM_CLOSE.
    public static void Ferme(IntPtr w) { PostMessage(w, 0x10, IntPtr.Zero, IntPtr.Zero); }
    public static IntPtr Trouve(int processus, string nom) {
        IntPtr trouvee = IntPtr.Zero;
        EnumWindows((w, p) => {
            uint pid; GetWindowThreadProcessId(w, out pid);
            var titre = new StringBuilder(128); GetWindowText(w, titre, 128);
            if (pid == processus && IsWindowVisible(w) && titre.ToString() == nom) { trouvee = w; return false; }
            return true;
        }, IntPtr.Zero);
        return trouvee;
    }
}
'@

function Wait-Window($app, $title = 'Liasse') {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt 60) {
        if ($app.HasExited) { throw "Le programme s'est arrêté (code $($app.ExitCode))." }
        $window = [Fenetre]::Trouve($app.Id, $title)
        if ($window -ne 0) { return $window }
        Start-Sleep -Milliseconds 5
    }
    throw "Aucune fenêtre « $title » après 60 secondes."
}

# Mesure la fluidité du programme livré comme la ressent la main : délai entre l'arrivée de
# la souris sur un bouton et son changement à l'écran, puis retard de la fenêtre qu'on déplace.
$ErrorActionPreference = 'Stop'
. ./.github/fenetre.ps1
Remove-Item Env:LIASSE_PDFIUM_DIR -ErrorAction Ignore
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;

public static class Fluidite {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w, out Rect r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr w, ref Point p);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr w);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr w, uint m, IntPtr a, IntPtr b);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr w);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);

    [DllImport("user32.dll")] static extern bool ReleaseDC(IntPtr w, IntPtr dc);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr w, out Rect r);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr w, int how);
    [DllImport("gdi32.dll")] static extern bool PatBlt(IntPtr dc, int x, int y, int cx, int cy, uint how);
    [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint action, uint a, IntPtr b, uint c);

    static string Resume(List<double> v) {
        if (v.Count == 0) return "aucune mesure";
        v.Sort();
        return string.Format("{0:F0} ms (médiane), {1:F0} ms (pire sur {2})", v[v.Count / 2], v[v.Count - 1], v.Count);
    }

    public static void Place(IntPtr w) {
        SetProcessDPIAware();
        // Sans ce réglage, Windows ne déplace qu'un cadre jusqu'au relâchement du bouton.
        SystemParametersInfo(0x25, 1, IntPtr.Zero, 2);
        SetWindowPos(w, new IntPtr(-1), 20, 20, 900, 640, 0x40);
        SetForegroundWindow(w);
        Thread.Sleep(300);
    }

    public static void Ferme(IntPtr w) { PostMessage(w, 0x10, IntPtr.Zero, IntPtr.Zero); }

    // Part de la fenêtre qui est noire, en pour cent : rien ne l'est en thème clair.
    public static int Noir(IntPtr w) {
        Rect r; GetClientRect(w, out r);
        var o = new Point(); ClientToScreen(w, ref o);
        IntPtr dc = GetDC(IntPtr.Zero);
        int noirs = 0, tous = 0;
        for (int y = 4; y < r.B; y += 12) for (int x = 4; x < r.R; x += 12) {
            tous++;
            if (GetPixel(dc, o.X + x, o.Y + y) == 0) noirs++;
        }
        ReleaseDC(IntPtr.Zero, dc);
        return noirs * 100 / tous;
    }

    // Le contenu disparaît, comme après une veille, puis la souris passe sur un bouton.
    public static int[] Perdue(IntPtr w) {
        Rect r; GetClientRect(w, out r);
        var o = new Point(); ClientToScreen(w, ref o);
        SetCursorPos(o.X + 60, o.Y + 420); Thread.Sleep(2500);
        IntPtr dc = GetDC(w);
        PatBlt(dc, 0, 0, r.R, r.B, 0x42);
        ReleaseDC(w, dc);
        Thread.Sleep(200);
        int perdu = Noir(w);
        SetCursorPos(o.X + 30, o.Y + 72); Thread.Sleep(2500);
        return new[] { perdu, Noir(w) };
    }

    public static int Reduite(IntPtr w) {
        ShowWindow(w, 6); Thread.Sleep(2000);
        ShowWindow(w, 9); Thread.Sleep(2000);
        return Noir(w);
    }

    public static string Survol(IntPtr w, int essais) {
        var o = new Point(); ClientToScreen(w, ref o);
        IntPtr dc = GetDC(IntPtr.Zero);
        var delais = new List<double>();
        int perdus = 0;
        for (int i = 0; i < essais * 2; i++) {
            uint avant = GetPixel(dc, o.X + 15, o.Y + 72);
            var t = Stopwatch.StartNew();
            // Premier bouton du ruban, puis le volet des dossiers.
            if (i % 2 == 0) SetCursorPos(o.X + 30, o.Y + 72); else SetCursorPos(o.X + 60, o.Y + 420);
            while (GetPixel(dc, o.X + 15, o.Y + 72) == avant && t.ElapsedMilliseconds < 1000) { }
            if (t.ElapsedMilliseconds < 1000) delais.Add(t.Elapsed.TotalMilliseconds); else perdus++;
            Thread.Sleep(37 + i % 7 * 5);
        }
        return Resume(delais) + (perdus > 0 ? ", " + perdus + " sans changement" : "");
    }

    public static string Deplacement(IntPtr w) {
        Rect r; GetWindowRect(w, out r);
        int x0 = r.L + 300, y0 = r.T + 12;
        SetCursorPos(x0, y0); Thread.Sleep(200);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(30);
        var total = Stopwatch.StartNew();
        var retards = new List<double>();
        int course = 0;
        for (int i = 1; i <= 60; i++) {
            int dx = (i <= 30 ? i : 60 - i) * 4;
            SetCursorPos(x0 + dx, y0 + dx / 2);
            var t = Stopwatch.StartNew();
            Rect n;
            do { GetWindowRect(w, out n); } while (Math.Abs(n.L - r.L - dx) > 1 && t.ElapsedMilliseconds < 500);
            retards.Add(t.Elapsed.TotalMilliseconds);
            course = Math.Max(course, n.L - r.L);
            Thread.Sleep(8);
        }
        mouse_event(4, 0, 0, 0, UIntPtr.Zero);
        Thread.Sleep(300);
        return Resume(retards) + ", course de " + course + " px sur 120";
    }
}
'@

$docs = (Resolve-Path essai/documents).Path
"`n### Fluidité (machine sans carte graphique)`n`n| Geste | Délai |`n|---|---|" | Add-Content $env:GITHUB_STEP_SUMMARY
$process = Start-Process powershell.exe '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File .github/temoin.ps1' -PassThru
$w = Wait-Window $process
[Fluidite]::Place($w)
Start-Sleep -Seconds 2
$lines = @("| Survol, fenêtre Windows ordinaire | $([Fluidite]::Survol($w, 30)) |",
    "| Déplacement, fenêtre Windows ordinaire | $([Fluidite]::Deplacement($w)) |")
$lines | ForEach-Object { Write-Host $_ }
$lines | Add-Content $env:GITHUB_STEP_SUMMARY
Stop-Process $process

Get-CimInstance Win32_Processor | ForEach-Object { Write-Host "PROCESSEUR $($_.Name), $($_.NumberOfLogicalProcessors) coeurs" }
$data = "$PWD/essai/reglages-fluidite"
New-Item -ItemType Directory -Force $data | Out-Null
$env:LIASSE_DATA_DIR = $data
@{ roots = @(@{ path = $docs; color = 0 }); theme = 'Light' } | ConvertTo-Json -Depth 4 |
    Set-Content -Encoding utf8NoBOM "$data/reglages.json"
# Sans carte graphique, la vitesse dépend du processeur attribué : on ne compare que des
# mesures d'un même passage, et plusieurs tours.
foreach ($tour in 1..3) {
    $app = Start-Process -FilePath 'paquet/Liasse/liasse.exe' -PassThru
    $w = Wait-Window $app
    [Fluidite]::Place($w)
    Start-Sleep -Seconds $(if ($tour -eq 1) { 10 } else { 2 })
    $lines = @("| Survol d'un bouton, tour $tour | $([Fluidite]::Survol($w, 15)) |",
        "| Retard de la fenêtre déplacée, tour $tour | $([Fluidite]::Deplacement($w)) |")
    $lines | ForEach-Object { Write-Host $_ }
    $lines | Add-Content $env:GITHUB_STEP_SUMMARY
    if ($tour -eq 1) {
        $perdue = [Fluidite]::Perdue($w)
        $reduite = [Fluidite]::Reduite($w)
        $line = "| Zones noires : contenu effacé, puis après un survol, puis fenêtre réduite et rétablie | $($perdue[0]) %, $($perdue[1]) %, $reduite % |"
        Write-Host $line
        $line | Add-Content $env:GITHUB_STEP_SUMMARY
        if ($perdue[0] -lt 50) { throw "L'essai n'a pas effacé la fenêtre." }
        if ($perdue[1] -gt 3 -or $reduite -gt 3) { throw 'La fenêtre garde des zones noires.' }
    }
    [Fluidite]::Ferme($w)
    if (-not $app.WaitForExit(15000)) { $app.Kill(); throw 'La fenêtre ne se ferme pas.' }
}

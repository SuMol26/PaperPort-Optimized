# Lance le programme livré sur un vrai Windows, photographie l'écran et relève la mémoire.
$ErrorActionPreference = 'Stop'
Remove-Item Env:LIASSE_PDFIUM_DIR
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force captures, essai/reglages | Out-Null
$docs = (Resolve-Path essai/documents).Path
$env:LIASSE_DATA_DIR = (Resolve-Path essai/reglages).Path
@{ roots = @(@{ path = $docs; color = 0 }); theme = 'Light' } | ConvertTo-Json -Depth 4 |
    Set-Content -Encoding utf8NoBOM "$env:LIASSE_DATA_DIR/reglages.json"

function Test-App($name, $arguments) {
    $start = @{ FilePath = 'paquet/Liasse/liasse.exe'; PassThru = $true }
    if ($arguments) { $start.ArgumentList = $arguments }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $app = Start-Process @start
    while (-not $app.HasExited -and $app.MainWindowHandle -eq 0 -and $clock.Elapsed.TotalSeconds -lt 60) {
        Start-Sleep -Milliseconds 10
        $app.Refresh()
    }
    if ($app.HasExited) { throw "Le programme s'est arrêté (code $($app.ExitCode))." }
    if ($app.MainWindowHandle -eq 0) { throw "Aucune fenêtre après 60 secondes." }
    $opened = $clock.ElapsedMilliseconds
    Start-Sleep -Seconds 12
    $app.Refresh()
    if ($app.HasExited) { throw "Le programme s'est arrêté (code $($app.ExitCode))." }
    $memory = [math]::Round($app.WorkingSet64 / 1MB)
    $before = $app.TotalProcessorTime.TotalMilliseconds
    Start-Sleep -Seconds 5
    $app.Refresh()
    $cpu = [math]::Round(($app.TotalProcessorTime.TotalMilliseconds - $before) / 50, 1)
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
    [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
    $image.Save("$PWD/captures/$name.png")
    # Copie réduite dans le journal, pour voir l'écran sans télécharger les captures.
    $small = New-Object System.Drawing.Bitmap $image, ([int]($screen.Width * 0.8)), ([int]($screen.Height * 0.8))
    $buffer = New-Object IO.MemoryStream
    $small.Save($buffer, [System.Drawing.Imaging.ImageFormat]::Jpeg)
    Write-Host "::group::Capture $name (JPEG en base64)"
    [Convert]::ToBase64String($buffer.ToArray()) -split '(.{4000})' | Where-Object { $_ } | ForEach-Object { Write-Host "CAPTURE $name $_" }
    Write-Host '::endgroup::'
    $line = "| $name | fenêtre en $opened ms | $memory Mo | $cpu % d'un cœur au repos |"
    Write-Host $line
    $line | Add-Content $env:GITHUB_STEP_SUMMARY
    $app.CloseMainWindow() | Out-Null
    if (-not $app.WaitForExit(15000)) { $app.Kill(); throw 'La fenêtre ne se ferme pas.' }
}

"`n### Programme livré`n`n| Écran | Démarrage | Mémoire | Processeur |`n|---|---|---|---|" | Add-Content $env:GITHUB_STEP_SUMMARY
Test-App 'bureau' $null
Test-App 'visionneuse' "`"$docs\Document 0001.pdf`""

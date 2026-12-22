# Lance le programme livré sur un vrai Windows, photographie l'écran et relève la mémoire.
$ErrorActionPreference = 'Stop'
. ./.github/fenetre.ps1
Remove-Item Env:LIASSE_PDFIUM_DIR
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force captures, essai/reglages | Out-Null
$docs = (Resolve-Path essai/documents).Path
$env:LIASSE_DATA_DIR = (Resolve-Path essai/reglages).Path
# D'autres documents, pour voir leurs aperçus et leurs icônes.
'bonjour' | Set-Content "$docs/A lire.txt"
Add-Type -AssemblyName System.IO.Compression.FileSystem
$word = [IO.Compression.ZipFile]::Open("$docs/Bail.docx", 'Create')
$writer = New-Object IO.StreamWriter ($word.CreateEntry('word/document.xml').Open())
$line = '<w:p><w:r><w:t>Le loyer est payable le premier jour de chaque mois, charges comprises.</w:t></w:r></w:p>'
$writer.Write('<w:document><w:body><w:p><w:pPr><w:pStyle w:val="Titre"/></w:pPr><w:r><w:t>Contrat de location</w:t></w:r></w:p>' + ($line * 12) + '</w:body></w:document>')
$writer.Dispose(); $word.Dispose()

# Un PaperPort comme sur un vrai PC : l'application doit retrouver seule ses dossiers.
$desktops = 'HKCU:\Software\ScanSoft\PaperPort Desktop Group\Desktops'
$autre = (New-Item -ItemType Directory -Force "$docs/../classeur").FullName
New-Item -Force "$desktops\Desktop0", "$desktops\Desktop1", "$desktops\Desktop2" | Out-Null
Set-ItemProperty $desktops DesktopOrder '1,0,2'
Set-ItemProperty "$desktops\Desktop0" -Name Path -Value "$autre\"
Set-ItemProperty "$desktops\Desktop0" -Name Name -Value ''
Set-ItemProperty "$desktops\Desktop1" -Name Path -Value "$docs\"
Set-ItemProperty "$desktops\Desktop1" -Name Name -Value 'Mes papiers'
Set-ItemProperty "$desktops\Desktop2" -Name Path -Value 'C:\Dossier disparu\'
Set-ItemProperty "$desktops\Desktop2" -Name Name -Value 'Disparu'
@{ theme = 'Light' } | ConvertTo-Json -Depth 4 |
    Set-Content -Encoding utf8NoBOM "$env:LIASSE_DATA_DIR/reglages.json"

function Test-App($name, $arguments, $document) {
    $start = @{ FilePath = 'paquet/Liasse/liasse.exe'; PassThru = $true }
    if ($arguments) { $start.ArgumentList = $arguments }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $app = Start-Process @start
    $desk = Wait-Window $app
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
    if ($document) {
        # La croix du document ne doit fermer que lui.
        [Fenetre]::Ferme((Wait-Window $app $document))
        Start-Sleep -Seconds 2
        $app.Refresh()
        if ($app.HasExited) { throw "Fermer le document a fermé l'application." }
        if ([Fenetre]::Trouve($app.Id, $document) -ne 0) { throw 'Le document ne se ferme pas.' }
        if ([Fenetre]::Trouve($app.Id, 'Liasse') -eq 0) { throw 'Le bureau a disparu.' }
        Write-Host 'FENÊTRES : le document se ferme seul, le bureau reste.'
    }
    [Fenetre]::Ferme($desk)
    if (-not $app.WaitForExit(15000)) { $app.Kill(); throw 'La fenêtre ne se ferme pas.' }
}

"`n### Programme livré`n`n| Écran | Démarrage | Mémoire | Processeur |`n|---|---|---|---|" | Add-Content $env:GITHUB_STEP_SUMMARY
Test-App 'bureau' $null $null
$found = (Get-Content "$env:LIASSE_DATA_DIR/reglages.json" | ConvertFrom-Json).roots | ForEach-Object { "$($_.path)|$($_.name)" }
if (($found -join ';') -ne "$docs|Mes papiers;$autre|") { throw "Dossiers PaperPort mal retrouvés : $($found -join ';')" }
Write-Host 'DOSSIERS PAPERPORT : retrouvés, dans leur ordre.'
Test-App 'visionneuse' "`"$docs\Document 0001.pdf`"" 'Document 0001.pdf — Liasse'
# Les mesures qui suivent partent d'un PC sans PaperPort.
Remove-Item -Recurse 'HKCU:\Software\ScanSoft'

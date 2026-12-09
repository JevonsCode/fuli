# Packages the FULI NEXT Windows x64 portable folder: fuli-daemon (background service and
# tray icon), fuli (the command AI clients call) and fuli-ui (the window).
# Usage: pwsh -File packaging/windows/build-package.ps1 [-Version "1.0.0-next.11"] [-OutDir "dist-next"]
param(
    [string]$Version = "1.0.0-next.11",
    [string]$OutDir = "dist-next"
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$relDir   = Join-Path $repoRoot "target\release"
$stageDir = Join-Path $repoRoot "$OutDir\FULI-NEXT-windows-x64"
$zipPath  = Join-Path $repoRoot "$OutDir\FULI-NEXT-$Version-windows-x64.zip"
$programs = @("fuli-daemon.exe", "fuli.exe", "fuli-ui.exe")

foreach ($bin in $programs) {
    $p = Join-Path $relDir $bin
    if (-not (Test-Path $p)) {
        throw "Missing release binary $p. Run 'cargo build --release --workspace' first."
    }
}

if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

foreach ($bin in $programs) { Copy-Item (Join-Path $relDir $bin) $stageDir }
Copy-Item (Join-Path $repoRoot "LICENSE") $stageDir
$icon = Join-Path $repoRoot "brand\png\app-icon\fuli-app.ico"
if (Test-Path $icon) { Copy-Item $icon $stageDir }

$readme = @"
FULI NEXT ($Version)
====================

Keep the three programs in this folder together; each one finds the others next to itself.

  1. Run ``fuli.exe start``. It starts the background service and shows the tray icon.
  2. Click the tray icon, or run ``fuli.exe open``, to open the window.
  3. Run ``fuli.exe setup`` to see what connecting FULI to your AI clients would change,
     then ``fuli.exe setup --all --apply`` to do it. ``fuli.exe setup --undo`` takes the last
     change back; ``fuli.exe setup --uninstall`` removes FULI from the clients.
  4. ``fuli.exe status`` says whether FULI is running and which clients it works with.

Closing the window ends fuli-ui.exe; the background service keeps running until
``fuli.exe stop`` or Quit in the tray menu.

FULI NEXT keeps its own data folder and can run beside a released FULI.
"@
Set-Content -Path (Join-Path $stageDir "START-HERE.txt") -Value $readme -Encoding UTF8

if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal

$fi = Get-Item $zipPath
Write-Output ("Packaged Windows portable zip: {0} ({1:N2} MiB)" -f $fi.FullName, ($fi.Length / 1MB))

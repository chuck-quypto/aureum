# Renders scripts/icon/app-icon.html to src-tauri/icons/app-icon.png (1024 px)
# with headless Edge, then regenerates every bundle icon from it.
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\..\.."
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
$png = Join-Path $root 'src-tauri\icons\app-icon.png'
$page = 'file:///' + ((Join-Path $PSScriptRoot 'app-icon.html') -replace '\\', '/')
& $edge --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 `
  --default-background-color=00000000 --window-size=1024,1024 `
  --virtual-time-budget=2000 "--screenshot=$png" $page | Out-Null
if (-not (Test-Path $png)) { throw "Edge did not write $png" }
Push-Location $root
try { npx tauri icon $png -o src-tauri/icons } finally { Pop-Location }

# Builds Vellkite, installs it for this user, adds it to the Start menu, and opens it.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

$program = 'vellkite'
$folder = Join-Path $env:LOCALAPPDATA "Programs\$program"
$app = Join-Path $folder "$program.exe"
$menu = [Environment]::GetFolderPath('Programs')
# The app had another name at first.
$oldFolder = Join-Path $env:LOCALAPPDATA 'Programs\omo-client-gpui'
$oldApp = Join-Path $oldFolder 'omo-client-gpui.exe'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:PATH += ";$HOME\.cargo\bin"
}
# An older build must not be installed if Cargo's settings put the new one elsewhere.
$built = "target\release\$program.exe"
if (Test-Path $built) { Remove-Item $built }
# Cargo reports progress as errors, which would end the script if its output goes to a file.
$ErrorActionPreference = 'Continue'
cargo build --release --locked --target-dir target
$ErrorActionPreference = 'Stop'
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
if (-not (Test-Path $built)) { throw "Cargo did not create $built. Check build.target in your Cargo settings." }

# Windows can't replace a program that is running. Threads keep working in the engine.
$running = Get-Process $program, 'omo-client-gpui' -ErrorAction SilentlyContinue |
    Where-Object Path -in $app, $oldApp
if ($running) {
    $running | Stop-Process
    $running | Wait-Process -Timeout 10
}

New-Item -ItemType Directory -Force $folder | Out-Null
# Windows can keep the file locked for a moment after the program ended.
$deadline = (Get-Date).AddSeconds(10)
while ($true) {
    try {
        Copy-Item $built $app -Force
        break
    } catch [IO.IOException] {
        if ((Get-Date) -gt $deadline) { throw }
        Start-Sleep -Milliseconds 200
    }
}

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $menu 'Vellkite.lnk'))
$shortcut.TargetPath = $app
$shortcut.WorkingDirectory = $HOME
$shortcut.Save()

# Removes the app under its old name. Its settings are elsewhere and stay.
foreach ($old in $oldApp, (Join-Path $menu 'omo client.lnk')) {
    if (Test-Path $old) { Remove-Item $old -ErrorAction Continue }
}
if ((Test-Path $oldFolder) -and -not (Get-ChildItem $oldFolder -Force)) { Remove-Item $oldFolder }

Start-Process $app -WorkingDirectory $HOME
"Installed Vellkite in $folder"

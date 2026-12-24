# Builds omo client, installs it for this user, adds it to the Start menu, and opens it.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

$program = 'omo-client-gpui'
$folder = Join-Path $env:LOCALAPPDATA "Programs\$program"
$app = Join-Path $folder "$program.exe"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:PATH += ";$HOME\.cargo\bin"
}
# Cargo reports progress as errors, which would end the script if its output goes to a file.
$ErrorActionPreference = 'Continue'
cargo build --release --locked
$ErrorActionPreference = 'Stop'
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

# Windows can't replace a program that is running. Threads keep working in the engine.
$running = Get-Process $program -ErrorAction SilentlyContinue | Where-Object Path -eq $app
if ($running) {
    $running | Stop-Process
    $running | Wait-Process -Timeout 10
}

New-Item -ItemType Directory -Force $folder | Out-Null
# Windows can keep the file locked for a moment after the program ended.
$deadline = (Get-Date).AddSeconds(10)
while ($true) {
    try {
        Copy-Item "target\release\$program.exe" $app -Force
        break
    } catch [IO.IOException] {
        if ((Get-Date) -gt $deadline) { throw }
        Start-Sleep -Milliseconds 200
    }
}

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut(
    (Join-Path ([Environment]::GetFolderPath('Programs')) 'omo client.lnk'))
$shortcut.TargetPath = $app
$shortcut.WorkingDirectory = $HOME
$shortcut.Save()

Start-Process $app -WorkingDirectory $HOME
"Installed omo client in $folder"

# Installs the packaged Bayan for this user, checks what Windows sees, then
# uninstalls it. For CI and test machines: it removes an installed Bayan.
param([Parameter(Mandatory=$true)][string]$Setup)
$ErrorActionPreference = 'Stop'
$app = Join-Path $env:LOCALAPPDATA 'Programs\Bayan'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8E0B6C52-6E0F-4C0B-9A53-5B8C1D7A42F6}_is1'
if (Test-Path -LiteralPath $uninstallKey) { throw 'Bayan is already installed here; not touching it' }
$settings = Join-Path $env:USERPROFILE '.bayan'
$marker = Join-Path $settings 'installer-test.txt'
New-Item -ItemType Directory -Force -Path $settings | Out-Null
Set-Content -LiteralPath $marker -Value 'kept'

$run = Start-Process -FilePath (Resolve-Path $Setup) -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "Setup exited with $($run.ExitCode)" }
foreach ($file in 'bayan.exe','conpty.dll','OpenConsole.exe') {
    if (-not (Test-Path -LiteralPath (Join-Path $app $file))) { throw "Not installed: $file" }
}
$entry = Get-ItemProperty -LiteralPath $uninstallKey
if ($entry.DisplayName -notlike 'Bayan*') { throw "Wrong name in installed apps: $($entry.DisplayName)" }
$link = Get-ChildItem -LiteralPath ([Environment]::GetFolderPath('Programs')) -Filter 'Bayan*.lnk'
if (@($link).Count -ne 1) { throw 'Start menu shortcut missing' }
# WScript.Shell takes the path through the ANSI code page and answers a blank
# shortcut for a name it cannot hold, so read a copy with an ASCII name.
$copy = Join-Path $env:TEMP "bayan-link-$PID.lnk"
Copy-Item -LiteralPath $link.FullName -Destination $copy
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($copy)
if ($shortcut.TargetPath -ne (Join-Path $app 'bayan.exe')) { throw "Wrong target: $($shortcut.TargetPath)" }
if ($shortcut.IconLocation -ne "$(Join-Path $app 'bayan.exe'),1") { throw "Wrong icon: $($shortcut.IconLocation)" }
Remove-Item -LiteralPath $copy
# what a first start writes, for this copy and for another one
$names = 'HKCU:\Software\Classes\AppUserModelId'
$own = Join-Path $names 'Bayan.Terminal.installer-test'
$other = Join-Path $names 'Bayan.Terminal.other-copy'
New-Item -Path $own, $other -Force | Out-Null
Set-ItemProperty -LiteralPath $own -Name Exe -Value (Join-Path $app 'bayan.exe')
Set-ItemProperty -LiteralPath $other -Name Exe -Value 'C:\other\bayan.exe'

$run = Start-Process -FilePath (Join-Path $app 'unins000.exe') -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "Uninstall exited with $($run.ExitCode)" }
for ($i = 0; $i -lt 20 -and (Test-Path -LiteralPath $app); $i++) { Start-Sleep -Milliseconds 500 }
if (Test-Path -LiteralPath (Join-Path $app 'bayan.exe')) { throw 'bayan.exe was left behind' }
if (Test-Path -LiteralPath $uninstallKey) { throw 'Still listed in installed apps' }
if (Test-Path -LiteralPath $link.FullName) { throw 'Shortcut was left behind' }
if (Test-Path -LiteralPath $own) { throw 'The name on alerts was left behind' }
if (-not (Test-Path -LiteralPath $other)) { throw 'Uninstall removed the name of another copy' }
Remove-Item -LiteralPath $other
if (-not (Test-Path -LiteralPath $marker)) { throw 'Uninstall removed the user settings' }
Remove-Item -LiteralPath $marker
Write-Output 'Installed, listed, shortcut and icon right, uninstalled clean, settings kept'

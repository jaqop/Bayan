$ErrorActionPreference = 'Continue'
$log = 'C:\bt\report.txt'
New-Item -ItemType Directory -Force C:\bt | Out-Null
function say($x) { ($x | Out-String).TrimEnd() | Out-File -Append -Encoding utf8 $log }
function rnd { 'Aa1!' + [Guid]::NewGuid().ToString('N').Substring(0, 16) }
say "OS $([Environment]::OSVersion.Version)"
$users = @{}
foreach ($u in 'bt', 'srv') {
  $p = rnd; Write-Host "::add-mask::$p"
  New-LocalUser $u -Password (ConvertTo-SecureString $p -AsPlainText -Force) -PasswordNeverExpires | Out-Null
  Add-LocalGroupMember -Group Users -Member $u -ErrorAction SilentlyContinue
  $users[$u] = $p
}
$users | ConvertTo-Json | Set-Content C:\bt\users.json
icacls C:\bt\users.json /inheritance:r /grant "$($env:USERNAME):F" | Out-Null
# Nushell, where its installer for all users puts it
$a = ((Invoke-RestMethod https://api.github.com/repos/nushell/nushell/releases/latest -Headers @{Authorization = "Bearer $env:GH_TOKEN"}).assets | ? name -match 'x86_64-pc-windows-msvc\.zip$')[0]
Invoke-WebRequest $a.browser_download_url -OutFile C:\bt\nu.zip
New-Item -ItemType Directory -Force 'C:\Program Files\nu\bin' | Out-Null
Expand-Archive C:\bt\nu.zip 'C:\Program Files\nu\bin' -Force
say (& 'C:\Program Files\nu\bin\nu.exe' --version)
say (& C:\msys64\usr\bin\bash.exe -lc 'pacman -Sy --noconfirm fish 2>&1 | tail -3; fish --version' 2>&1)
# a container with a sh, which Windows' own images lack
New-LocalGroup docker-users -ErrorAction SilentlyContinue | Out-Null
Add-LocalGroupMember -Group docker-users -Member bt -ErrorAction SilentlyContinue
$d = "$env:ProgramData\docker\config\daemon.json"
say "daemon.json: $(Get-Content $d -ErrorAction SilentlyContinue)"
New-Item -ItemType Directory -Force (Split-Path $d) | Out-Null
'{"group":"docker-users"}' | Set-Content -Encoding ascii $d
Restart-Service docker; Start-Sleep 3
say (docker version 2>&1)
say (docker images 2>&1)
$b = [Environment]::OSVersion.Version.Build
$tag = if ($b -ge 26100) { 'ltsc2025' } else { 'ltsc2022' }
$t = [Diagnostics.Stopwatch]::StartNew()
say (docker run -d --name web-1 -v 'C:\Program Files\Git:C:\git' "mcr.microsoft.com/windows/servercore:$tag" cmd /c 'setx /m PATH C:\git\usr\bin;%PATH% & ping -t localhost' 2>&1 | select -Last 3)
say "container after $($t.Elapsed.TotalSeconds)s"
say (docker ps 2>&1)
say (docker exec web-1 sh -c 'echo in a container; command -v bash' 2>&1)
exit 0

$ErrorActionPreference = 'Continue'
$log = 'C:\bt\report.txt'
New-Item -ItemType Directory -Force C:\bt | Out-Null
function say($x) { ($x | Out-String).TrimEnd() | Out-File -Append -Encoding utf8 $log }
say "OS $([Environment]::OSVersion.Version)"
function rnd { 'Aa1!' + [Guid]::NewGuid().ToString('N').Substring(0, 16) }
$users = @{}
foreach ($u in 'bt', 'srv') {
  $p = rnd; Write-Host "::add-mask::$p"
  New-LocalUser $u -Password (ConvertTo-SecureString $p -AsPlainText -Force) -PasswordNeverExpires | Out-Null
  Add-LocalGroupMember -Group Users -Member $u -ErrorAction SilentlyContinue
  $users[$u] = $p
}
$users | ConvertTo-Json | Set-Content C:\bt\users.json
icacls C:\bt\users.json /inheritance:r /grant "$($env:USERNAME):F" | Out-Null
say (Get-Service sshd -ErrorAction SilentlyContinue)
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
  say (Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0)
}
Start-Service sshd; Start-Sleep 2
New-LocalGroup 'OpenSSH Users' -ErrorAction SilentlyContinue | Out-Null
Add-LocalGroupMember -Group 'OpenSSH Users' -Member srv
$sc = "$env:ProgramData\ssh\sshd_config"
say ((Get-Content $sc) -match '^\s*[^#\s]')
(Get-Content $sc) | Where-Object { $_ -notmatch '^\s*(SyslogFacility|LogLevel)' } | Set-Content C:\bt\sc
@('SyslogFacility LOCAL0', 'LogLevel DEBUG2') + (Get-Content C:\bt\sc) | Set-Content $sc
Restart-Service sshd; Start-Sleep 2
say (icacls $sc)
say (Get-Service sshd)
say (& C:\Windows\System32\OpenSSH\ssh.exe -V 2>&1)
# A real Linux on the same machine (WSL 1 shares the network stack).
$t = [Diagnostics.Stopwatch]::StartNew()
try {
  $url = 'https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release/'
  $name = ([regex]'ubuntu-base-24\.04[0-9.]*-base-amd64\.tar\.gz').Matches((Invoke-WebRequest $url -UseBasicParsing).Content).Value | Sort-Object -Unique | Select-Object -Last 1
  Invoke-WebRequest "$url$name" -OutFile C:\bt\u.tgz
  $env:WSL_UTF8 = '1'
  say (wsl --import lin C:\bt\lin C:\bt\u.tgz --version 1 2>&1)
  $p = rnd; Write-Host "::add-mask::$p"
  $p | Set-Content -NoNewline C:\bt\linpass.txt
  Copy-Item live-probe/linux.sh C:\bt\linux.sh
  say (wsl -d lin -u root -- bash -c "tr -d '\r' < /mnt/c/bt/linux.sh > /tmp/l.sh; bash /tmp/l.sh '$p' > /tmp/l.log 2>&1; tail -25 /tmp/l.log" 2>&1)
} catch { say "WSL: $_" }
say "linux ready after $($t.Elapsed.TotalSeconds)s"
exit 0

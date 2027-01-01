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
npm config set prefix C:\bt\npm --location=global
npm i -g @anthropic-ai/claude-code 2>&1 | select -Last 3 | % { say $_ }
[Environment]::SetEnvironmentVariable('Path', "C:\bt\npm;" + [Environment]::GetEnvironmentVariable('Path', 'Machine'), 'Machine')
say (Get-ChildItem C:\bt\npm | select -Expand Name)
say (& C:\bt\npm\claude.cmd --version 2>&1)
exit 0

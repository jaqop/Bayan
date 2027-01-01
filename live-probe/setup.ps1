$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force C:\bt | Out-Null
$p = 'Aa1!' + [Guid]::NewGuid().ToString('N').Substring(0, 16); Write-Host "::add-mask::$p"
New-LocalUser bt -Password (ConvertTo-SecureString $p -AsPlainText -Force) -PasswordNeverExpires | Out-Null
Add-LocalGroupMember -Group Users -Member bt -ErrorAction SilentlyContinue
@{ bt = $p } | ConvertTo-Json | Set-Content C:\bt\users.json
icacls C:\bt\users.json /inheritance:r /grant "$($env:USERNAME):F" | Out-Null
if ($args[0] -eq 'claude') { npm install -g --prefix C:\bt\npm '@anthropic-ai/claude-code@2.1.358' 2>&1 | Select-Object -Last 4; Get-ChildItem C:\bt\npm | Out-String; icacls C:\bt\npm /grant 'Users:(OI)(CI)RX' /t /q | Select-Object -Last 1 }
if ($args[0] -eq 'ime') { $t=[Diagnostics.Stopwatch]::StartNew(); Add-WindowsCapability -Online -Name 'Language.Basic~~~zh-CN~0.0.1.0' 2>&1 | Out-String; "ime $($t.Elapsed.TotalSeconds)" }
exit 0

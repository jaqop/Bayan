New-Item -ItemType Directory -Force C:\bt | Out-Null
$users = @{}
foreach ($u in 'bt', 'srv') {
  $p = 'Aa1!' + [Guid]::NewGuid().ToString('N').Substring(0, 16); Write-Host "::add-mask::$p"
  New-LocalUser $u -Password (ConvertTo-SecureString $p -AsPlainText -Force) -PasswordNeverExpires | Out-Null
  Add-LocalGroupMember -Group Users -Member $u -ErrorAction SilentlyContinue
  $users[$u] = $p
}
$users | ConvertTo-Json | Set-Content C:\bt\users.json
icacls C:\bt\users.json /inheritance:r /grant "$($env:USERNAME):F" | Out-Null
exit 0
# second part

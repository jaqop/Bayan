# Uses the portable download as a person would: unpacks it, fetches Git with
# "Get Git.cmd", works with that Git, and opens Bayan, which must keep its
# state in bayan-data and nowhere else. An administrator's window keeps none,
# so on a CI machine all of it runs as a throwaway user. For CI only.
param([string]$OutputDirectory = 'dist')
$ErrorActionPreference = 'Stop'
# a space in the path, as on many a USB stick
$root = Join-Path $env:RUNNER_TEMP 'portable test'
New-Item -ItemType Directory -Path $root | Out-Null
icacls $root /inheritance:e /grant 'Users:(OI)(CI)F' /q | Out-Null
Expand-Archive -LiteralPath (Join-Path $OutputDirectory 'bayan-portable.zip') -DestinationPath $root
$app = Join-Path $root 'Bayan'
$data = Join-Path $app 'bayan-data'
foreach ($file in 'bayan.exe','conpty.dll','OpenConsole.exe','LICENSE','NOTICE','Get Git.cmd','bayan-data/get-git.ps1','bayan-data/git.json','bayan-data/README.txt') {
    if (-not (Test-Path -LiteralPath (Join-Path $app $file))) { throw "Missing: $file" }
}
if (Test-Path -LiteralPath (Join-Path $data 'git')) { throw 'The download holds Git' }
$pin = Get-Content -LiteralPath (Join-Path $data 'git.json') -Raw | ConvertFrom-Json
$temp = Join-Path $root 'temp'
New-Item -ItemType Directory -Path $temp | Out-Null
$run = Join-Path $root 'run.cmd'
@"
@echo off
set TEMP=$temp
set TMP=$temp
set PATH=%SystemRoot%\System32;%SystemRoot%
call "$app\Get Git.cmd" /q
echo get-git=%errorlevel%
set PATH=%PATH%;$data\git\cmd
git version
git init -q "$temp\work"
echo one> "$temp\work\a.txt"
git -C "$temp\work" add a.txt
git -C "$temp\work" -c user.name=t -c user.email=t@example.invalid commit -q -m one
git -C "$temp\work" log --format=committed-%%s
git ls-remote --exit-code -q https://github.com/git-for-windows/git refs/tags/$($pin.tag) >nul
echo https=%errorlevel%
"$data\git\usr\bin\bash.exe" --login -c "type -p git ssh awk less | wc -l; df / >/dev/null && echo df-works"
start "" "$app\bayan.exe"
ping -n 15 127.0.0.1 >nul
taskkill /im bayan.exe
ping -n 6 127.0.0.1 >nul
if exist "%USERPROFILE%\.bayan" echo stray
"@ | Set-Content -LiteralPath $run -Encoding ascii
$user = 'bayan-portable'
$password = ConvertTo-SecureString ('aA1!' + [guid]::NewGuid()) -AsPlainText -Force
New-LocalUser $user -Password $password | Out-Null
Add-LocalGroupMember Users $user
try {
    $log = Join-Path $root 'log.txt'
    $done = Join-Path $root 'done.txt'
    $line = "/d /c `"call `"$run`" > `"$log`" 2>&1 & echo done> `"$done`"`""
    Start-Process cmd.exe -ArgumentList $line -Credential ([pscredential]::new($user, $password)) -WorkingDirectory $root
    for ($i = 0; $i -lt 480 -and -not (Test-Path -LiteralPath $done); $i++) { Start-Sleep 1 }
    $said = @(Get-Content -LiteralPath $log)
    $said | ForEach-Object { Write-Host $_ }
    if (-not (Test-Path -LiteralPath $done)) { throw 'The run did not finish' }
    if ('get-git=0' -notin $said.Trim()) { throw 'Get Git.cmd failed' }
    $size = (Get-ChildItem -LiteralPath (Join-Path $data 'git') -Recurse -File -Force | Measure-Object Length -Sum).Sum
    Write-Host ('Git unpacked: {0:N0} MB' -f ($size / 1MB))
    foreach ($line in "git version $($pin.tag.TrimStart('v'))", 'committed-one', 'https=0', '4', 'df-works') {
        if ($line -notin $said.Trim()) { throw "Not seen: $line" }
    }
    if ('stray' -in $said) { throw 'Bayan wrote to the user folder' }
    if (Test-Path -LiteralPath (Join-Path $data 'git-download.exe')) { throw 'The archive was left behind' }
    if (-not (Test-Path -LiteralPath (Join-Path $data 'session.json'))) {
        throw "No session.json in bayan-data: $((Get-ChildItem -LiteralPath $data).Name -join ', ')"
    }
} finally {
    Get-Process bayan -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$root*" } | Stop-Process -Force
    Remove-LocalUser $user
}
Write-Output 'Unpacks, fetches Git, Git works, and Bayan keeps its state beside itself'

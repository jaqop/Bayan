# The two portable downloads, made from the folder package-release.ps1 has
# checked: one folder, Bayan, whose bayan-data keeps the settings.
# bayan-portable.zip has no Git: "Get Git.cmd" in it fetches it.
# bayan-portable-git.zip has Git for Windows and its tools in bayan-data\git.
# bayan-portable-git.7z is the same folder at about half the size, because 7z
# packs the files together: Windows 11 opens it, Windows 10 needs 7-Zip.
# Never publish those two without the file package-git-sources.ps1 makes: whoever
# hands out Git's programs owes their whole source with them (GPL).
param(
    [Parameter(Mandatory=$true)][string]$Version,
    [string]$OutputDirectory = 'dist'
)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (-not [IO.Path]::IsPathRooted($OutputDirectory)) { $OutputDirectory = Join-Path $repo $OutputDirectory }
$source = Join-Path $OutputDirectory "bayan-$Version-x86_64-pc-windows-msvc"
if (-not (Test-Path -LiteralPath (Join-Path $source 'bayan.exe'))) { throw 'Run package-release.ps1 first' }
$stage = Join-Path $OutputDirectory 'portable'
if (Test-Path -LiteralPath $stage) { throw 'Portable output already exists; use a fresh output directory' }
$app = Join-Path $stage 'Bayan'
$data = Join-Path $app 'bayan-data'

function Compress-App([string]$Name) {
    $zip = Join-Path $OutputDirectory $Name
    if (Test-Path -LiteralPath $zip) { throw "Already exists: $Name" }
    # BCJ and not 7-Zip's own BCJ2: the plainer filter is read by more programs
    $how = $Name.EndsWith('.7z') ? @('-t7z','-mx=9','-m0=LZMA2','-mf=BCJ') : @('-tzip','-mx=9')
    & 7z a @how -bso0 -bsp0 $zip $app
    if ($LASTEXITCODE -ne 0) { throw "Could not pack $Name" }
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $Name" | Set-Content -LiteralPath "$zip.sha256" -Encoding ascii -NoNewline
    $unpacked = (Get-ChildItem -LiteralPath $app -Recurse -File -Force | Measure-Object Length -Sum).Sum
    Write-Output ('Created {0}: {1:N1} MB, {2:N1} MB unpacked' -f $Name, ((Get-Item -LiteralPath $zip).Length / 1MB), ($unpacked / 1MB))
}

function Set-Readme([string]$Git) {
    @"
Bayan keeps its settings, history and session in this folder because the
folder is here. Move the whole Bayan folder and they move with it. Without
this folder Bayan uses .bayan in your user folder instead.
$Git
"@ | Set-Content -LiteralPath (Join-Path $data 'README.txt') -Encoding ascii
}

New-Item -ItemType Directory -Path $data -Force | Out-Null
Copy-Item -Path (Join-Path $source '*') -Destination $app
$fetch = @((Join-Path $app 'Get Git.cmd'), (Join-Path $data 'get-git.ps1'), (Join-Path $data 'git.json'))
Copy-Item -LiteralPath (Join-Path $repo 'portable/Get Git.cmd') -Destination $app
Copy-Item -LiteralPath (Join-Path $repo 'portable/get-git.ps1'), (Join-Path $repo 'resources/git.json') -Destination $data
Set-Readme '"Get Git.cmd", one folder up, downloads Git for Windows into here.'
Compress-App 'bayan-portable.zip'

# The same steps a user's click takes, so both copies end up with the same Git.
& $fetch[0] /q
if ($LASTEXITCODE -ne 0) { throw 'Get Git.cmd failed' }
Remove-Item -LiteralPath $fetch
# Git's setup takes these from the PC it runs on, which here is the build machine.
foreach ($name in 'hosts','protocols','services','networks') {
    Remove-Item -LiteralPath (Join-Path $data "git/etc/$name") -Force -ErrorAction SilentlyContinue
}
$pin = Get-Content -LiteralPath (Join-Path $repo 'resources/git.json') -Raw | ConvertFrom-Json
(Get-Content -LiteralPath (Join-Path $repo 'resources/GIT-NOTICE.txt') -Raw).Replace('{PACKAGE}', $pin.package).Replace('{TAG}', $pin.tag).Replace('{VERSION}', $Version) |
    Set-Content -LiteralPath (Join-Path $data 'GIT-NOTICE.txt') -Encoding ascii
Set-Readme 'The folder git holds Git for Windows; GIT-NOTICE.txt has its licences.'
Compress-App 'bayan-portable-git.zip'
Compress-App 'bayan-portable-git.7z'

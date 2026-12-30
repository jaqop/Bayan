# The portable download, made from the folder package-release.ps1 has checked:
# one folder, Bayan, whose bayan-data keeps the settings. Git is not inside:
# "Get Git.cmd" fetches it. Whoever hands out Git's programs owes their whole
# source with them (GPL), and Bayan has no such set to give.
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

New-Item -ItemType Directory -Path $data -Force | Out-Null
Copy-Item -Path (Join-Path $source '*') -Destination $app
Copy-Item -LiteralPath (Join-Path $repo 'portable/Get Git.cmd') -Destination $app
Copy-Item -LiteralPath (Join-Path $repo 'portable/get-git.ps1'), (Join-Path $repo 'resources/git.json') -Destination $data
@'
Bayan keeps its settings, history and session in this folder because the
folder is here. Move the whole Bayan folder and they move with it. Without
this folder Bayan uses .bayan in your user folder instead.
"Get Git.cmd", one folder up, downloads Git for Windows into here.
'@ | Set-Content -LiteralPath (Join-Path $data 'README.txt') -Encoding ascii

$name = 'bayan-portable.zip'
$zip = Join-Path $OutputDirectory $name
Compress-Archive -LiteralPath $app -DestinationPath $zip
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $name" | Set-Content -LiteralPath "$zip.sha256" -Encoding ascii -NoNewline
Write-Output ('Created {0}: {1:N1} MB ({2})' -f $name, ((Get-Item -LiteralPath $zip).Length / 1MB), $hash)

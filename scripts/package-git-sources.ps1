# The source of every program in bayan-portable-git.zip, as one download beside
# it. Git and most programs with it are under the GPL: whoever hands them out
# offers their exact source from the same place. resources/git-sources.tsv
# names each file and its SHA-256; scripts/git-sources.py writes that list when
# resources/git.json moves to a newer Git.
param([string]$OutputDirectory = 'dist')
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (-not [IO.Path]::IsPathRooted($OutputDirectory)) { $OutputDirectory = Join-Path $repo $OutputDirectory }
$name = 'bayan-portable-git-sources.zip'
$zip = Join-Path $OutputDirectory $name
$stage = Join-Path $OutputDirectory 'git-sources'
if ((Test-Path -LiteralPath $zip) -or (Test-Path -LiteralPath $stage)) { throw 'Sources already exist; use a fresh output directory' }
$pin = Get-Content -LiteralPath (Join-Path $repo 'resources/git.json') -Raw | ConvertFrom-Json
$list = Join-Path $repo 'resources/git-sources.tsv'
$lines = @(Get-Content -LiteralPath $list | Where-Object { $_ })
if ($lines[0] -ne "# $($pin.file)") { throw 'git-sources.tsv is for another Git: run scripts/git-sources.py' }
$rows = @($lines | Where-Object { -not $_.StartsWith('#') } | ForEach-Object {
    $file, $hash, $bytes, $url, $programs = $_ -split "`t"
    if (-not $programs) { throw "Not a row: $_" }
    [pscustomobject]@{ File = $file.Replace('~', '.'); Hash = $hash; Url = $url }
})
New-Item -ItemType Directory -Path $stage | Out-Null
$failed = @($rows | ForEach-Object -ThrottleLimit 6 -Parallel {
    $target = Join-Path $using:stage $_.File
    & curl.exe --fail --silent --show-error --location --proto =https --retry 5 --retry-all-errors --output $target $_.Url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ine $_.Hash) { $_.Url }
})
if ($failed) { throw "Not fetched as listed: $($failed -join ', ')" }
Copy-Item -LiteralPath $list -Destination (Join-Path $stage 'LIST.tsv')
@"
Source of the programs in bayan-portable-git.zip, for whoever wants to read or
rebuild them. Nobody needs this to use Bayan.

They are the programs of $($pin.package), $($pin.tag), unchanged.
Each archive here is a source package of Git for Windows or MSYS2: the original
source, the patches put on it and PKGBUILD, the script that builds it. LIST.tsv
says which programs each one makes and where it was published.
https://www.msys2.org/wiki/Creating-Packages/ explains how to build one.
"@ | Set-Content -LiteralPath (Join-Path $stage 'README.txt') -Encoding ascii
# they are packed already
& 7z a -tzip -mx=0 -bso0 -bsp0 $zip "$stage/*"
if ($LASTEXITCODE -ne 0) { throw 'Could not pack the sources' }
Remove-Item -LiteralPath $stage -Recurse -Force
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $name" | Set-Content -LiteralPath "$zip.sha256" -Encoding ascii -NoNewline
Write-Output ('Created {0}: {1} source packages, {2:N1} MB' -f $name, $rows.Count, ((Get-Item -LiteralPath $zip).Length / 1MB))

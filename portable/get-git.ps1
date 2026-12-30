# Puts Git for Windows beside the portable Bayan, in bayan-data\git. It comes
# from its own release page, never from Bayan, and only when you ask for it.
# git.json names the exact file; one that differs by a bit is not opened.
$ErrorActionPreference = 'Stop'
$git = Join-Path $PSScriptRoot 'git'
$archive = Join-Path $PSScriptRoot 'git-download.exe'
$part = Join-Path $PSScriptRoot 'git-unpacking'
try {
    if (Test-Path -LiteralPath $git) { Write-Host 'Git is already here: bayan-data\git'; exit 0 }
    if (Test-Path -LiteralPath $part) { throw 'Delete bayan-data\git-unpacking, left by an earlier try, and start again' }
    $pin = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'git.json') -Raw | ConvertFrom-Json
    Write-Host "Downloading $($pin.package) $($pin.tag), about 70 MB"
    & "$env:SystemRoot\System32\curl.exe" --fail --location --proto =https --progress-bar --output $archive "https://github.com/git-for-windows/git/releases/download/$($pin.tag)/$($pin.file)"
    if ($LASTEXITCODE -ne 0) { throw 'The download failed' }
    # Not Get-FileHash: started from PowerShell 7, this one looks for its
    # modules in the wrong place and does not find it.
    $stream = [IO.File]::OpenRead($archive)
    try { $hash = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($stream) | ForEach-Object { $_.ToString('x2') }) }
    finally { $stream.Dispose() }
    if ($hash -ne $pin.sha256) { throw 'The file is not the one expected, so it was not opened' }
    Write-Host 'Unpacking, about 440 MB'
    # The archive unpacks itself, then runs Git's post-install.bat, which
    # deletes itself as its last act.
    # The path needs doubled backslashes (gitforwindows.org, "Zip Archives"),
    # and an exit code of 0 does not mean that it unpacked there.
    $run = Start-Process -FilePath $archive -ArgumentList '-y', '-gm2', "-InstallPath=`"$($part.Replace('\', '\\'))`"" -Wait -PassThru
    if ($run.ExitCode -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $part 'cmd\git.exe'))) { throw "Unpacking failed ($($run.ExitCode))" }
    for ($i = 0; $i -lt 120 -and (Test-Path -LiteralPath (Join-Path $part 'post-install.bat')); $i++) { Start-Sleep 1 }
    if (Test-Path -LiteralPath (Join-Path $part 'post-install.bat')) { throw "Git's own setup did not finish" }
    # The name Bayan looks for appears only once everything is there.
    for ($i = 0; ; $i++) {
        try { Move-Item -LiteralPath $part -Destination $git; break }
        catch { if ($i -ge 20) { throw }; Start-Sleep 1 }
    }
    Write-Host 'Done. Open a new Bayan window: Git Bash is in its shell list, and every shell finds git.'
    exit 0
} catch {
    Write-Host "Git was not added: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
} finally {
    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
}

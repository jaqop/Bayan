# Closes a Bayan window while a program runs in it and checks what became of
# the program: kept, brought back by a second launch, or ended. For CI and
# test machines: it writes ~\.bayan\config.json and refuses to replace one.
# Bayan never keeps an administrator window, so everything here runs with a
# standard token, also where the script itself is elevated.
param(
    [string]$Exe = '',
    # Test the copy this installer puts in place, then update and uninstall
    # it over a hidden window.
    [string]$Setup = '',
    [string]$Shots = ''
)
$ErrorActionPreference = 'Stop'
function Run-Quiet([string]$File) {
    $log = Join-Path $env:TEMP "bayan-setup-$PID.log"
    $run = Start-Process -FilePath $File -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/LOG=$log" -Wait -PassThru
    if ($run.ExitCode -ne 0) {
        Get-Content -LiteralPath $log -Tail 40 | Out-Host
        throw "$File exited with $($run.ExitCode)"
    }
}
$app = Join-Path $env:LOCALAPPDATA 'Programs\Bayan'
if ($Setup) {
    if (Test-Path -LiteralPath $app) { throw 'Bayan is already installed here; not touching it' }
    $Setup = (Resolve-Path -LiteralPath $Setup).Path
    Run-Quiet $Setup
    $Exe = Join-Path $app 'bayan.exe'
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$settings = Join-Path $env:USERPROFILE '.bayan'
$config = Join-Path $settings 'config.json'
if (Test-Path -LiteralPath $config) { throw "$config exists; not touching it" }
New-Item -ItemType Directory -Force -Path $settings | Out-Null

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Keep {
    delegate bool Each(IntPtr h, IntPtr l);
    [DllImport("user32")] static extern bool EnumWindows(Each f, IntPtr l);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern IntPtr GetPropW(IntPtr h, string name);
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32")] public static extern IntPtr SendMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, int[] r);
    [DllImport("user32")] static extern bool SetProcessDPIAware();
    public static bool Kept(IntPtr h) { return GetPropW(h, "Bayan.Kept") != IntPtr.Zero; }
    public static int[] Rect(IntPtr h) { SetProcessDPIAware(); var r = new int[4]; GetWindowRect(h, r); return r; }
    // winit's main window class is "Window Class"
    public static IntPtr Main(uint wanted) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint pid; GetWindowThreadProcessId(h, out pid);
            var name = new StringBuilder(64); GetClassNameW(h, name, 64);
            if (pid == wanted && name.ToString() == "Window Class") found = h;
            return true;
        }, IntPtr.Zero);
        return found;
    }

    // Start with a standard token. The runner's own is elevated, with UAC
    // off, so there is no other half to borrow: filter it the way UAC would.
    const uint LUA_TOKEN = 4;
    [DllImport("kernel32")] static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32", SetLastError = true)] static extern bool OpenProcessToken(IntPtr p, uint access, out IntPtr t);
    [DllImport("advapi32", SetLastError = true)] static extern bool CreateRestrictedToken(IntPtr t, uint flags, uint a, IntPtr b, uint c, IntPtr d, uint e, IntPtr f, out IntPtr r);
    [DllImport("advapi32", SetLastError = true)] static extern bool SetTokenInformation(IntPtr t, int cls, ref Label l, uint n);
    [DllImport("advapi32", SetLastError = true)] static extern bool SetTokenInformation(IntPtr t, int cls, ref IntPtr l, uint n);
    [DllImport("advapi32", CharSet = CharSet.Unicode)] static extern bool ConvertStringSidToSidW(string s, out IntPtr sid);
    [DllImport("advapi32", CharSet = CharSet.Unicode)] static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string s, uint rev, out IntPtr sd, IntPtr n);
    [DllImport("advapi32")] static extern bool GetSecurityDescriptorDacl(IntPtr sd, out bool present, out IntPtr acl, out bool defaulted);
    [DllImport("advapi32")] static extern bool GetTokenInformation(IntPtr t, int cls, out uint v, uint n, out uint got);
    [DllImport("advapi32", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CreateProcessAsUserW(IntPtr t, string app, StringBuilder cmd, IntPtr a, IntPtr b, bool inherit, uint flags, IntPtr env, string dir, ref Startup si, out Info pi);
    [StructLayout(LayoutKind.Sequential)] struct Label { public IntPtr Sid; public uint Attributes; }
    [StructLayout(LayoutKind.Sequential)] struct Info { public IntPtr P, T; public uint Pid, Tid; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Startup {
        public int cb; public string r, desktop, title; public int x, y, w, h, cx, cy, fill, flags; public short show, n; public IntPtr r2, i, o, e;
    }
    static void Must(bool ok, string what) {
        if (!ok) throw new Exception(what + " failed: " + Marshal.GetLastWin32Error());
    }
    public static uint Start(string exe, string args) {
        IntPtr own, token, sid, user, sd, acl;
        uint elevated, got;
        bool present, defaulted;
        string me = System.Security.Principal.WindowsIdentity.GetCurrent().User.Value;
        Must(OpenProcessToken(GetCurrentProcess(), 0xF01FF, out own), "OpenProcessToken");
        GetTokenInformation(own, 20, out elevated, 4, out got);
        if (elevated == 0) token = own;
        else {
            Must(CreateRestrictedToken(own, LUA_TOKEN, 0, IntPtr.Zero, 0, IntPtr.Zero, 0, IntPtr.Zero, out token), "CreateRestrictedToken");
            // what it creates belongs to the user, not to the administrators
            // it no longer is one of
            ConvertStringSidToSidW(me, out user);
            Must(SetTokenInformation(token, 4, ref user, (uint)IntPtr.Size), "token owner");
            ConvertStringSecurityDescriptorToSecurityDescriptorW("D:(A;;GA;;;SY)(A;;GA;;;" + me + ")", 1, out sd, IntPtr.Zero);
            GetSecurityDescriptorDacl(sd, out present, out acl, out defaulted);
            Must(SetTokenInformation(token, 6, ref acl, (uint)IntPtr.Size), "token default DACL");
            ConvertStringSidToSidW("S-1-16-8192", out sid);
            var label = new Label { Sid = sid, Attributes = 0x20 };
            Must(SetTokenInformation(token, 25, ref label, (uint)Marshal.SizeOf(label) + 12), "medium integrity");
            GetTokenInformation(token, 20, out elevated, 4, out got);
            if (elevated != 0) throw new Exception("the filtered token still counts as elevated");
        }
        var si = new Startup(); si.cb = Marshal.SizeOf(si);
        Info pi;
        var cmd = new StringBuilder("\"" + exe + "\" " + args);
        Must(CreateProcessAsUserW(token, exe, cmd, IntPtr.Zero, IntPtr.Zero, false, 0, IntPtr.Zero, null, ref si, out pi), "CreateProcessAsUserW");
        return pi.Pid;
    }
}
'@

$WM_CLOSE = 0x10; $WM_ENDSESSION = 0x16; $WM_KEYDOWN = 0x100; $WM_KEYUP = 0x101
$zero = [IntPtr]::Zero

function Wait-For([string]$What, [scriptblock]$Test, [int]$Seconds = 15) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        if (& $Test) { return }
        Start-Sleep -Milliseconds 100
    }
    throw "Timed out: $What"
}
function Alive([uint32]$Id) { $null -ne (Get-Process -Id $Id -ErrorAction SilentlyContinue) }
function Shot([IntPtr]$Window, [string]$Name) {
    if (-not $Shots) { return }
    New-Item -ItemType Directory -Force -Path $Shots | Out-Null
    $r = [Keep]::Rect($Window)
    $bitmap = [Drawing.Bitmap]::new($r[2] - $r[0], $r[3] - $r[1])
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.CopyFromScreen($r[0], $r[1], 0, 0, $bitmap.Size)
    $bitmap.Save((Join-Path $Shots "$Name.png"))
    $g.Dispose(); $bitmap.Dispose()
}
function Press([IntPtr]$Window, [int]$Key, [int]$Scan) {
    [void][Keep]::PostMessageW($Window, $WM_KEYDOWN, [IntPtr]$Key, [IntPtr]($Scan -shl 16 -bor 1))
    [void][Keep]::PostMessageW($Window, $WM_KEYUP, [IntPtr]$Key, [IntPtr][long](0xC0000001L -bor ($Scan -shl 16)))
}
# A window with ping running in its only tab: @{ Id; Window; Ping }
function Open-Busy([string]$OnClose, [string]$Language = 'en') {
    @{ on_close = $OnClose; language = $Language } | ConvertTo-Json | Set-Content -LiteralPath $config -Encoding utf8
    $before = @(Get-Process ping -ErrorAction SilentlyContinue | ForEach-Object Id)
    $id = [Keep]::Start($Exe, "-- $env:WINDIR\System32\PING.EXE -t 127.0.0.1")
    Wait-For 'the window' { $w = [Keep]::Main($id); $w -ne $zero -and [Keep]::IsWindowVisible($w) } 30
    Wait-For 'ping' { @(Get-Process ping -ErrorAction SilentlyContinue | Where-Object Id -NotIn $before).Count -gt 0 }
    $ping = @(Get-Process ping | Where-Object Id -NotIn $before)[0].Id
    Start-Sleep -Seconds 2
    @{ Id = $id; Window = [Keep]::Main($id); Ping = $ping }
}
function Close-It($b) { [void][Keep]::PostMessageW($b.Window, $WM_CLOSE, $zero, $zero) }
function Assert-Kept($b) {
    Wait-For 'the window to hide' { -not [Keep]::IsWindowVisible($b.Window) }
    if (-not [Keep]::Kept($b.Window)) { throw 'the hidden window is not marked' }
    if (-not (Alive $b.Id) -or -not (Alive $b.Ping)) { throw 'the program did not survive the close' }
}
function Assert-Ended($b) {
    Wait-For 'Bayan to exit' { -not (Alive $b.Id) }
    Wait-For 'ping to end' { -not (Alive $b.Ping) }
}

try {
    Write-Output '== keep: close, measure, come back'
    $b = Open-Busy 'keep'
    $shown = Get-Process -Id $b.Id
    Write-Output ("shown:  {0:N1} MB private" -f ($shown.PrivateMemorySize64 / 1MB))
    Close-It $b
    Assert-Kept $b
    Start-Sleep -Seconds 3
    $p = Get-Process -Id $b.Id; $cpu = $p.TotalProcessorTime.TotalMilliseconds
    Start-Sleep -Seconds 10
    $p = Get-Process -Id $b.Id
    Write-Output ("hidden: {0:N1} MB private, {1:N0} ms of processor time in 10 s" -f `
        ($p.PrivateMemorySize64 / 1MB), ($p.TotalProcessorTime.TotalMilliseconds - $cpu))
    # a launch with an argument of its own is a window of its own
    $other = [Keep]::Start($Exe, '--maximized')
    Wait-For 'a second window' { $w = [Keep]::Main($other); $w -ne $zero -and [Keep]::IsWindowVisible($w) } 30
    if ([Keep]::IsWindowVisible($b.Window)) { throw 'a launch with arguments brought the kept window back' }
    Stop-Process -Id $other -Force
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $again = [Keep]::Start($Exe, '')
    Wait-For 'the window to return' { [Keep]::IsWindowVisible($b.Window) }
    Write-Output "back after $($clock.ElapsedMilliseconds) ms"
    Wait-For 'the second launch to leave' { -not (Alive $again) }
    if (-not (Alive $b.Ping)) { throw 'ping is gone' }
    if ([Keep]::Kept($b.Window)) { throw 'a visible window is still marked' }
    Start-Sleep -Seconds 2
    Shot $b.Window 'returned'

    Write-Output '== a hidden window that is told to close ends'
    Close-It $b; Assert-Kept $b
    Close-It $b; Assert-Ended $b

    Write-Output '== ask: the card, then Enter keeps'
    $b = Open-Busy 'ask' 'ar'
    Close-It $b
    Start-Sleep -Seconds 2
    if (-not [Keep]::IsWindowVisible($b.Window)) { throw 'the window closed without asking' }
    Shot $b.Window 'card-ar'
    Press $b.Window 0x1B 0x01  # Esc: nothing happens to it
    Start-Sleep -Seconds 1
    if (-not [Keep]::IsWindowVisible($b.Window) -or -not (Alive $b.Ping)) { throw 'Esc closed something' }
    Close-It $b; Start-Sleep -Seconds 1
    Press $b.Window 0x0D 0x1C
    Assert-Kept $b

    Write-Output '== Windows ends the session (sign-out, or an installer closing Bayan)'
    [void][Keep]::SendMessageW($b.Window, $WM_ENDSESSION, [IntPtr]1, $zero)
    Assert-Ended $b

    Write-Output '== ask: Delete stops the programs'
    $b = Open-Busy 'ask'
    Close-It $b; Start-Sleep -Seconds 2
    Shot $b.Window 'card-en'
    Press $b.Window 0x2E 0x153
    Assert-Ended $b

    Write-Output '== --end-kept ends hidden windows and leaves visible ones'
    $b = Open-Busy 'keep'
    $seen = Open-Busy 'keep'
    Close-It $b; Assert-Kept $b
    Start-Process -FilePath $Exe -ArgumentList '--end-kept' -Wait
    # the uninstaller deletes bayan.exe right after this
    if (Alive $b.Id) { throw '--end-kept came back while Bayan still ran' }
    Assert-Ended $b
    if (-not (Alive $seen.Id) -or -not (Alive $seen.Ping)) { throw 'a visible window was ended' }

    Write-Output '== two windows: closing both loses the tabs of neither'
    @{ on_close = 'stop'; language = 'en'; restore_tabs = $true } | ConvertTo-Json |
        Set-Content -LiteralPath $config -Encoding utf8
    $names = 'bayan-window-one', 'bayan-window-two'
    $session = Join-Path $settings 'session.json'
    function Open-Plain([string]$Arguments) {
        $id = [Keep]::Start($Exe, $Arguments)
        Wait-For 'the window' { $w = [Keep]::Main($id); $w -ne $zero -and [Keep]::IsWindowVisible($w) } 30
        Start-Sleep -Seconds 3
        @{ Id = $id; Window = [Keep]::Main($id) }
    }
    function Assert-Saved([string]$When) {
        $text = Get-Content -LiteralPath $session -Raw
        foreach ($name in $names) {
            if ($text -notmatch $name) { throw "$When, session.json has lost $name`: $text" }
        }
    }
    $open = foreach ($name in $names) {
        $folder = Join-Path $env:TEMP $name
        New-Item -ItemType Directory -Force -Path $folder | Out-Null
        Open-Plain "-d `"$folder`""
    }
    foreach ($w in $open) {
        Close-It $w
        Wait-For 'Bayan to exit' { -not (Alive $w.Id) }
    }
    Assert-Saved 'both closed'
    # one start takes both, and saves both as its own
    $one = Open-Plain ''
    Shot $one.Window 'two-windows-back'
    Close-It $one
    Wait-For 'Bayan to exit' { -not (Alive $one.Id) }
    Assert-Saved 'opened and closed again'
    # the window still open reads config.json as it changes
    @{ on_close = 'keep'; language = 'en' } | ConvertTo-Json | Set-Content -LiteralPath $config -Encoding utf8
    Start-Sleep -Seconds 3

    if ($Setup) {
        Write-Output '== an update over a hidden window'
        Close-It $seen; Assert-Kept $seen
        Run-Quiet $Setup
        Assert-Ended $seen
        Write-Output '== uninstalling over a hidden window'
        $b = Open-Busy 'keep'
        Close-It $b; Assert-Kept $b
        Run-Quiet (Join-Path $app 'unins000.exe')
        Assert-Ended $b
        try { Wait-For 'the files to go' { -not (Test-Path -LiteralPath $app) } }
        catch {
            Get-ChildItem -LiteralPath $app -Recurse | Out-Host
            Get-Content -LiteralPath (Join-Path $env:TEMP "bayan-setup-$PID.log") -Tail 60 | Out-Host
            throw
        }
    }
    Write-Output 'Kept, returned, asked and ended as it should'
}
finally {
    Get-Process bayan, ping -ErrorAction SilentlyContinue |
        Where-Object { $_.ProcessName -eq 'ping' -or $_.Path -eq $Exe } |
        Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $config -ErrorAction SilentlyContinue
}

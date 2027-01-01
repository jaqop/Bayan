# Settings

Everything lives in the in-app panel (Ctrl+, or the tab bar's **…** menu); the
shortcuts editor is the الاختصارات button in its header. State persists to
`~/.bayan/config.json` — optional, human-editable, BOM-tolerant, and every
key falls back to a sane default:

```json
{
  "theme": "system", "font_family": "Cascadia Code NF", "font_size": 15.0,
  "cursor_style": "bar", "cursor_blink": true, "scrollback": 20000,
  "copy_on_select": true, "ligatures": true, "bell": "attention",
  "shell": "pwsh.exe", "shell_integration": true, "padding": 8, "opacity": 0.9,
  "hide_single_tab": true, "confirm_close": true, "on_close": "ask", "osc52": "off",
  "follow_system_text_size": true, "terminal_follow_high_contrast": true,
  "editor": "code -g {file}:{line}:{col}", "tab_switch": "recent",
  "keybinds": { "new-tab": "ctrl+shift+n" },
  "keyboard": { "kitty_protocol": false, "kitty_base_layout_fallback": true },
  "scroll": { "smooth": true },
  "scrollbar": { "position": "right", "width": 8, "autohide": true }
}
```

To take your settings to another PC, or to keep a copy, search the palette for
`حفظ الإعدادات في ملف…` ("Save the settings to a file…"), and
`استعادة الإعدادات من ملف…` ("Load settings from a file…") to bring them back.
The file is `config.json` itself, so it also holds your SSH hosts and aliases.
A file that does not read as settings changes nothing, and the settings it
replaces stay beside it as `config.before-import-1.json`.

`"renderer": "gpu"` opens the GPU with the window. Without it, or with
`"auto"`, the window starts drawn by the processor and the GPU is opened when
frames get expensive (M53). `"fast"`, the "Faster typing, more memory" switch
in Settings, copies each frame through the graphics card, to show a key sooner
at the cost of the driver's memory. A transparent window is the GPU's
already and ignores it. All of them are read when Bayan starts.

`"on_close"` is what closing the window does while programs run: `"ask"`,
`"keep"` (hide the window, they go on) or `"stop"`. With `"confirm_close"`
false nothing asks, and only `"keep"` keeps them.

`"theme"` is `"system"`, `"dark"`, `"light"`, or a named scheme such as
`"Dracula"`. `"system"` (and leaving the key out) follows the Windows app
theme. `"dark"` and `"light"` stay on that pair. A named scheme, or a
hand-set `bg`/`fg`/`palette`, wins over a later system change. The settings
row «سمة النظام» is the same choice; picking a gallery tile names that scheme.

High Contrast and the Windows text-size slider are honored live, without a
restart. While High Contrast is on, the tab bar, title bar, command palette,
cards, scrollbar, focus rings, selection and cursor take the system colors
(`COLOR_WINDOW`, `COLOR_WINDOWTEXT`, `COLOR_HIGHLIGHT`, `COLOR_HIGHLIGHTTEXT`,
`COLOR_HOTLIGHT`, `COLOR_GRAYTEXT`, `COLOR_BTNFACE`). The terminal grid's
background, foreground, selection and cursor follow those colors too, unless
`"terminal_follow_high_contrast"` is false — then the theme stays inside the
grid and the chrome still follows. The 16 ANSI colors stay on the theme either
way, so a program's red is still red.

`"follow_system_text_size"` (default true) multiplies UI chrome and the
terminal font by Accessibility text size, a percent from 100 to 225 read from
`HKCU\Software\Microsoft\Accessibility\TextScaleFactor` (the value
`UISettings.TextScaleFactor` persists; Bayan does not link WinRT). An explicit
`font_size` is the size at 100% and is still multiplied. DPI is a separate
multiplier applied after that: pixels = points × text scale × dpi. Set the
option to false to keep the point size absolute; DPI still applies. Ctrl+wheel
changes the 100% point size, and the text scale multiplies that too. A change
to either setting is re-read on `WM_SETTINGCHANGE` / `WM_SYSCOLORCHANGE`.

`"osc_notify": true` lets programs raise desktop toasts through OSC 9,
OSC 777 and OSC 99. It is off by default because any output can carry
those sequences (an ssh host, a `cat`'d file, an install script). When on,
the toast's title is always «بيان · tab» and the program's text is cleaned
and capped. Bayan's own toasts (a long command finished, the bell) follow
`notifications` and need no opt-in.

`"shell_integration"` defaults to **on** (leave the key out and it stays
on). `false` starts new panes with no OSC 133 injection. It applies to
PowerShell, Git Bash and MSYS `bash.exe` (not `git-bash.exe`, which is a
GUI launcher), WSL bash and zsh, fish, and cmd. Nushell prints its own marks.
`bash -c` and `bash script.sh` are not injected. An unknown program — dash,
`sh`, a Windows `zsh.exe` — is never injected, even when the key is on. Bash is
started with a temporary `--rcfile` (`--login` is dropped, because bash
would ignore the rcfile). A login shell then reads `/etc/profile` and the
first of `~/.bash_profile`, `~/.bash_login`, `~/.profile`, and does not
also read `~/.bashrc` — that is bash's own rule, and Ubuntu's profile
already sources it. A non-login shell reads `~/.bashrc` only. The user's
`PROMPT_COMMAND` is kept; `$?` is restored immediately before it runs, so
starship and oh-my-posh still see a failed command. `PS0` emits `C` as a
raw OSC (not `\[ \]`, which bash would print as SOH/STX). Nothing is
written into the user's home. WSL reads the distro's login shell from
passwd (`getent`, or `/etc/passwd` when getent is absent). Bash gets that
rcfile. zsh gets a `ZDOTDIR` only while its startup files load, then the
user's `ZDOTDIR` is restored (or unset, if it was unset) so history and
tmux keep the user's directory. fish, dash, or any other default shell is
exec'd with no rcfile. Windows paths become Linux paths through `WSLENV`
(`/up`) and, if the value still looks like `C:\…`, `wslpath -u`. OSC 7
percent-encodes the path as UTF-8 bytes, including spaces and Arabic, and
`cygpath`/`wslpath` run once per directory, a directory that does not
convert included. cmd's `PROMPT` keeps the user's own text and adds `$E`
marks for `A` and `B` only. The plain `$P$G` also gets its folder in green; a
`PROMPT` you set keeps its own look. cmd has no hook that runs when a command
starts, and no way to report `ERRORLEVEL` as that command's exit, so the
gutter stays unknown and a `D` mark is not invented. The nonce travels in
`BAYAN_PROMPT_NONCE` and is removed before a child inherits it. cmd never
receives it: it would have to live in `PROMPT`, which every child
inherits, so cmd's marks carry no nonce and are not trusted. An
elevated token (Run as administrator) does not source user rc files, sets
`INPUTRC` and `HISTFILE` to `/dev/null` so `~/.inputrc` cannot run a
macro. Elevated Git Bash is started with `--noprofile` before `-i` and
does not read `/etc/profile`: that file runs `git-prompt.sh`, which
executes `~/.config/git/git-prompt.sh` and `~/bash_completion.d/*.bash` as
administrator. `HOME` is an empty directory in the integration folder
until the rcfile restores it, including a non-login `bash.exe -i`.
`PATH` and `MSYSTEM` come from the Git
install, preferring `/ucrt64` (Git for Windows 2.56) over `/mingw64`.
Git's own prompt is kept. Elevated WSL bash still reads the distro's
`/etc/profile`, with `HOME` pointed at the rcfile directory for that
read. Inherited `XDG_DATA_DIRS`, `XDG_CONFIG_HOME`,
`BASH_COMPLETION_USER_FILE` and `BASH_COMPLETION_COMPAT_DIR` are cleared
first. After `HOME` returns, `BASH_COMPLETION_USER_DIR` stays on the
integration directory. Tab completion then runs with a `PATH` that was
filtered before it was made local, and is never empty: `/mnt` entries,
relative entries, and directories that are not root-owned or that are
group- or world-writable are removed, and a command path is reduced to
its name so a completion beside `/mnt/c/.../bin` or `./zzcmd` is not
sourced. ssh and the other system completions still load. Each `PATH`
entry is resolved through its symlinks and its trailing slash before it is
judged, so a root-owned link to `/mnt/c` is refused for where it points,
and `/x/bin/` is checked against its parent `/x` (it used to be checked
against itself, twice). The command the loader is given is found by
position, the first argument after the options, because
`_comp_load [-D] [--] cmd [args...]` may carry more after it; taking the
last word left a `/mnt/c/.../cmd` path whole whenever one argument
followed. `_comp_realcommand` (bash-completion 2.12 and later) is wrapped
too: it follows a command's links to its real path and the loader looks
for completions beside that, so a real path whose directory fails the
same test is reported as no real path. `PATH` is split with `read`, not
by an unquoted expansion, so an entry such as `/usr/*` is not globbed
into a list of directories. Reproduced before the fix against a stand-in
for the 2.12 loader on Linux bash 5.2, with planted completions: a
symlinked command, a trailing-slash entry under a user-owned parent, and
a command followed by one argument each sourced the planted file; after
it none does and a legitimate completion still loads. The stand-in was
written for the test; bash-completion's own file was read, not run.
`the_completion_filter_refuses_each_planted_shape` runs every branch in a
real bash with `/usr/bin/stat` replaced by a function, because under Git
Bash no directory is owned by uid 0 and the older planted test passed
through the empty-`PATH` fallback alone. Removing the `/mnt` case, the
uid test, the mode test or the fallback each changes a line it asserts
(checked by hand on Linux). Not run here: a WSL distro, an elevated
token, or the real bash-completion package. Elevated zsh ends `.zlogin` with
`unsetopt rcs`, so exit does not read `~/.zlogout`. oh-my-posh is not inited from the user
profile. A failed elevation query is treated as elevated. Elevated scripts
are created under the real ProgramData folder
(`SHGetKnownFolderPath(FOLDERID_ProgramData)`, not the `PROGRAMDATA`
environment variable) with a random name, a protected DACL for SYSTEM and
Administrators, and a high integrity label. A normal pane uses the user
temp directory with a DACL for the current user only. The directory is
removed when the pane closes, and a later launch deletes `bayan-si-*`
directories older than 12 hours that this user owns. A name that is not
one of those random directories is not deleted.

`scrollbar.position` is `right` (the default, in Arabic and in English),
`left`, or `hidden`. `scrollbar.width` is the thickness in logical pixels,
clamped to 2–24, default 8, then multiplied by the display scale. `padding`
scales the same way, so at 150% an 8px bar (12 physical pixels) still fits
in the default padding (15) and is not clipped to an unscaled 10. The drawn
width is still capped by that physical padding, and padding 0 hides the
outer bar. `scrollbar.autohide` (default on) drops the bar one second after
the last scroll or hover. The bar is drawn in the window padding, or in the
side-by-side seam, never on a grid cell, so the last column stays visible
and clickable. The resize grip on the bar's side is 2–6px and never wider
than the old edge. Corners and that grip resize the window, including the
top 6px of the caption buttons and the outer pixels of the close button;
the pointer is the resize arrow there, because it is chosen from the same
decision as the click. A scrollbar track beats a side grip, so the thumb
drags instead. The ConPTY column count is the grid width divided by the
cell width. Padding grows with the display scale, so at 150% and 200% the
grid is narrower and a pane can lose a column even with the bar hidden. A
side-by-side split widens the seam to the bar, which can cost one more
column per pane: at 1280px with 11px cells the two panes are 56 and 56,
where a 1px seam was 57 and 57. It is hidden with no scrollback
and on the alternate screen. The thumb is at least 16px, or the bar's
width when that is wider. The thumb follows smooth scroll's sub-line remainder.

`config.json` is watched while Bayan is running. A change is re-read
after about 200 ms of quiet, including when an editor saves by renaming
a temp file over the real one. Theme, colors, font family and size (the
grid is laid out again and the PTY is resized), key bindings, padding,
cursor, opacity, and the other live settings apply without a restart.
A save from the settings panel is recognized as Bayan's own write, so
it is not loaded again. A file that does not parse is left alone: the
last good settings stay in effect and a small notice shows the error.
A read that fails because another program holds the file is retried
for about 150 ms first. Deleting or renaming the file keeps the running
settings (not defaults), so a later panel save writes them back.
Scrollback applies to new panes, the shell to new tabs, restoring tabs
on the next launch, the plugin list after a restart, and the kitty
keyboard protocol in new panes. When one of those changes, the notice
names it. `osc52` is config-file
only (there is no settings-panel row). Leave it out or set `"off"`.
`"copy"` lets a focused window accept OSC 52 clipboard writes from the
focused pane. Reads are separately disabled by default: `"osc52_read": true`
allows a focused pane to request a one-time Arabic/English confirmation.
Enter approves that request; Esc refuses without returning clipboard data.
Each new request needs consent, and requests during other overlays or copy
mode are ignored. The clipboard is read only after approval, with a 64 KiB
limit and no broadcast to other panes. Copy decoding has a 64 KiB backstop;
one scan sees about 48–51 KiB.

Reliable query/reply transport needs the pinned Microsoft console host:
run `powershell -File scripts/install-conpty.ps1 -OutputDirectory <Bayan-folder>`.
It installs the verified `conpty.dll` / `OpenConsole.exe` pair and license.
Bayan checks both hashes, Microsoft's publisher, and cached revocation state,
and keeps the verified files locked. Rejection falls back to Windows' inbox
ConPTY, which can strip OSC 52 queries/replies. Elevated Bayan never loads
the optional bundle. This is not a signed Bayan installer or an automatic
update service. External links in elevated windows are refused; open them
from a normal window instead.

## Tab colours, clipboard reads, terminal type and privacy

Assign persistent colors by exact tab name (Ctrl+Shift+R renames a tab),
SSH title, or folder title in config.json:

```json
{
  "session_colors": { "production": "#fb1153", "staging": "#22aa44" },
  "osc52_read": false
}
```

`"tab_title_mode"` chooses what names a tab: `"dir"` (the folder, as shipped),
`"command"` or `"shell"`. With `"command"` the tab shows the title its program
gives itself (lazygit, Zellij and most full-screen programs set one), and the
command line until it does. A name you typed always wins.

The colored strip is separate from busy/progress indicators and never
changes program output. Changes reload live. Windows High Contrast takes
precedence. Pin a descriptive tab name when distinguishing hosts: a color
is a visual reminder, not verification of the connected machine.

Clipboard reads remain blocked, including when `osc52_read` is enabled.
An experimental per-request consent path is preserved separately: the live
inbox-ConPTY test did not carry the query or its reply to the program, so
that experiment is not part of the adopted feature set.

New panes advertise `TERM=xterm-256color` and `COLORTERM=truecolor`, using
a common remote terminfo entry. SSH does not install files on a server.
Use a remote tmux session for work that must survive an SSH/VPN disconnect;
local splits alone do not provide that persistence.

Bayan sends no usage telemetry. Local session state, explicit exports,
and opt-in diagnostic measurements stay on this computer. SSH and programs
the user runs retain their own network behavior.

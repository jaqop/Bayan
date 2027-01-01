# Using Bayan

- [Shortcuts](#shortcuts)
- [Command palette, zoom and search](#command-palette-zoom-and-search)
- [Search, export, and session identity](#search-export-and-session-identity)
- [Full screen, clear, reset, new window, duplicate tab](#full-screen-clear-reset-new-window-duplicate-tab)
- [Starting Bayan from a command line, Explorer or the taskbar](#starting-bayan-from-a-command-line-explorer-or-the-taskbar)

See also [Settings](SETTINGS.md), [SSH](SSH.md), [Images](IMAGES.md),
[Scripting](SCRIPTING.md) and [Text direction](BIDI.md).

## Shortcuts

Every one of these can be changed: open the settings and press **Shortcuts**,
or use the names on the right under `keybinds` in `config.json`. They follow
the key, not the letter, so they work on any keyboard layout.

| Action | Shortcut | `keybinds` name |
|---|---|---|
| New tab | Ctrl+T | `new-tab` |
| Close pane | Ctrl+Shift+W | `close-pane` |
| Search | Ctrl+F | `search` |
| Search regular expression | Ctrl+Shift+F | `search-regex` |
| Export pane history | Ctrl+Shift+S | `export-history` |
| Export history with timestamps | Ctrl+F6 | `export-history-timed` |
| Log output to a file | Ctrl+Shift+F6 | `log-output` |
| Settings | Ctrl+, | `settings` |
| Copy selection | Ctrl+Shift+C | `copy` |
| Select All | Ctrl+Shift+A | `select-all` |
| Paste | Ctrl+Shift+V | `paste` |
| Split: side by side | Ctrl+Shift+E | `split-h` |
| Pane below | Ctrl+Shift+O | `split-v` |
| Agent cockpit | Ctrl+F7 | `cockpit` |
| Previous command | Ctrl+Shift+Up | `prompt-prev` |
| Next command | Ctrl+Shift+Down | `prompt-next` |
| Claude mode | Ctrl+F2 | `claude-toggle` |
| BiDi mode | Ctrl+F3 | `bidi-toggle` |
| Reset keyboard | Ctrl+Shift+K | `reset-keyboard` |
| Rename tab | Ctrl+Shift+R | `rename-tab` |
| Type to all panes | Ctrl+Shift+B | `broadcast` |
| Zoom pane | Ctrl+Shift+Z | `zoom-pane` |
| Equalize pane sizes | Ctrl+F9 | `arrange-panes` |
| Copy last output | Ctrl+Shift+L | `copy-last-output` |
| Pause output | Ctrl+Shift+U | `pause-output` |
| Open Quickly | Ctrl+Shift+I | `quick-open` |
| Search all tabs | Ctrl+Shift+M | `global-search` |
| New group | Ctrl+Shift+G | `new-group` |
| Next group | Ctrl+Shift+PgDn | `next-group` |
| Previous group | Ctrl+Shift+PgUp | `prev-group` |
| Copy mode | Ctrl+Shift+X | `copy-mode` |
| Copy clean | Ctrl+Shift+Y | `copy-clean` |
| Full screen | F11 | `fullscreen` |
| Clear scrollback | Ctrl+Shift+H | `clear-scrollback` |
| Reset terminal modes | Ctrl+Shift+J | `reset-terminal` |
| New window | Ctrl+Shift+N | `new-window` |
| Duplicate tab | Ctrl+Shift+D | `duplicate-tab` |
| Move tab left | Ctrl+Alt+Left | `move-tab-back` |
| Move tab right | Ctrl+Alt+Right | `move-tab-forward` |
| Hint jump | Ctrl+Shift+Q | `hint-jump` |
| Side panel | Ctrl+F8 | `side-panel` |
| Go to side panel | Ctrl+Shift+F8 | `focus-side-panel` |
| Review changes | Ctrl+Shift+F7 | `changes` |
| Compose box | Ctrl+F5 | `compose` |
| Prompt style — live preview | Ctrl+F10 | `prompt-style` |
| Reopen closed tab | Ctrl+Shift+T | `reopen-tab` |

These stay as they are: Ctrl+V pastes, Ctrl+C copies a selection or interrupts,
Ctrl+Tab goes through the tabs, Alt+arrows move between panes, Shift+PageUp and
Shift+PageDown scroll, Ctrl+Shift+P opens the command palette, and Ctrl+Alt+`
shows or hides Bayan from anywhere.

## Command palette, zoom and search

The default terminal font is JetBrains Mono at 16; settings and tab controls use independent UI
metrics so a small terminal font does not shrink the controls. Ctrl+V pastes in
shells and TUIs; Ctrl+C copies a selection or sends the interrupt when no text
is selected. Explicit key bindings take precedence.

Interactive Claude startup requests one redraw after its header or resumed input
frame appears, removing preceding shell text while retaining the conversation.
PowerShell examples inside Claude replies remain part of the conversation.
Wrapped launch commands
are detected. Arabic fields, selections and Claude's inverse-video cursor share
the shaped source-cell map; earlier shell scrollback retains its own text order.
An Arabic sentence surrounding a long English phrase keeps its Arabic base
direction even when the English phrase contains more letters.

Press **Ctrl+Shift+P** to open the command palette:

The palette has a responsive card, a separate search field and readable rows.
Click a row to choose it, use the mouse wheel or arrow keys to navigate, and
click outside or press Esc to dismiss. Pointer input stays inside the palette.
Its text keeps its own UI size when the terminal is zoomed.

- Search `تبويب جديد` or a shell name to open that installed shell in a new tab
  without changing the default shell or interrupting the current tab.
- Search `claude` to insert a start or continue command. Confirm the paste card
  to insert it, then press Enter to run it.
- Search `نسخ` to copy a visible link or file path with the keyboard. The list
  is a snapshot of the active pane, deduplicated and limited to 100 targets.
  Selecting a copy entry only writes the clipboard; it does not open the link.
- Choose `إبقاء الجهاز مستيقظًا حتى ينتهي الأمر` ("Keep the PC awake until the command
  ends") before or during a long command, and the PC does not go to sleep by
  itself until that command is over. A cup on the tab shows that it is on, and
  the same entry takes it back. Closing the lid or choosing Sleep still works.
- Choose `مهام المشروع` ("Project tasks") for the build, test and run commands
  of the project the pane stands in: `.vscode/tasks.json`, the scripts of
  `package.json`, Cargo and CMake. The command you choose is written at the
  prompt, and Enter is yours. If the pane is busy or in another folder, it
  waits in a new tab.
- Choose `المنافذ المستخدمة` ("Ports in use") to see which program holds which
  port, those started in your tabs first. Enter on one offers to open it in the
  browser, go to its tab, copy the address or stop the program. A server inside
  WSL or a container belongs to Windows' relay, so it shows no tab.
- Choose `ربط Claude Code ببيان` ("Connect Claude Code to Bayan") to let Claude
  Code open tabs of its own: [Tabs for an agent](AGENTS.md).

- Choose `طرفية جديدة…` ("New terminal…", also at the end of the list of
  shells) to pick the shell and the folder of a new terminal, then where it
  opens: a tab, beside or below this pane, another window, or an administrator
  window. Enter alone opens a tab with the shell and folder shown. In the list
  of folders you can type or paste a whole path. An administrator window starts
  in its own folder.

The list of shells (right-click the tab bar, or "New tab with shell…" in the
menu) also offers Nushell and fish where they are installed, and a shell inside
each running Docker or Podman container.

Custom palette commands remain available through declarative plugins in
`~/.bayan/plugins/`. For example, a JSON plugin can provide
`{"name":"My commands","actions":[{"label":"Claude Code","send":"claude"}]}`.

Use **Ctrl+=** or **Ctrl+plus** to enlarge terminal text, **Ctrl+-** to reduce it,
and **Ctrl+0** to return to your configured size. Numpad plus/minus work too.
Ctrl+Shift+Minus remains available to the running program for undo.

**Ctrl+F** starts a literal search with the current single-line selection,
including Arabic selected inside Claude. Opening it keeps the viewport where
it is; press Enter to search or Esc to close. Multiline or large selections
start with an empty search field.

## Search, export, and session identity

`Ctrl+F` searches literal text. Arabic is found with or without its hamzas and
tashkeel, and with either spelling of a last yeh or heh: `الى` finds `إلى`, and
`مكتبه` finds `مكتبة`. `Ctrl+Shift+F` opens regular-expression
search, marked `[.*]`; Enter finds the previous match and Shift+Enter the
next. An invalid expression clears the highlight. Pasting into either
search field uses Ctrl+V and never sends the query to the shell. Queries
are limited to 4096 characters.

After Enter the bar shows where the hit sits among all hits, top of the
scrollback first: `2/17`, `لا نتائج`, or `تعبير غير صالح` for a regular
expression that does not compile. The count walks the scrollback under the
terminal lock, so it stops at 1000 and shows `1000+`. It runs on Enter,
not on each keystroke, and editing the query clears it. Proven on a real
`Term`: `a.b` counts 1 as literal and 2 as a regex, the position follows
the current hit, an unclosed group is reported, and a screen of
one-character hits stops at the cap.

`Ctrl+Shift+S` exports the focused pane's retained scrollback and screen
to a new UTF-8 file in `~/.bayan/exports/`. The notice shows its path.
It preserves logical Arabic and soft-wrapped lines without moving the
viewport or changing the selection. It contains text, not ANSI sequences
or images. Export is explicit; this is not automatic disk session logging.

## Review changes

**Ctrl+Shift+F7**, or "Review changes" in the command palette, shows everything
that is not committed in the pane's repository: what went in red, what came in
green, and the changed part of a line a shade stronger. The files stand in a
column beside it when the window is wide enough. It follows the files while it
is open, so what an agent writes appears as it is written.

Tab and Shift+Tab go from file to file, the arrows and the wheel scroll, Enter
or a click on a file's name opens it in the editor, Esc closes. A click on a
file in the side panel's Changes list opens the view at that file.

Git runs only in a repository you allowed, by the same question and the same
list (`side_panel.trusted`) as the side panel, and never in an administrator
window. Nothing here changes a file.

## Compose box

**Ctrl+F5**, or "Compose box" in the command palette, opens a box at the bottom
of the window for a command or message of several lines. Enter starts a new
line, Ctrl+Enter sends, Esc hides it and keeps what you wrote. Each line runs in
its own direction, Arabic from the right and English from the left.

A program that takes a paste as one piece, such as Claude Code, gets the whole
text as one message. cmd runs the lines one after another. In a tab with
several panes, Tab chooses between this pane and all of them; a pane waiting for
a password is left out.

## Full screen, clear, reset, new window, duplicate tab

Five more actions, each with a row in the shortcuts editor, a line in the
command palette and a `keybinds` key:

| Action | Default | `keybinds` key |
|---|---|---|
| Full screen | F11 | `fullscreen` |
| Clear scrollback | Ctrl+Shift+H | `clear-scrollback` |
| Reset terminal modes | Ctrl+Shift+J | `reset-terminal` |
| New window | Ctrl+Shift+N | `new-window` |
| Duplicate tab | Ctrl+Shift+D | `duplicate-tab` |

- **Full screen** is winit's borderless mode on the monitor the window is
  on. The saved window rectangle ignores it, the way it ignores maximized,
  and the resize edges are off. F11 no longer reaches the program; a
  program that wants it needs the action rebound.
- **Clear scrollback** feeds `ESC [ 3 J` to the pane's own parser through
  the reader's counted feed, so the dropped lines count as evicted and
  OSC 133 marks and images keep their rows. The screen stays. On the
  alternate screen it does nothing: that screen has no history.
- **Reset terminal modes** is deliberately not RIS (`ESC c`). ConPTY keeps
  its own copy of the screen and of the color state and sends only what
  changed, so a view cleared or recolored behind its back stays wrong
  until the program repaints. The reset sends what a program should have
  sent on exit: cursor shown, mouse tracking and focus reports off, cursor
  keys and keypad normal, bracketed paste off, an open synchronized update
  closed, and the kitty keyboard stack popped (Ctrl+Shift+K's job, still
  there on its own). It does not fix colors or a wrong character set;
  those live in ConPTY.
- **New window** starts a second Bayan process with `--new-window`, the
  jump list's launch. An elevated window starts its child with
  `--elevated` and nothing else. There is still one window per process.
- **cmd's prompt** shows its folder in green and the Git branch at the end of
  the line. In a repository you trusted in the side panel's Changes list, a
  star after the branch says that something is not committed: `(main*)`.
- **Duplicate tab** opens a tab with the focused pane's own command line
  (the one a restored session starts it with) in that pane's folder. A
  pane that lives in the mux server gets an ordinary new tab instead.

With 30 actions the shortcuts editor takes its two columns in a 900px
window as well as the default one.

Proven by tests: clearing drops the history, keeps the screen text and
cursor, and a prompt mark made before it still names its row; the mode
reset turns each leftover mode off and leaves the text, the cursor
position and the color; the new-window argv parses as a plain or an
elevated launch with no folder or command. Not run here: any of it on a
live window. Full screen in particular (the custom chrome and the layered
window under borderless full screen) has only been type-checked. Tests ran
as `x86_64-pc-windows-gnu` under wine on Linux, where the same 13 tests
that need a real Windows fail on `main` too.

## Starting Bayan from a command line, Explorer or the taskbar

`bayan --help` shows the common ones in your language.

### Every option

| Option | What it does |
|---|---|
| `-d <folder>`, `--cwd <folder>` | Opens the first tab in that folder |
| `-p <name>`, `--profile <name>` | Opens it with that shell, by its name or its command |
| `-- <command>...` | Runs this program in the tab instead of a shell. Always last |
| `-M`, `--maximized` | Opens the window maximized |
| `--new-window` | Opens a window with one fresh tab |
| `--elevated` | Opens an administrator window after Windows asks. Takes only `-p` with it |
| `--telnet <host> [port]` | Connects with telnet; port 23 when none is given |
| `--ctl <json>` | Sends one request to the running window and prints the answer. Needs `"control_api": true` in `config.json` |
| `--mcp` | What Claude Code starts to open tabs of its own: [Tabs for an agent](AGENTS.md) |
| `--register-context-menu` | Adds **Open Bayan here** to Explorer's menu for your user |
| `--unregister-context-menu` | Removes it |
| `--register-terminal-handoff` | Registers the terminal handoff class for your user. It does not make Bayan the default terminal |
| `--unregister-terminal-handoff` | Removes it |
| `-h`, `--help` | Shows the short help |
| `-V`, `--version` | Shows the version |

`--cwd=<folder>` and `--profile=<name>` work too. Windows itself starts Bayan
with `--handoff` when the handoff class is registered; there is no reason to
type it.

### How they behave

Bayan now starts with one fresh tab. To opt into reopening saved tabs and panes,
set `"restore_tabs": true` in config. Window position and size still persist.

`bayan -d <folder>` (or `--cwd <folder>`, `--cwd=<folder>`) opens the first tab
in that folder; a relative one is taken from the current folder. It goes through
the same gate as every start folder, and a UNC path, a mapped network drive or a
missing folder stops Bayan with an error instead of opening somewhere else. With
`restore_tabs` on, the saved tabs come back and the folder opens as the active
extra tab. `-M` (or `--maximized`) opens the window maximized whatever state
was saved; the saved rectangle is kept for "restore down". `--elevated` refuses
it, like every argument other than `-p`. `-p <name>` (or `--profile`) starts that tab in a detected shell
profile, by its name or its command (`PowerShell`, `PowerShell سريع`,
`cmd.exe`). `-- <command>...` runs that program in the tab instead.
`--help` and `--version` print and exit. An unknown argument is an error: it is
said in the console, or in a window when there is none.

`bayan --register-context-menu` adds **افتح بيان هنا** for the current user
under `HKCU\Software\Classes\Directory\shell\Bayan` and
`Directory\Background\shell\Bayan`, with the command `"<exe>" -d "%V\."`.
The `\.` keeps a drive root from arriving as `C:"`.
`--unregister-context-menu` removes both. This does not write HKLM and does
not ask for an administrator. Windows 11's top-level menu needs package
identity (MSIX, later); until then the entry is under **Show more options**.
`"explorer_context_menu": true` in `config.json` is the installer hook for
the same registration (absent leaves the menu alone; there is no settings row).

The taskbar Jump List lists each detected shell as `"<exe>" -p <name>` (the
profile's name, not its command line), then **نافذة جديدة** (`--new-window`)
and **تشغيل كمسؤول** (`--elevated`). The process sets an explicit
AppUserModelID (`Bayan.Terminal.` plus a hash of the exe path) before the
window exists, and rewrites the list on startup when the detected profiles
differ from the list it last committed. The remembered list is only that
comparison. It is not what gets written back.

`--elevated` is the only way Bayan asks for an administrator. It calls
`ShellExecuteW` with the verb `runas` (the normal UAC prompt) and then exits.
The elevated process is given `--elevated` and, when a profile was named,
`-p <profile name>`. A folder and a command after `--` are refused, and a
profile name that is a path is refused. The elevated process resolves the
name against the shells it detects itself; a command string does not match.
It does not restore `session.json` and it does not start `config.json`'s
`shell` value, because both are files a standard user can write. The window
title and the tab strip show **مسؤول** while the token is elevated. Cancelling
UAC does not open a window. Bayan does not elevate on its own, and the
executable manifest stays `asInvoker`. An elevated window, including one
Explorer started with Run as administrator, does not load `~/.bayan/plugins`
and does not inject oh-my-posh. The prompt picker does not open in that
window, so it neither runs `oh-my-posh.exe` nor rewrites `$PROFILE`. It does
not use `config.json`'s `editor` command. Ctrl+click looks for `Code.exe`
only under Program Files and Program Files (x86), from the known-folder
API, not from `PATH` or `%LOCALAPPDATA%`. If that copy is missing, a confirm
card shows the full path. Enter on that card reveals the file in Explorer
and does not open it by its file association. `explorer.exe` comes from
`GetWindowsDirectoryW`, not from `WINDIR`. A host card remembers whether
Enter browses or reveals, so `HTTPS://` still opens in the browser.
`pwsh.exe` is started only from
`Program Files\PowerShell\7`. `save_state` does not write `session.json`
when the token is elevated, including a rename or a group change, and a
settings change is not written either. The jump-list stamp is not written.
The window says so in Arabic when it opens, and a config-load error keeps
that notice on the same card.

`"terminal_handoff": true` (absent means off; the same switches are
`--register-terminal-handoff` and `--unregister-terminal-handoff`) registers
one per-user COM class,
`HKCU\Software\Classes\CLSID\{A7C3E1B2-4D58-4F0A-9E6C-1B8D5A2F7043}\LocalServer32`,
command `"<exe>" --handoff`. That is the terminal half of Windows Terminal's
handoff (`ITerminalHandoff`, `ITerminalHandoff2`, and `ITerminalHandoff3`).
It does **not** make Bayan the Windows 11 default terminal. The Settings
list is an AppExtension catalog
(`com.microsoft.windows.console.host` and `com.microsoft.windows.terminal.host`
in the same MSIX package). Inbox conhost activates `DelegationConsole` as
`IConsoleHandoff`, which is OpenConsole, and only that process calls
`ITerminalHandoff`, through `OpenConsoleProxy.dll`. Bayan ships neither, and
it does not write `HKCU\Console\%%Startup`. `--handoff` registers the class
and every `EstablishPtyHandoff` returns `E_NOTIMPL`: no shell is started and
no handle is kept. A working default terminal still needs the MSIX package,
OpenConsole, and the proxy DLL.

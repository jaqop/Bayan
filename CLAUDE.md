# Bayan (بيان) — working notes for Claude

An Arabic-first, agent-ready terminal emulator in Rust, for Windows. Rust
successor to [EasyTer](https://github.com/jaqop/EasyTer) (Python/Qt), which
remains the behavioral specification: checked out alongside this repo at
`../EasyTer`, its `dev/test_input_ux.py` and friends define what the keyboard,
selection and BiDi paths must do.

## Layout

| File | Role |
|---|---|
| `main.rs` | the entry point, the event loop, and the types the window is made of (`App`, `Tab`, `Pane`); `window_event` only dispatches |
| `app/` | `App`'s methods, one file per subject (tabs, panes, palette, clipboard…); each file's first line says what is in it. A new method goes in the file of its subject, not in `main.rs` |
| `tests/` | the tests of `main.rs`. Tests of `render.rs` and `term.rs` are in `render/` and `term/` |
| `chrome.rs` | window chrome hit-testing (edges, caption buttons, tab bar, dividers, drag strip) and the left-press order |
| `input.rs` | pointer routing: buttons, motion, wheel, drops, and the pointer side of the close guard and palette |
| `scroll.rs` | smooth scrollback: sub-line pixel offset, wheel easing, and when that offset is cleared |
| `keyroute.rs` | keyboard routing: which overlay owns a press, then the window chords before `keys.rs` encodes it |
| `render.rs` | the dual text engine + shaped-run cache (see below) |
| `render/` | `Renderer`'s methods, one file per subject: `text.rs` shapes and draws a row, `pane.rs` a pane, `bar.rs` the tab bar, `cards.rs` the dialogs |
| `screen.rs` | what puts frames on screen: the processor through a flip-model swapchain on WARP (GDI if that fails), then the GPU once frames get expensive (`Demand`) |
| `gpu.rs` | wgpu: one pipeline, one 2048² atlas, one draw call per frame. On a CPU adapter (WARP) it only shows what `paint.rs` drew |
| `paint.rs` | the same quads painted on the processor, large areas by several threads: how every opaque window starts |
| `render_technical.rs` | keeps paths and numbers left to right inside right-to-left text: where a path with spaces ends, and the mark between two folders |
| `render_direction.rs` | which way a row reads when its first letter does not tell (prompts, logs, CSV, code), and the right-to-left sentences inside a left-to-right row. Its table of rows as drawn is `render/direction_tests.rs`: a new rule gets its row there |
| `boxdraw.rs` | box lines, blocks, shades, braille, sextants and powerline shapes computed for the cell's pixels, never from a font |
| `damage.rs` | which rows of the window changed: a hash per 16 px band, for `paint.rs` |
| `pace.rs` | how often output may read, wake and draw: rests as long as an expensive frame took, never for a key's echo |
| `pack.rs` | packs scrollback lines (blank rest dropped, then text and styles as bytes) once a pane is quiet: one thread for all panes, 256 lines per lock, asleep with no timer when there is nothing to pack. The packing itself is in `vendor/alacritty_terminal` |
| `status.rs` | OSC 7501 program status (what Claude Code reports): records per pane, the summary the cockpit and the amber dot show, the support reply, which must go out before a DA1 answer and only reaches the program through the bundled console host |
| `project_search.rs` | project search: parallel `ignore` walk (cores minus one, at most 8), one shared hit budget, whole-file search for literals and a line at a time for a user's regex |
| `term.rs` | ConPTY via `portable-pty`, VT via `alacritty_terminal` |
| `term/history.rs` | scrolling, selecting, copying and searching a pane's text |
| `reader_fuzz.rs` | test-only: made-up output through `process_chunk`. Where a read ends must not change the screen or the replies, and nothing panics. A new scanner on that path gets its sequence in `SEQUENCES`; `BAYAN_FUZZ_SEEDS=<n>` runs longer |
| `vt_rules.rs` | test-only: what control sequences do to the engine's screen and what it answers, one line per rule. A fix in the vendored engine gets its rule here, because Windows runs it |
| `fuzz/` | libFuzzer on the vendored engine: long reads against one byte at a time with the history packed. Not in CI; `docs/CONFORMANCE.md` |
| `vt_host.rs` | test-only, Unix: runs a program on a pty against `process_chunk`, with no window. `scripts/conformance.sh` runs esctest through it (`docs/CONFORMANCE.md`), so the crate has to keep building on Linux |
| `bidi.rs` | Claude mode: visual → logical BiDi restoration |
| `claude_box.rs` | Claude's input box: its rows, and the direction of the row at the caret, read from where Claude put the caret's blank |
| `bidi_table.rs` | Claude's table rows, visual → logical over the whole row, borders included. `unicode-bidi` is a dev-dependency only: the tests send rows through the real algorithm and back |
| `claude_rows.rs` | Claude's rows after Claude ends: rewritten into logical order in the grid when the prompt returns, and the TUI field rule the painter shares |
| `bidi_ctl.rs` | BDSM / SCP (terminal-wg BiDi controls), filtered out of the PTY stream before the parser |
| `host_resize.rs` | test-only: a recording of the console host around real resizes, replayed; after each step its screen and the pane's must be equal |
| `esc.rs` | the search every PTY scanner starts from: next ESC, stepping over CSI sequences no scanner acts on. A scanner for a new final byte must add it there |
| `line_times.rs` | arrival time of scrollback lines for the timestamped export: one entry per read, not per line |
| `pane_log.rs` | one pane's output to a file while it runs (Ctrl+Shift+F6, off until asked for): lines are taken as they leave the screen, never from the byte stream, and written outside the terminal lock |
| `row_places.rs` | row numbers a pane remembers (prompts, command marks and their output, Claude's first row, line times) followed through a resize, as whole lines above the cursor and cells into the line. A new remembered row is added to `each_point` |
| `awake.rs` | keeps the PC from sleeping while one command runs, asked for by hand: a wish per pane, which follows the state of the pane and never the text of the command, and one Windows power request while any of them holds |
| `new_lines.rs` | the lines a pane finished, for triggers and build issues: taken by the reader right after it wrote them, never by the window's thread, which only picks up the text. With no trigger, a read of 1 KB or more without "error" or "warning" is passed over |
| `output_list.rs` | the last command's output as a palette list: the query keeps the lines that hold it, never letters in order as in the other lists |
| `pasted.rs` | a picture on the clipboard pasted as the path of a PNG in `.bayan/pasted`: saved on its own thread, swept after a week, never from an elevated window or for a remote pane |
| `pick.rs` | what a row holds that is worth copying (commit ids, paths, addresses): the hint labels of Ctrl+Shift+Q beyond links |
| `link.rs` | hyperlinks: OSC 8 spans, detected URLs and `path:line`, the narrow open policy |
| `fonts.rs` | the installed-font scan: started before the event loop, indexed in `%LOCALAPPDATA%\Bayan\fonts.cache`; an elevated process never uses the index |
| `bundled_fonts.rs` | the free terminal fonts inside the program: a family joins the font database only when it is the one in use, so the rest cost no startup, no memory and no stray fallback. The default font, and the Arabic drawn when a terminal font has none |
| `osc7.rs` | OSC 7 cwd reports, parsed then gated by `term::accept_local_cwd` |
| `mouse.rs` | mouse tracking modes 1000/1002/1003, SGR vs X10, focus events (1004), who owns a right-click (menu, paste, program) |
| `keybinds.rs` | action registry + chord map |
| `copymode.rs` | copy mode: keys → alacritty vi-mode motions and selections; horizontal keys swap on RTL cells |
| `lang.rs` | interface language: the Windows display language unless config.json names one, English when it has no translation. `tr("عربي", "English")` pairs at the point of use, `trf` with `{name}` slots. Every other language is a row in `LOCALES` and `locales/<id>.tsv` keyed by the English text; `every_string_is_translated` fails on a missing one in any of them, so a new string needs all of them. The longest matching locale tag wins (`zh-tw` over `zh`). `rtl()`, `lead_x`/`trail_x` for which edge text starts from. Never give a label a fixed width measured in Arabic or English |
| `icon.rs` | the app icon's letter: ب for languages in the Arabic script, B for the rest; window, taskbar and tray follow the interface language live. The exe file and pins made from it stay ب |
| `tooltip.rs` | the one hover-tooltip system: delay and placement, pure and tested |
| `session_file.rs` | `session.json` for several windows: one entry each, the last saved on top. A window writes only its own and a start takes those whose window has ended, told by a named mutex, not a process id |
| `keep.rs` | programs outlive the window: closing hides it and its process stays; a bare launch finds it by a window property and brings it back. `on_close`, the close card's keys, the tray menu |
| `keys.rs` | keyboard → VT byte sequences (ported from EasyTer) |
| `kitty.rs` | kitty keyboard protocol encoder, layout-aware alternate keys |
| `layout.rs` | a tab's split tree: side-by-side and stacked splits nest in any mix; leaves index the tab's flat pane list. The side-by-side seam widens to hold a scrollbar. `dock` puts one tab's tree at a pane's edge of another (a tab dragged off the bar) |
| `groups.rs` | tab groups: a group id TAG on each tab (tabs never move in the flat list), the group order and labels, the stay-in-group close rule |
| `localpath.rs` | no-follow walk: is a drive path local in every component, links read but not followed (link probe, new-tab cwd) |
| `mru.rs` | most-recently-used tab order for Ctrl+Tab, walkable within one group |
| `suggest.rs` | the rest of a command from earlier ones, faded after the cursor (cmd, bash, PowerShell 5.1), and `history.txt`; `keep` decides what may be written to disk |
| `complete.rs` | Tab at an idle cmd prompt: word tables for git and other tools, what several answers share, or a list. `None` leaves the key to cmd |
| `git_refs.rs` | the branch and ref names read from `.git` as plain files on one thread. Never runs git, never reads a git config; a name cmd could run is not offered. The star for changes is asked of `side.rs` and its trusted list |
| `aliases.rs` | one alias list as doskey macros, bash/zsh and PowerShell functions; never in an administrator shell |
| `portable.rs` | `bayan-data` beside the exe in place of `~/.bayan`, and the Git inside it. Ask `config::bayan_dir()` for a path, never `USERPROFILE` |
| `shells.rs` | installed-shell detection (ported from EasyTer's `profiles.py`) |
| `dialog.rs` | the message window for `--help` and start errors: Windows' task dialog, right to left where the language is, plain message box without it. The newer common controls load only for it (`assets/dialog.manifest`), never at an ordinary start |
| `cli.rs` | argv: `#45`'s `-d`/`--cwd`, plus profile, `--` command, `--maximized`, `--elevated`, handoff, help, version |
| `skin.rs` | the interface's colours, worked out from the theme's background, text and palette, or the system's under High Contrast. Chrome takes every colour from `self.skin`, never a literal; measures are in `render.rs`'s `mod pt`, in points |
| `settings.rs` | the settings card, a child module of `render.rs`: one table of rows (`Row`), pages, control kinds, one layout that drawing and clicks share. A new setting is a `Row` with a label, a page and a control, plus its value and its change in `app/settings_panel.rs` (`setting_value`, `change_setting`) |
| `icons.rs` | the interface's icons: a Lucide subset packed into `fonts/BayanIcons.ttf` at private codes |
| `look.rs` | test-only: paints each scene of the interface through `paint.rs` into a picture, no window needed: `BAYAN_LOOK=<folder> cargo test -- --ignored pictures_of_the_interface` |
| `menu.rs` | right-click menus that open a menu beside them (shells, history, themes with live preview): placement, which row is in view, and the icon of every action |
| `context_menu.rs` | per-user Explorer "Open Bayan here" (HKCU only, behind `RegistryStore`) |
| `hkcu.rs` | the one place that writes the registry: values and keys under HKCU. `Live` refuses every key its owner (`context_menu.rs`, `handoff.rs`, `jumplist.rs`) did not name |
| `win32.rs` | the small Win32 helpers several modules need: NUL-terminated UTF-16, System32's path |
| `diff.rs` | the view of what is not committed: Git's diff read into lines on a thread, which part of a line changed, what is in view. Git runs behind the same trusted list as `side.rs` |
| `compose.rs` | the compose box: the text, its caret, selection and undo, and where the caret is in a shaped line. Sending is in `app/compose.rs` |
| `elevate.rs` | `--elevated` → `ShellExecuteW` verb `runas` only; argv is `--elevated` and optional `-p <name>` |
| `jumplist.rs` | taskbar Jump List (`ICustomDestinationList`) and the explicit AppUserModelID |
| `handoff.rs` | per-user `ITerminalHandoff` COM class, default off; not the Windows default terminal |
| `shellint.rs` | OSC 133 injection for Git Bash, WSL bash/zsh, and cmd (PowerShell's wrapper stays in `term.rs`) |
| `spell.rs` | English spell check of the line being typed (Claude's box, quoted prose in a command): which words are prose, a verdict per word from Windows' `ISpellChecker` on its own thread, and the correction, which looks at the screen before it deletes |
| `ssh.rs` | OpenSSH tab: System32 `ssh.exe`, `~/.ssh/config` hosts, injection-safe argv |
| `sftp.rs` | the SFTP browser: `sftp.exe` batches, each a new login that starts with `cd` to the folder on screen |
| `askpass.rs` | the card that answers ssh for SFTP and forwards (password, new host key): `bayan.exe` is ssh's own askpass helper, a per-connection key guards the pipe, answers are wiped and only an open SFTP browser keeps one. A changed key never becomes a question |
| `forwards.rs` | port forwards: contained `ssh -N` children, the reason of one that ends |
| `tasks.rs` | the project's tasks as commands: `.vscode/tasks.json`, package.json scripts, Cargo, CMake. Files are read behind the same local-path gate as a new tab and nothing is run: the command is written at the prompt, without Enter |
| `ports.rs` | the listening ports, the program of each and the pane whose shell started it. Stopping one looks again at who holds the port while the process handle is open |
| `containers.rs` | a shell inside each running Docker or Podman container, for the list of shells. Asked on a thread when that list opens, never in an administrator window |
| `telnet.rs` | telnet as a pane fed by a socket in this process. Never a child: a program without a console of its own gets none from ConPTY |
| `ctl.rs` | the control pipe behind `--ctl`: one JSON line in, one out |
| `agent.rs` | tabs for an agent: the window's end of the pipe `bayan --mcp` uses. Off by default, never elevated, a card per process, and only panes that process opened, by pane id. What each request does is in `app/agents.rs` |
| `agent_mcp.rs` | `bayan --mcp`: MCP over stdio, both the handshake of 2025-11-25 and the stateless 2026-07-28; finds its window by walking up its ancestors |
| `mux.rs` | opt-in per-user mux: named-pipe server, detach / reattach / kill |
| `posh.rs` | oh-my-posh theme picker with a live ANSI preview |
| `plugins.rs` | declarative JSON plugin host (`~/.bayan/plugins/`) |
| `lua_host.rs` | sandboxed `config.lua` and allowlisted executable plugins |
| `side.rs` | the optional side panel, closed until its button or Ctrl+F8: tabs, the pane's folder as a tree, and `git status`. Geometry, hits and the worker thread that reads; nothing is read while it is closed or shows tabs. `Side::sel` is the keyboard's row (Ctrl+Shift+F8), `None` while the keys are the terminal's. Its folders pass the same gate as a new tab's cwd, and Git runs only in a repository listed in `side_panel.trusted`: the user's click on the panel's first row puts it there |
| `scrollbar.rs` | per-pane scrollbar in the padding or the split seam: thumb from viewport/total and `display_offset`, hit-tested only outside the grid |
| `config.rs` | `~/.bayan/config.json`, optional and BOM-tolerant. `scrollbar.position` (`right`/`left`/`hidden`), `scrollbar.width`, `scrollbar.autohide` |
| `config_watch.rs` | reload that file on change: debounce, rename-replace saves, keep the last good config on a parse error |
| `theme.rs` | Windows light/dark: `system`/`dark`/`light`, the palette pair, and the theme-change event |
| `a11y.rs` | High Contrast color mapping and the system text-size multiplier, pure and tested; the Win32 read sits behind `read_snapshot` |
| `toast.rs` | `Shell_NotifyIcon` balloons as native toasts, zero WinRT |
| `screen_reader.rs` | screen-reader tree: each pane is a document in logical order, with the caret, the selection, and a coalesced live region (AccessKit, which speaks UIA on Windows) |
| `conpty_load.rs` | test-only: the planted-`conpty.dll` probe, with vendored `conpty_resolve.rs` |
| `latency.rs` | key-to-frame latency samples for `BAYAN_PROFILE` runs (times only, never the key) |

Test counts come from `cargo test -- --list` and the CI test summary, not
manual totals in this file. Explicit native host probes and measurement
probes are ignored by the default suite; see their annotations and Measuring.
`tools/perf-gate` (`cargo test --manifest-path tools/perf-gate/Cargo.toml`)
is the perf job's gate test and is not part of that cargo count.

## Measuring

Measure before optimizing, in release builds:

- **Reader throughput and scrollback memory**, headless:
  `cargo test --release -- --ignored measure_ --nocapture --test-threads=1`.
  It prints MB/s through `process_chunk` (Bayan's whole per-read path) against
  the bare vte parser, for plain, colour-heavy and Arabic output, and private
  bytes once the scrollback is full and after as much again.
  `measure_reader_stages` times each pass `process_chunk` makes over a read on
  its own, so a slow one shows up by name.
- **Building a frame**, headless: `measure_frame_building`, run the same way,
  prints the time to copy the grid and to build its quads for a full screen of
  Latin, coloured and Arabic text with one letter changing per frame.
- **Key-to-frame latency**, live: `cargo build --release --features dev-hooks`,
  then `scripts\measure-latency.ps1 -Exe <that exe>`. It types through
  SendInput (only while Bayan has the foreground) and summarises the
  `BAYAN_PROFILE` latency lines. It covers winit's key event to the PTY echo
  and to the GPU submit; the OS input queue and the display are outside it.
  CI does not use SendInput. `perf-gate latency` sets
  `BAYAN_TAP` so the process calls `keyroute::type_key` (the same function
  a winit press reaches, timed from that call). `BAYAN_TYPE` is not the
  latency path: it writes the PTY and never calls `key_sent`.
- **Idle memory and idle redraws**, CI: `perf-gate idle` on that
  same binary. Private bytes after a quiet tab, then two 5 s windows
  (`BAYAN_FRAME_COUNTERS` writes `%TEMP%\bayan_frame_counters.txt`).
  The minimized window is report-only until `MINIMIZED_REDRAW_REQUIRED`
  in `tools/perf-gate/src/lib.rs` is flipped. The same script opens ten quiet
  tabs (`BAYAN_TABS=10`: private memory, zero redraws) and runs `type` on
  a 16 MB file (seconds to the last frame, peak private memory).

CI gates these on every pull request (the `perf` job).
`tools/perf-gate` compares the probes' `PROBE` lines with
`perf/baseline.json`. The baseline is the hosted runner's own figures,
not the author's machine. Reader throughput is a share of vte per corpus,
and scrollback is private megabytes once full; both fail more than 10%
worse, and a 10% improvement is reported so the baseline can be raised.
Startup milliseconds are a backstop at twice the slowest job seen. The
tighter check is `first frame presented` over `screen ready` within one
start, which held at 1.18 to 1.24 and fails above 1.40. Key-to-frame p95
is gated too, from `BAYAN_TAP` (not SendInput): baseline 10 ms, fail
above 20 ms, and fewer than 40 samples fails. Idle private memory fails
above 18.7 MB. A visible idle window must present and redraw zero times.
The minimized window is measured and report-only until
`MINIMIZED_REDRAW_REQUIRED` is set. `perf/README.md` has the hosted runs.

Figures from 2026-11-10 on the author's machine (22bc5d6 + this harness):
`process_chunk` 83 / 49 / 100 MB/s for plain / SGR / Arabic, which is 57 / 27 /
48% of vte alone; scrollback +33 MB at 10k lines and +303 MB at 100k, flat after
that; latency p50 1.4 ms key->frame (0.5 ms to the echo), p95 1.7 ms over 100
keys. A control run with no shell reading input recorded no samples.

After the reader fixes (Ground fast path and a reused CSI buffer in
`bidi_ctl`, a first-byte `find`, OSC scanners skipped on reads with no
`ESC ]`): `process_chunk` 117 / 88 / 151 MB/s, 79 / 51 / 73% of vte.

## Invariants — do not "simplify" these

**The text engine is deliberately dual.** Rows without Arabic render on a
strict grid (ASCII batched into column-pinned runs; icons, powerline, box
drawing, CJK per cell, compressed to fit). Rows with Arabic shape as whole
lines so cosmic-text applies UAX#9. Grid fidelity wins for TUIs; correct text
wins for prose. Unifying the two paths breaks one or the other — this is the
core design, not an accident.

**On RTL rows, logical column ≠ visual x.** Cursor, selection, and hyperlink
hit-testing must resolve through the shaped layout, never by multiplying a
column index by cell width.

**Hyperlinks never go through a shell.** OSC 8 is read off the cell
(`Cell::hyperlink`), not parsed again. Ctrl+click opens `http` and `https`
via `ShellExecuteW` with the URI as the single `lpFile`. A `file` URI
association-opens only an allowlisted document or media type (`.txt` `.md`
`.log` `.json` `.csv` `.pdf` and the image extensions in `link.rs`).
Everything else, including no extension, is revealed in Explorer. Source
files reach the editor only as `path:line`. UNC, `\\?\`, `\\.\`, `\??\`,
a colon after the drive letter, a comma, a quote, and `\\` anywhere are
rejected with `term::accept_local_cwd` / `unc_or_device` before any
`exists` call. Then `localpath::walk_live` must say `Local` before
anything stats the path: no `DRIVE_REMOTE`, and every symlink or junction
on the way resolved, without following it, to a local drive. Anything else
is refused (`RefuseReason::NotLocal`), never revealed — Explorer would
follow the link. Do not replace the walk with a check on the opened
file's final path: that open has already connected to the share.
An existing 8.3 name is expanded with `GetLongPathNameW`
and both checks run again; a `~` component that cannot be expanded is
revealed. `path:line` goes to the editor's `Command` argv, or to
`%WINDIR%\explorer.exe` with raw `/select,"<path>"` when no editor is
configured — never to the file's association. `{file}` `{line}` `{col}`
are substituted once, after the template is split, and the path is
absolute. A relative path with no pane cwd is refused. Userinfo
(`good.com@evil.com`) and a non-ASCII host show the real host (punycode
for IDN) and wait for the confirm card (`Enter يفتح`). The refuse card
says `Enter يغلق` and does not open. `javascript:`, `ms-*`, `data:`,
control characters, and bidi overrides are refused. `exists` and the open
run on the `bayan-link` thread, which initializes COM first. The window
asks `link::click_owner` before `mouse::Route::press`: Shift keeps local
selection and wins over Ctrl, a plain click while tracking is on belongs
to the program, and `overlay_blocks_mouse` (including the link card)
blocks the click. HIDDEN cells are not clickable. Link spans are cached
per row and dropped on PTY damage, scroll, and relayout; the hover is
cleared on that wakeup too.

**A suggestion is drawn, never in the grid.** `PaneFrame::ghost` goes into the
painter's cells only, so the command read off the screen at Enter, copy,
search and the screen reader never see it. A key that goes out clears it,
because it was about the text before that key.

**Nothing of a repository runs because a shell stands in it.** The branch at
cmd's prompt and the names Tab offers come from `git_refs.rs`, which opens
`HEAD`, `packed-refs` and the `refs` folder behind the same local-path gate as
a new tab. Do not call `git` there, and do not read `.git/config`: it can name
programs to start. The star of a branch with changes does run Git, on a thread of
its own, and only through `side::changed`, which asks `side_panel.trusted` first. `SessionMeta::prompt_cwd` comes only from the `cwd=` on the
B mark of `cmd_setup` and ends at Enter, so the prompt of a PowerShell or an ssh
started in cmd gets neither the branch nor the Tab. That mark can be printed by
anything, so Tab also asks `process::cmd_is_busy`: completing writes to
whatever reads the pane. Tab works from the line on
screen, so it waits until the keys before it are echoed (`echo_due`).

**Claude mode is narrow on purpose.** Claude Code (Ink) applies BiDi itself on
Windows and emits Arabic in reversed visual order, so `bidi.rs` reverses UAX#9
rule L2 to get logical order back. Every other full-screen program — vim,
less, htop — emits LOGICAL Arabic and must never be reversed. PowerShell emits
logical too. Detection matches the *invoked program* (`cmd_is_claude`):
`claude`, `npx claude`, `C:\...\claude.exe` match; `vim claude.py` and
`git log claude` do not.

**Right to left is not only Arabic.** `bidi::is_rtl_script` is the test for a
letter that runs right to left (Hebrew, Syriac, Thaana and NKo too), and
`is_ltr_letter` takes any script that runs the other way. `is_arabic_letter` is
only for what is Arabic alone: joining, fonts, and digits, which UAX#9 treats
differently after Arabic (AN) than after Hebrew (EN).

**A Claude row's direction is not its first letter's.** In visual order the
left edge is where an RTL sentence ends, so `مرحبا test` starts with `test`.
`render::restored_dir` takes the base from `line_is_rtl_visual`, the guess the
restoration itself used. Latin then Arabic is ambiguous, and `claude_box::learn`
settles it from the caret; do not go back to counting letters alone. In a row
of the input box the terminal's cursor column is a place in the text, never a
cell to draw over. When Claude ends, `claude_rows::settle` makes its
rows logical once, before `claude_from_abs` is cleared; it must cut a row into
the same fields as the painter, so both use `TuiSplit`.

**Arabic-Indic digits are not Arabic letters.** `٠-٩` and Persian `۰-۹` form
weak LTR runs; ١٧٥ must stay ١٧٥. `is_arabic_letter` excludes them explicitly.

**The terminal's sheet is what the frame leaves, not a quad.** The panes' ground
is the frame's clear colour, under inline images, so `draw_frame` paints the
window around the sheet, corners included. A filled sheet would cover images.
The bar is laid out left to right from its start, and `flip` mirrors it for a
right-to-left language: compare positions through `flip`, not raw x.

**A font size is pixels at 100%, not points.** The code says points, but
nothing multiplies by 96/72: Bayan's 16 is Windows Terminal's 12.

**Combining marks travel with their base.** Tashkeel, shadda, tanwin — a plain
`.rev()` puts marks before the letter they sit on. Reverse clusters, not chars.

**Whether Windows orders the words of a toast depends on its updates.** In July
2026 this PC laid them left to right as they came, so Bayan reversed Arabic
text; by December (26200.10251) it did the whole of UAX#9, and the reversal made
Arabic read backwards. `toast::orders_words` lists what was seen, and any other
Windows gets `word_by_word`, which reads right on both. Before changing it, send
raw text through `Shell_NotifyIcon` from another program and look.

**Smooth scroll is a pixel offset on the primary screen only.** `scroll.smooth`
defaults on. A touchpad fraction shifts the viewport and draws one extra
history row, clipped to the pane; a wheel notch eases in. `false` is the
old whole-line wheel. Alt-screen wheels stay arrows, and mouse reports use
the shifted row (the history sliver above the viewport is not row 0). A
stale idle fraction is cleared when output arrives at the bottom. A wheel
notch still easing, or a touch that moved within the last easing window,
is kept — continuous output must not swallow the scroll. An alt-screen
transition, a resize, and a font change clear it too. Copy-mode keys snap
it onto a whole line first.

**Chords resolve by PHYSICAL key.** Ctrl+T must fire when that key's logical
char is "ف". This is the Arabic-layout guarantee and it extends to user
rebindings. Note the scar: Ctrl+, for settings lost this fight, which is why
settings is also in the bar's menu button (…). Prefer a click target over a punctuation
chord for anything new.

**The M18 rustybuzz bypass is retired — do not resurrect it.** M20 moved to
cosmic-text 0.19, which shapes through harfrust with default OpenType features,
so the ordinary batched `Buffer` ligates on its own. rustybuzz left the tree.
If ligatures regress, fix the cosmic path; do not reintroduce a second shaper.

**Mica and Acrylic are NOT reachable — do not retry.** Measured, not assumed:
this machine's DX12 surface reports `alpha_modes = [Opaque]`, so the swapchain
cannot carry per-pixel alpha, and wgpu exposes no composition swapchain
(`CreateSwapChainForComposition`) to get one. Both Windows 11 materials show
through per-pixel-transparent regions, so with an opaque surface there is
nothing for them to show through. The pre-WinUI fallback fails too, and for a
reason worth remembering: `SetWindowCompositionAttribute` with
`ACCENT_ENABLE_ACRYLICBLURBEHIND` was tried and produced a sharp, unblurred
desktop behind the window — `LWA_ALPHA` blends the whole window uniformly and
bypasses DWM's blur, so the layered-window transparency Bayan already has and
the accent blur are mutually exclusive. The existing `opacity` setting is the
only transparency available on this path.

**A resize pulls nothing out of the scrollback.** The console host keeps its own
copy of the screen, has no scrollback, and reflows from the top. So a higher or
wider pane gets blank rows under the text, and the pane is resized before the
host (`Session::resize`), which asks for the cursor right after. Filling the new
rows from the history looks nicer and puts everything the shell writes next on
the wrong row.

**Elevation is a UAC prompt and nothing else.** `--elevated` calls
`ShellExecuteW` with verb `runas` and exits. The new process receives
`--elevated` and, if a profile was named, `-p <name>` only. It resolves
that name with `shells::find_profile_by_name` (the stored command does not
match). It does not restore `session.json`, does not load
`layouts.json` and does not spawn `config.shell`. It does not load `~/.bayan/plugins`, does not inject oh-my-posh, and does
not open the prompt picker. It does not use `config.json`'s `editor`
template. `Code.exe` comes only from Program Files via
`SHGetKnownFolderPath`. A missing editor is a reveal-only card: Enter runs
`explorer.exe /select` and does not association-open. `explorer.exe` comes
from `GetWindowsDirectoryW`, not `WINDIR`. A host card stores Browse or
RevealOnly, so `HTTPS://` still opens in the browser. `pwsh.exe` is only
`Program Files\PowerShell\7\pwsh.exe`. `save_state` does not write
`session.json` while elevated. A failed elevation query is treated as
elevated. No environment block, registry value,
pipe, or file carries the request. The jump list's admin task is
`--elevated` with no profile.

**A pane ends when its output pipe does.** That needs
`ReleasePseudoConsole` right after the spawn (`vendor/portable-pty`), or the
console keeps its own pipe open and `UserEvent::Exit` never comes. SSH tabs
reconnect from that event: exit code 255 is a failed connection and -1 (all 32
bits set) one that broke, anything else is a logout. Do not go back to searching the output for words.

**The PowerShell profile loads from our script, not from PowerShell.** The
command line keeps `-NoProfile`; `powershell_setup` takes the nonce out of the
environment first, then dot-sources the `$PROFILE` files, then wraps the
prompt. Dropping `-NoProfile` instead would hand the nonce to every program a
profile starts. Never when elevated, nor when the user's command says
`-NoProfile`.

**A scrollback row is not a slice.** `pack.rs` may have packed it, so
`vendor/alacritty_terminal` has no `row[a..b]` and no `row.iter()`: read by
`Column`. Do not add them back; they would return a short row. A row may also be
frozen into bytes, and reading it keeps a decoded copy: any new code that walks
the history must call `Session::history_read` afterwards, or that memory stays.

**cmd's prompt is unproven, the command typed at it is not.** A bare `133;A`
records no mark, because any program can print one. The mark comes from Enter
(`capture_command_core`), so jumping between commands, copying the last output
and the kept command line work in cmd without trusting its bytes.

**An OpenGL texture array needs two layers.** `gpu::array_layers` is why text
draws on the GL fallback; DX12 keeps the exact count for the memory gate.

**A closed window that kept its programs is the same process, hidden.** Nothing
is handed over, so do not move shells to `mux.rs` for this. Closing a hidden
window (`WM_CLOSE`) must end it, or an installer and a task manager cannot; so
must `WM_ENDSESSION`, which is sent and only the subclass sees. An elevated
window is never kept. Every path that shows the window goes through
`reveal_window`, which takes the mark off. `scripts/test-keep.ps1` runs the
whole cycle on Windows, with a standard token: hosted runners are elevated.

**The GPU is not opened at startup.** A DX12 device costs 160 ms and 150 MB in
the driver, so an opaque window starts on `screen::Software` and asks for the
GPU after `DEAR_FRAMES` dear frames. Do not open a device, or anything else
that loads the vendor's driver, on the way to the first frame. A window holds
one flip swapchain at a time: `Software::release` must run before `Gpu::new`.
`"renderer": "fast"` opens a D3D11 device behind the first picture and draws
through GDI until then, never through a flip chain: once a window has shown
one, Windows ignores copies to it.

**A swapchain has the rows the window shows, not the client area's.** winit
sets an undecorated window's client area one pixel lower than the window, so
its last row is never seen, and a buffer that tall is resampled into a blur.
`screen::shown_rows` cuts it for wgpu, and the processor's swapchain is
`DXGI_SCALING_NONE`. Compare a screenshot with a maximized window's before
changing either.

**With no GPU, the shader does not run.** WARP needs 110 to 210 ms for one
1100x700 screen of text, and 70 ms even when the shader samples nothing, so
`paint.rs` draws instead. Two painters, one picture: a change to `SHADER`, the
blend state or `Vertex` has to be made in both, and
`both_painters_draw_the_same_picture` compares them on WARP. Hosted runners
have no GPU, so CI runs the live pixel proofs a second time with
`BAYAN_SHADER=1`; that is the only cover the shader gets.

**Bare F-keys belong to the program.** Bayan's defaults are Ctrl+F2, F3, F6,
F7, F8, F9, F10. F11 is the one exception.

**Shell integration is opt-out and shell-specific.** PowerShell's prompt
wrapper is in `shellint.rs`. Git Bash, MSYS bash, WSL bash and WSL zsh
are built in `shellint.rs` and produce the same nonce-checked OSC 133 A/B/D
bytes. cmd wraps the user's `PROMPT` in A and B with **no nonce**: every
child of cmd inherits `PROMPT`, so a nonce there could be read and used to
forge trusted marks. Its marks are untrusted, like any forged mark. The
command typed behind one (`unproven_cmd`) only picks Claude mode and makes
closing the pane ask first. Never give cmd the nonce in any form. `git-bash.exe`, `bash -c`, and
`bash script.sh` are not injected. An unknown program is never injected.
`$?` is restored before the user's `PROMPT_COMMAND`. A login shell sources
`/etc/profile` and one user profile, not `~/.bashrc` as well. `"shell_integration": false` skips all of them. The nonce is
`BAYAN_PROMPT_NONCE` and is unset before a child inherits it. Do not write
the user's rc files. An elevated token must not source `~/.bashrc`,
`~/.bash_profile`, `~/.inputrc`, or the zsh home files: set `INPUTRC` and
`HISTFILE` to `/dev/null`. Git Bash protection is mandatory even when
prompt marks are disabled; startup-file creation failures refuse the spawn.
Elevated Git Bash passes `--noprofile` and `-p`, with long options before
`-i` and must not source `/etc/profile` (its `git-prompt.sh` runs user
files). Login or not, the rcfile restores `HOME` from `BAYAN_SI_HOME`
with `/usr/bin/cygpath` and then unsets that variable. `PATH` and
`MSYSTEM` come from `/ucrt64` before `/mingw64`. Do not
replace `PS1`: the system prompt (cwd, branch, window title) stays, and
the OSC mark is appended. Elevated WSL bash still reads the distro
profile with `HOME` pointed at the rcfile directory, after clearing
inherited `XDG_DATA_DIRS`, `XDG_CONFIG_HOME`, `BASH_COMPLETION_USER_FILE`
and `BASH_COMPLETION_COMPAT_DIR`. Once `HOME` is real again,
`BASH_COMPLETION_USER_DIR` is the integration directory for both Git Bash
and WSL. The WSL loaders `_comp_load` and `__load_completion` compute a
safe `PATH` before `local`, and never leave it empty (the fallback is
`/usr/sbin:/usr/bin:/sbin:/bin`). Entries that are not absolute, are under
`/mnt`, or are not a root-owned directory (the entry and its parent,
following links) with no group or world write are dropped, using
`/usr/bin/stat`. The command name is passed without its directory, so
`/mnt/c/.../bin/zzcmd` and `./zzcmd` do not load a completion from that
folder. System completions such as ssh still load from the remaining
`PATH`. A failed
elevation query is treated as elevated. `shellint` takes the `elevated` flag `Session::spawn` is given, which is
`elevate::process_is_elevated`, the one token query in the tree.
The script directory comes from `SHGetKnownFolderPath(FOLDERID_ProgramData)`
when elevated, never from the `PROGRAMDATA` environment variable. It is a
random name with a DACL that is not world-writable, and zsh's `ZDOTDIR` is
restored to the user's value before the first prompt. Only a directory
whose name we minted is deleted.

**No Lua value may carry `__close` or `__gc`.** When the instruction hook
ends a call, mlua clears the Lua stack from inside the hook, which closes
every to-be-closed slot of the running function with hooks off. A
`__close` handler that loops there never returns, and `__gc` always runs
unhooked. So the sandbox's `setmetatable` installs a private snapshot of
the table it is given and refuses those two fields, and `getmetatable("")`
returns `false`. Do not hand a script a live metatable, a userdata, or the
original `setmetatable`. Rejecting `<close>` in the bytecode was the first
fix and missed the closing value of a generic `for`, which needs no
`<close>`.

**The mux pipe is overlapped at both ends.** The window and the server
each park one thread in a read and write from another. On a synchronous
handle Windows serializes the two, so the write waits for the read and
nothing is ever sent. `mux::os::PipeEnd` does every read, write and
connect with its own `OVERLAPPED` and event. Do not swap it for
`std::fs::File`. The server never writes to a pipe from its event loop:
frames go to a bounded queue per window, and a window that fills it is
disconnected with its sessions left detached.

**Start-directory precedence, in order:** a restored session's saved cwd, then
the launcher's directory (a shortcut's "Start in"), then `USERPROFILE`. The
session wins deliberately — restoring a tab in the wrong folder is worse than
ignoring a shortcut — but it is also why a shortcut change appears to do
nothing: `~/.bayan/session.json` is answering first. Delete it when testing
start-directory behaviour. The launcher directory is honoured EXCEPT under `%SystemRoot%`,
because Explorer and the Start menu often hand a process `System32`, and
except when it is Bayan's own folder (Explorer's default cwd — a pane opened
in Downloads would let cmd run a planted `git.bat`). It passes the same
`accept_local_cwd` + `usable_spawn_dir` gate as every other start directory.

**High Contrast and text size are not the palette's `text_scale`.**
`PaletteLayout.text_scale` compresses the command palette when the window
is short. Windows Accessibility text size is `a11y::text_scale_factor`
(100–225%, clamped), stored on the renderer as `system_text_scale`, and
multiplied separately from DPI: pixels = points × text scale × dpi. An
explicit `font_size` is the size at 100% and is still multiplied while
`follow_system_text_size` is on. High Contrast maps chrome through
`a11y::map_chrome` and, unless `terminal_follow_high_contrast` is false,
the grid's fg/bg/selection/cursor through `a11y::map_terminal`. The 16
ANSI colors stay on the theme. Both are re-read on `WM_SETTINGCHANGE` and
`WM_SYSCOLORCHANGE`.
**The accessibility tree stays off the paint hot path.** Until the first
UIA client, `update_if_active` does not run the builder and a redraw does
not even stamp. On Windows that client leaves the adapter active for the
session (deactivate is ignored), so later frames use a stamp — output
generation, cursor, selection, focus, tabs, palette, card — and
[`screen_reader::TreePace`]: unchanged means no rebuild, and a moving stamp is
built at about 10 Hz with a trailing update so the last state is sent.
The full cell copy happens only on those builds. The terminal lock for a
build is held only long enough to copy the visible cells; Claude
restoration and the node tree happen after it is dropped. Pane text is
logical grid order, so Arabic is read as the program emitted it — not the
visually reordered line the shaper draws. Claude rows use the same
visual→logical map as copy. A burst of output is one announcement per
500ms (the tail, not every line), and an OSC 133 finish replaces that
tail with the exit code. Do not build this tree on an unchanged stamp,
and do not hand it shaped glyphs.

**Two performance properties are load-bearing.** The shaped-run cache reshapes
only changed lines (~1.5ms → ~4µs on a cached frame), and a changed line shapes
only its new words (`shape_run_cache`, trimmed in `begin_frame`); rows on the grid are
cached without colour, in `GridRuns`. Differential redraw skips
the GPU submit entirely when the quad set is byte-identical to the last frame,
so a still terminal stops rendering. Anything that churns state every frame
silently destroys both. The atlas grows a new texture-array *page* when one
fills — it does not wipe.

## Build, test, verify

```
cargo build              # debug
cargo run --release
cargo fmt                                   # CI runs cargo fmt --check
cargo clippy --all-targets -- -D warnings   # CI fails on any warning
```

The tree is rustfmt-clean with default settings. Run `cargo fmt` before
committing. The whole-tree reformat is listed in `.git-blame-ignore-revs`,
so `git blame` skips it.

**Tests stay out of `~/.bayan`.** Nothing in a test calls `config::load` or
`plugins::init`, so the live `config.json` and plugins are never read, and
`plugins.rs` sends its failure log to `%TEMP%\bayan-test-plugins.log` under
`cfg(test)`. Up to October 2026 the guidance here was to delete
`config.json` before `cargo test`. That was never the real coupling. The real
one was the plugin tests appending deliberate `b_broken` failures to the
user's `plugins.log`. Keep any new test that needs a home directory on a temp
path, the same way.

**`cargo test` does NOT relink `target/debug/bayan.exe`.** Run `cargo build`
before any launch-and-screenshot round, or you will verify a stale binary. This
already happened once and nearly buried a real fix as a no-op.

Being a GUI app, most behavior isn't unit-testable. The established loop is
build → launch → screenshot → inspect → kill. Every debug hook below exists so
a feature can be reached **without injecting keyboard input** — honour that
principle when adding new ones. The hooks are read through `dev_hook()` in
`main.rs`: they are live in debug builds and compiled out of release builds
unless you build with `--features dev-hooks` (BAYAN-010 — `BAYAN_TYPE` types
into a shell and `BAYAN_PROFILE` writes to `%TEMP%`, so a shipped binary must
not honour them). Read any new hook through `dev_hook()` too, and never log
key identity or typed text:

| Env var | Effect |
|---|---|
| `BAYAN_SHOW_NOW=1` | show the window immediately (it normally stays hidden until the first frame, ~0.4s, to avoid a white flash) |
| `BAYAN_SETTINGS=1` | open the settings panel on startup |
| `BAYAN_SHORTCUTS=1` | open the keybinding editor |
| `BAYAN_PICK_THEME=<n>` | open settings and apply theme *n*, so a click's live effect is screenshot-verifiable |
| `BAYAN_SPLIT=1` | start with the first tab pre-split (pane machinery) |
| `BAYAN_ARABIC_FONT=<family>` | draw terminal Arabic in that font for this run (config.json untouched) — with `BAYAN_TYPE`, compare Arabic fonts side by side |
| `BAYAN_LANG=<id>` | start in that language (`en`, `ja`, `de`…, an id from `LOCALES`) without touching `config.json` |
| `BAYAN_SHELLS=1` | open the tab bar's shell menu at startup, as a right-click on the bar would (it fills in when shell detection reports) |
| `BAYAN_MENU=<menu\|shells\|history\|themes\|tab\|tab-colors>` | open the right-click menu once the renderer is ready, with that menu open beside it; `tab` is the active tab's own menu, `tab-colors` that with the colours open |
| `BAYAN_GROUPS=1` | add a second tab to the first group, then open a second group of one tab: the group chip and the per-group tab bar |
| `BAYAN_COCKPIT=1` | open the agent cockpit |
| `BAYAN_SIDE=<tabs\|files\|changes>` | start with the side panel open on that list, `config.json` untouched |
| `BAYAN_GUARD=1` | arm the PASTE guard with a 3-line sample (not the close guard — the name misleads) |
| `BAYAN_TYPE=<text>` | feed text into the first pane's PTY — the hook for ligature and shaping checks. Not the latency probe: it skips `key_sent` |
| `BAYAN_TAP=<n>` | after the prompt is quiet, call `type_key` `n` times (`a`, then Backspace, 150 ms apart). CI key->frame path. Capped at 200 |
| `BAYAN_IDLE_BUSY=1` | open a second tab, leave it in the background, and keep pumping output so the minimized redraw probe has a busy tab |
| `BAYAN_TABS=<n>` | open tabs until there are `n` (capped at 32), each running this start's `-- argv` when there is one, then switch back to the first. The many-tabs memory probe |
| `BAYAN_REOPEN=1` | open a second tab, close the first, and bring it back as Ctrl+Shift+T would; with `BAYAN_SPLIT` its panes have to return too |
| `BAYAN_FRAME_COUNTERS=1` | with `BAYAN_PROFILE`, atomically replace `%TEMP%\bayan_frame_counters.txt` (`redraws=N presents=M`) on each redraw entry and successful present. The latency probe leaves this unset |
| `BAYAN_SHADER=1` | open the GPU at once and draw through the shader, even where the adapter is the processor |
| `BAYAN_LOSE_GPU=1` | after the first picture from the GPU, lose the device as a driver update does; the window has to go on without it |
| `BAYAN_PASTE=<text>` | once the renderer is ready, put text (for `@picture`, a small picture) on the clipboard and right-click the focused pane's centre through the real right-click path (`right_click_owner` → `mouse::right_click`) — right-click paste without injecting mouse input. Overwrites the clipboard |
| `BAYAN_PALETTE=<query\|1>` | open the command palette at startup, pre-filtered by the query (`1` opens it empty) |
| `BAYAN_LIST=<tasks\|ports\|new>` | open the project's tasks, the ports in use or the new-terminal list at startup |
| `BAYAN_DIFF=<file\|1>` | open the view of what changed at startup, at that file |
| `BAYAN_COMPOSE=<text>` | open the compose box at startup with that text |
| `BAYAN_PROJECT_SEARCH=<query>` | open the project-search palette at startup with the query already walking the pane's folder (M42 capture without keystrokes) |
| `BAYAN_COMPLETE=1` | with `BAYAN_TYPE`, press Tab once cmd has echoed all of that text |
| `BAYAN_OUTPUT_LINES=<query>` | press Enter on what `BAYAN_TYPE` typed (give it no `\r`), and list the lines of its output that hold the query |
| `BAYAN_AWAKE=1` | choose "Keep the PC awake until the command ends" at startup, before any command: it holds for the first one. `powercfg /requests` lists it (administrator only) |
| `BAYAN_SPELL=<menu\|n>` | right-click the first misspelled word of the focused pane, or write the first suggestion over `n` of them, as the menu would. Feed the text with `BAYAN_TYPE` or the control API |
| `BAYAN_POSH=1` | open the oh-my-posh prompt picker at startup |
| `BAYAN_TOAST=<title\|1>` | fire a sample toast at startup (M19 A/B loops without rebuilding) |
| `BAYAN_ATLAS_STRESS=1` | shape a large spread of unique glyphs to force page-1 atlas growth |
| `BAYAN_ATLAS_RESET=1` | fill the real allocator to its eight-page cap once per renderer, before frame geometry; verify the white texel, backgrounds, cursor and text survive the reset |
| `BAYAN_PROFILE=1` | startup timeline marks to `%TEMP%\bayan_profile.log` (EasyTer's `EASYTER_PROFILE` pattern), zero cost when unset. Key presses log modifiers only, never the key. Also key-to-frame latency samples and a summary every 25 (see Measuring) |

Start with `Start-Process -PassThru`, sleep ~6s for GPU init, capture the
screen with `System.Drawing`, then `Stop-Process` the pid. Any cleanup in
a capture script deletes one named temp file, never a variable that could
come out empty and fall back to a parent folder: one such script once
issued `Remove-Item` on the user profile root, and only the permission
guard stopped it.

## Conventions

Commits are a sentence about what changed and why, often milestone-prefixed:
`M20: cosmic-text 0.12 -> 0.19 retires the M18 rustybuzz bypass`, or a plain
statement of the fix: `Toast Arabic read backwards: feed the balloon renderer
VISUAL word order`. No conventional-commits prefixes.

Every milestone gets an entry at the end of the list in `docs/HISTORY.md`,
recording what was built *and what was proven*. That file is the project log.
Keep failed approaches and upstream limits in it; M14 flagging cosmic-text
0.12's featureless shape plan is why M20 was a clean swap rather than a
surprise.

`README.md` is the front page, for people deciding whether to use Bayan:
pictures, a download, features in a line each. No milestones, measurements or
reasons there. A new feature changes it only when a user would look for it.
How a feature or a setting works goes in `docs/` (`GUIDE.md`, `SETTINGS.md`,
`SSH.md`, `IMAGES.md`, `SCRIPTING.md`, `AGENTS.md`, `BIDI.md`, `BUILD.md`), and a new
shortcut in `GUIDE.md`'s table too.

Window input decisions are pure functions beside the code that acts on them:
`chrome::left_press`, `input::press_route` and `motion_route`,
`keyroute::key_owner`, `link::click_owner`, `mouse::right_click`. A new branch
in the press chain or the key path is a new case there with a test, not another
`if` in `window_event`, which only dispatches.

Dependencies stay few and deliberate. M19 delivered native toasts with zero new
crates by reusing the `windows-sys` features already present for the quake
hotkey. Prefer that over pulling in WinRT/COM.

## Project skills

`skills-lock.json` pins `rust-best-practices`, `rust-testing`,
`m15-anti-pattern`, `windows-desktop-e2e`, `unsafe-checker` (for a change to an
`unsafe` block or a Win32 call), `webgpu-specs` (first-party from
the wgpu repo — WebGPU/WGSL spec text for work on `gpu.rs`),
`mutation-testing` (are the tests of a changed file worth anything),
`cargo-fuzz` (for `fuzz/`), `benchmark-optimization-loop` (one speed idea at a
time against a baseline) and `design-critique` (on `look.rs`'s pictures). Add one with
`npx skills@1.7.6 add`: newer versions rewrite the lock and blank the hashes of
the other skills. The skill trees
themselves are not in the repo (`.gitignore`); `.claude/skills/` exists only
after `skills experimental_install` restores them.

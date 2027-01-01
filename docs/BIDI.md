# BiDi controls and the current directory

Bayan's language-agnostic BiDi test corpus ([`tests/fixtures/bidi_cases.json`](../tests/fixtures/bidi_cases.json))
is referenced as an ecosystem benchmark in the upstream
[Ghostty BiDi discussion](https://github.com/ghostty-org/ghostty/discussions/9774).

Two escape sequences from ECMA-48 / the terminal-wg "BiDi in Terminal
Emulators" recommendation, which `alacritty_terminal` 0.26 does not act on
(mode 8 is an unknown SM/RM parameter; `CSI Ps SP k` is not in its CSI
dispatch). Bayan strips them from the PTY stream before the parser, including
when a sequence is split across reads.

- **BDSM** — `CSI 8 h` implicit (Bayan applies UAX#9; this is the initial
  state, so a shell that never sends BDSM still gets Arabic), `CSI 8 l`
  explicit (the application already ordered the text, so that pane is not
  reordered and Claude-mode restoration stays off).
- **SCP** — `CSI 1 SP k` LTR, `CSI 2 SP k` RTL, `CSI 0 SP k` or `CSI SP k`
  back to the default (first strong character). The direction applies to the
  current line when the cursor is in column 0, and to the lines after it.
- Both apply only while a command is running or the pane is on the alternate
  screen, so `cat` of a file that contains them cannot restyle the prompt.
  OSC 133 A and D reset them as well. They also reset on RIS (`ESC c`,
  including `ESC ESC c`, `ESC` plus a C0 byte then `c`, and `ESC` plus a
  byte >= 0x80 then `c`) and when a `?1049` / `?47` / `?1047` CSI is seen,
  including a colon subparameter such as `?1049:0`, even if a second one in
  the same read toggles the mode back. A resize drops SCP stamps when the
  column count changes (rows reflow); a row-only resize and a same-size
  resize leave them. A BDSM or
  SCP that ends an open OSC is stripped only after that OSC is closed, so
  the text after it is not swallowed.

`bidi.honor_bdsm` defaults to **true**, so explicit mode overrides Bayan's
auto-detection. Set it false to keep that detection when an application
sends `CSI 8 l`:

```json
{ "bidi": { "honor_bdsm": false } }
```

`bidi.mode` is mintty's `Bidi=2/1/0`. `"full"` (2, the default) is the
behavior above. `"alt_off"` (1) does not reorder while the program has
entered the alternate screen with `?1049`, `?1047`, or `?47`, including
when that CSI is split across reads, and reorders again after the reset.
Only `?1049` changes alacritty's screen buffer. `?47` and `?1047` are
tracked beside it for this decision and are not rewritten into `?1049`.
`"off"` (0) does not reorder anywhere, so an agent that already ordered
Arabic is not reversed a second time; Arabic shaping is unchanged. An
explicit BDSM still disables reordering on top of `full` and of `alt_off`
on the primary screen when `honor_bdsm` is true. Ctrl+Shift+F3
(rebindable, `bidi-toggle`; bare F3 stays with htop and mc) cycles the focused pane `full → alt_off → off`; other panes
stay as they are, and the corner chip reads `BiDi 1` or `BiDi 0` until the
pane is back on `full`. An RTL paragraph (SCP 2, or auto when the first
strong character is Arabic) is drawn flush with the pane's right edge on
the primary screen. LTR paragraphs, TUI fields, and the alternate screen
stay on the left. On the primary screen, a row with Box Drawing characters
(`U+2500..=U+257F`) is drawn as TUI fields, so an inline TUI's borders
(Gemini CLI's dialogs, `tree`) stay on their columns. Powerline prompts and
Block Elements are not included.

```json
{ "bidi": { "mode": "alt_off" } }
```

## Which way a row reads

With no SCP, the direction of a row comes from its first strong letter, except
where that is known to be wrong. `src/render_direction.rs` holds the rules:

- **Left to right though it opens with Arabic:** a prompt or a path
  (`~/مشاريع $`, `C:\مشاريع>`), a row that names one file (`تقرير.pdf`), a
  record (`الاسم,العمر,المدينة`), a log line with a clock time, `12:نص` from
  `grep -n`, a comment in code, an English sentence with Arabic words in it.
- **Right to left though it opens with Latin:** `README هو الملف الذي…`, and a
  ticked `[x] مهمة`, which starts at the same edge as `[ ] مهمة`.
- **A sentence after something in Latin** keeps its own direction. After
  `error:`, `[WARN]`, a commit id, a prompt, `//`, an opening quote or a tag,
  `الملف README غير موجود` is ordered as one Arabic sentence. After an ordinary
  word (`Read مرحبا in README`, `cp ملف backup`) the row goes on as it is.
- **Columns stay in place:** text parted by gaps of blanks, as `ls` prints it,
  and the line numbers of an editor, which are told by their colour.
- A wrapped row goes on in the direction the row above ended in.

While you type right to left at the end of a left-to-right row, the cursor
stands where the next letter will appear, left of the last one.

All of this is display. The grid, and what you copy, keep the order the program
sent. SCP overrides the direction of a row.

Vim sends Arabic letters already in their joined shapes (`arabicshape`). Bayan
stores the plain letters, so that text can be searched and pasted.

**OSC 7** (`ESC ] 7 ; file://host/path ST`, BEL or `ESC \`) stores the pane's
working directory next to the existing OSC 9;9 report. Only the `file` scheme
is accepted. The path is percent-decoded, `/C:/x` becomes `C:\x`, and the host
must be empty, `localhost`, a loopback address, or this machine's name. Remote
hosts, UNC (`//server/share`, `\\?\`, `\\.\`, `\??\`), control characters, bidi
overrides, and payloads over 4096 bytes are rejected and do not replace a
directory already stored. A new tab or split inherits the directory only when
it exists. `SessionMeta::reported_cwd` is what an OSC 8 resolver should join a
relative `file:line` path against.

After percent-decoding, the path goes through `accept_local_cwd` — the same
gate as OSC 9;9 and `session.json`. UNC, `\\?\`, `\\.\`, `\??\`, a comma or
a quote, a `\\` or `//` anywhere, `..` that climbs past the drive, DOS
device names (`CON`, `NUL`, `PRN`, `AUX`, `CONIN$`, `CONOUT$`, `CLOCK$`,
`COM0`–`COM9`, `LPT0`–`LPT9`, including a superscript digit and a space as
in `CON .txt`), alternate data streams, and bidi controls are rejected
there, before any probe. A report is stored only when no command is running, Enter is not still
pending, and the pane is not on the alt screen. Enter at the prompt sets
`cmd_pending` even when the cursor never moves past the prompt column
(paste and Enter in one chunk, Home then Enter, a wrapped command), and
only a nonce-verified OSC 133 A or D clears it. While it is set, OSC 7
needs the nonce the same way it does while a command is running.
PowerShell's wrapper sends OSC 133 D and A with a per-session nonce, and
only that A arms the report, so a spoofed `133;D` from `cat` cannot. Bash
and zsh emit the same D/A/B bytes (and a C from `PS0` / `preexec`, which
the parser does not treat as a prompt boundary), plus OSC 9;9 and OSC 7
when the directory converts to a Windows path. cmd emits A and B with ST
(`ESC \`), no exit code and no nonce, so they arm nothing. An idle OSC 7
with no trusted 133 (clink in cmd) is still stored. A new tab calls
`GetDriveTypeW` on the drive root and rejects a remote drive, and it
rejects a reparse point without following it, before `is_dir`.

PowerShell gets OSC 7 from the prompt wrapper Bayan already injects (it also
still emits OSC 9;9). cmd does not, so a clink prompt filter does the same
report. Both use an empty host (`file:///C:/…`):

```lua
-- %LOCALAPPDATA%\clink\bayan_osc7.lua
local osc7 = clink.promptfilter(100)

local function encode(path)
  local out = {}
  for i = 1, #path do
    local b = path:byte(i)
    local plain = b == 47 or b == 58
      or (b >= 48 and b <= 57)
      or (b >= 65 and b <= 90)
      or (b >= 97 and b <= 122)
      or b == 45 or b == 46 or b == 95 or b == 126
    out[#out + 1] = plain and string.char(b) or string.format("%%%02X", b)
  end
  return table.concat(out)
end

function osc7:filter(prompt)
  local cwd = (clink.get_cwd and clink.get_cwd() or os.getcwd()):gsub("\\", "/")
  if cwd:match("^%a:") then cwd = "/" .. cwd end
  return "\027]7;file://" .. encode(cwd) .. "\007" .. prompt
end
```

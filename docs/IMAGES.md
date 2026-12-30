# Inline images

Sixel (`DCS q`), Kitty graphics (`APC _G`) and iTerm2 (`OSC 1337 ; File=`
with `inline=1`) are placed on the grid cell under the cursor. They scroll
with that row, leave when the row leaves the scrollback, and clear with
ED 2, ED 3, and RIS. EL and a partial ED leave Kitty graphics in place.
A resize drops them only when the column count changes, which is when rows
reflow; switching tabs does not. The alt screen has its own placements; leaving it
drops those and shows the primary screen's images again. Rows that also
contain Arabic still take the whole-line shaper. Image pixels are never
reversed on an RTL line. Where to anchor the quad in an RTL paragraph is
left for a later decision; this build keeps the image on the cursor cell.

```json
{
  "images": {
    "enabled": true,
    "max_bytes": 20971520,
    "max_width": 4096,
    "max_height": 4096,
    "max_pane_bytes": 67108864,
    "max_session_bytes": 134217728
  }
}
```

`enabled` defaults to true. Over-cap or malformed input is dropped.
Kitty `t=f`, `t=t` and `t=s` (file, temp file, shared memory) are always
rejected: nothing in this path opens a local path, and there is no setting
that turns them on. Direct transmission (`t=d`) accepts raw RGB (`f=24`),
RGBA (`f=32`) and PNG (`f=100`), including chunked `m=1` / `m=0`. iTerm2
payloads are PNG.

ConPTY is created **without** `PSEUDOCONSOLE_PASSTHROUGH_MODE` (`0x8`).
The flags are inherit-cursor, the resize quirk, and Win32 input mode
(`vendor/portable-pty/src/win/psuedocon.rs`). In that mode conhost parses
DCS and APC and does not forward them, so a real Windows console host will
not deliver Sixel or Kitty graphics. OSC is forwarded, which is why OSC 7,
9, 52 and 133 already work, so an iTerm2 `OSC 1337` is not stripped the way
DCS and APC are. A 96×48 PNG (224 base64 bytes) printed with `cmd /c type`
arrived intact through conhost on Windows 11 26200; larger payloads against
conhost's OSC limits have not been checked (see wezterm#3624 and Rio#1764).

**A Sixel picture moves the cursor as the console host moves it.** The
OpenConsole that comes with Bayan forwards Sixel and moves its own cursor to
the row that holds the top of the last band, counting a cell as 10 by 20
pixels. Bayan does the same count, so what is printed next stands on the same
row in both, and draws the picture to the cells that count gives it, in its
own shape. A picture that is dropped or switched off moves the cursor too.
Not followed: `CSI ? 80 h`, under which the host stays put.

**A Kitty or iTerm2 image never moves the cursor.** The first build reserved the image's
rows the way the protocols ask (`ESC D` per row). Under ConPTY that was
wrong, and live: conhost does not know the image, keeps its own cursor, and
repaints from its own buffer with absolute positions (captured after a
resize: `ESC[H` and every row with `ESC[K`). Bayan's rows then disagreed
with conhost's by the image's height, and the line printed after the image
disappeared. Now the image stays on the rows it arrived on and the text
conhost prints next draws over it (images are drawn first, and a cell with
the default background draws nothing). The cost: conhost's repaint clears
lines with EL, and EL clears an iTerm or Sixel image it touches, so a resize
repaint or `cls` (also all EL) removes the image. Reserving rows is worth
revisiting only with `PSEUDOCONSOLE_PASSTHROUGH_MODE`.

PNG payloads (iTerm2 and Kitty `f=100`, chunked uploads included) and Sixel
are decoded on the reader thread before the terminal lock is taken. For a
chunked Kitty upload the reader keeps its own copy of the base64 until the
last chunk; the store uses that early decode only if its own assembled
base64 is identical. The image filter copies text and CSI runs whole and
steps byte by byte only through `ESC P`, `ESC _` and `ESC ]`: SGR-heavy
output through `process_chunk` went from 76 to 82 MB/s (main: 88).

# Local alacritty_terminal changes

`vendor/alacritty_terminal` is commit
`542147067dd016fc5f49120ef0ba605a98a4e3a7` of
<https://github.com/alacritty/alacritty>, without its `tests` folder (47 MB of
recordings). The grid gives every line a 24-byte cell for every column, so most
of a scrollback is blank cells. What differs from upstream:

- `grid/row.rs`: a row may be *packed*: its last stored cell stands for every
  column from there to the end. Reads by column see no difference, and a write
  past the stored cells makes the row plain first. The immutable range indexes
  and iterators are gone, because a packed row cannot be had as a slice: code
  that needs one does not compile, where it would otherwise read a short row.
  `cells_mut` and `range_mut` replace the mutable ones.
- `grid/row.rs`, `term/cell/frozen.rs`: a packed row may also be *frozen*: its
  cells are written as bytes (runs of one style, the text as UTF-8, repeated
  characters once) when that is smaller. Reading one decodes it into a
  `OnceCell` and keeps the result; `Grid::history_was_read` tells the packer to
  drop those copies, and a write makes the row plain. A row holding a hyperlink
  is never frozen, because its URI is shared with other cells. This adds a
  pointer, so a row is five words and `Storage::swap` swaps five. The compiler
  checks that number; upstream's check is a `debug_assert`.
- `grid/mod.rs`: `GridIterator` keeps the cells of the row it is on.
- `grid/row.rs`: `Row::grow` marks the old width as occupied. Upstream does
  not, so a line cleared in a colour and then widened kept that colour after the
  next clear.
- Three later upstream fixes, taken as they are: `32edde8` (scrolling a region
  while scrolled back), `3eb1538` (`CSI 1 J` cleared one line too few) and
  `407c398` (search over a wide character with no spacer). The first also stops
  Bayan from counting lines as evicted when only a region scrolled.
- `grid/mod.rs`, `grid/row.rs`: with a full history, `scroll_up` prefetches the
  row it will reuse two scrolls later (x86-64 only). Resetting a row reads its
  cells, and the oldest row has usually left the cache.
- `grid/mod.rs`: `Grid::pack_history(limit)` packs history lines, oldest first,
  and looks at each line once; `Grid::unpacked_history` says how many are left.
  `GridCell` requires `Clone`.
- `grid/resize.rs`: a resize marks the whole history to be looked at again.
- `Grid::resized_cursor_line`: the row the cursor's text is in after a resize
  that held the cursor at the top of the screen. `src/row_places.rs` counts
  from it.
- `grid/resize.rs`: the screen reflows the way the console host reflows its own
  copy of it, from the top. Rows a narrower screen adds use up the blank ones
  under the text before the top goes into the history; a wider or higher screen
  gets blank rows under the text, where upstream pulls lines out of the history;
  and a line that starts in the history and ends on the screen is reflowed as two
  until all of it is in the history (`Row::wrap_end`). Upstream's rules left the
  two screens on different rows, and the host writes by row and column.
  `src/host_resize.rs` replays a recording of the real host against this. A
  search does not find a word cut by such a break. While scrolled back, the first
  visible line stays in place; upstream keeps the last one.
- `term/mod.rs`: deleting characters takes the wrap mark off the row instead of
  carrying it along with the text.
- `grid/mod.rs`: `Grid::history_limit`, and `Grid::lines_scrolled`, which counts
  the lines that ever went into the history, also while it is full or the view
  is scrolled back. Bayan numbers rows by it.
- `term/cluster.rs`, `term/mod.rs`: `input` puts a character that continues a
  grapheme cluster (joined emoji, skin tones, the second half of a flag) into
  the cell before the cursor, and U+FE0F widens that cell to two. The bundled
  console host measures text this way, so the cursor stays where it says. Adds
  `unicode-segmentation`. Tests are in Bayan's `src/term.rs`.
- `term/width.rs`, `term/cluster.rs`: vowels written after their letter
  (Bengali, Tamil, Kannada, Malayalam and others), half-width katakana's voiced
  marks and the soft hyphen take a cell, where `unicode-width` gives none.
  A stack of consonants in Khmer, Javanese or Balinese takes a cell for each,
  because Unicode 15.1 did not call it one cluster. Both are what the bundled console host
  does; its widths for 3,700 strings were read off it with a probe. The rules
  are in Bayan's `src/vt_rules.rs`.
- `term/mod.rs`: DECRQM for mode 2027 answers 3, permanently set.
- `term/arabic_forms.rs`, `term/mod.rs`: `input` stores the letter behind an
  Arabic presentation form, and a lam-alef as a lam with the alef in its cell.
- `event.rs`, `term/mod.rs`: `Event::ColorSchemeRequest` for `CSI ? 996 n`, and
  mode 2031 as `TermMode::COLOR_SCHEME_UPDATES`. Bayan sends the reports.
- `term/mod.rs`, `term/cell.rs`: the callers of the removed indexes.
- `term/mod.rs`: `primary_grid` and `primary_grid_mut`, the grid with the
  scrollback whichever screen is shown. Bayan counts evicted lines on it.
- `event.rs`, `term/mod.rs`: `EventListener::reply` and `Term::reply`, so a reply
  made outside the parser keeps its place among the parser's own.
- `term/mod.rs`: the scroll margins and origin mode follow the DEC manuals.
  Upstream moved the cursor through them with CUU, CUD, CNL and CPL, added the
  margin twice when a relative move met origin mode, reported the cursor from
  the top of the screen in that mode, and kept the margins after DECALN.
  DECRST 6 homes the cursor.
- `term/mod.rs`: edits agree with the bundled console host, whose copy of the
  screen must not drift from this one. DCH with a count past the end of the row
  no longer blanks what is before the cursor. IL and DL leave the cursor in the
  first column. ICH, DCH, ECH, ED and EL 1 and 2 end the wait to wrap; EL 0 does
  not, as upstream, because grep sends it after a match that may end at the
  edge. Erasing, deleting or pushing half of a wide character blanks both.
- `term/mod.rs`: DECSC also saves origin mode and the charset in use, for each
  screen, and leaving the alternate screen restores them.
- `term/mod.rs`: `soft_reset` (DECSTR, `CSI ! p`), which upstream ignores, and
  `report_setting` (DECRQSS) for the colours, the margins and the cursor shape.
  Neovim asks the first to know whether 24-bit colour works when `COLORTERM`
  did not come along, as over ssh. Tests for these are in `src/vt_rules.rs`.
- `grid/row.rs`: `Row::written` gives the plain cells of a row, up to the last
  one written. `None` for a packed row, so it cannot return a short one.
- `term/mod.rs`: `Handler::input_str` writes a run of one-cell characters into
  its row at once, and `input_wide_run` a run of Chinese characters, Korean
  syllables or emoji. Other wide and combining characters, an emoji after a
  joiner, insert mode, a line drawing charset and a run that would cut a wide
  character in half (`replaces_whole`) still go through `input`.

`packing_the_history_never_changes_the_grid` feeds two terminals the same random
output and resizes, packs one of them at random moments, and compares every
cell. When refreshing the crate, also run upstream's recordings against it: copy
`alacritty_terminal/tests` beside `src` in a scratch folder and add
`"columns": <len of inner>` to the rows of each `grid.json`, which is how the 45
of them were run for this change.

- `term/mod.rs`: a window title is kept up to 4 KiB and the title stack up to
  256 deep. Upstream keeps 4096 copies of a title of any length.

- `Cargo.toml`, `term/mod.rs`: no dev-dependencies and no `grid_serde` test, the
  only one that needed one. Cargo tests a path crate from here (`cargo test -p
  alacritty_terminal --lib`, which CI runs) only when it has none.

# Local cosmic-text changes

`vendor/cosmic-text` is commit `4fe1195e6451d6aaa3dc383895d6fd366ea9fc7b` of
<https://github.com/pop-os/cosmic-text>, with only its `src`, licences and
README. `Cargo.toml` lost the benches, examples and dev-dependencies. What
differs from upstream:

- `shape.rs`, `ShapeWord::build`: a word is shaped in one piece for each font,
  weight or slant in it, and the pieces were laid left to right even in a
  right-to-left word. `(מהיר)` with its first bracket in another font, or a bold
  Arabic word with a plain colon after it, put the wrong end first. Each later
  piece of a right-to-left word now goes to the left of the ones before it.
  Upstream's main branch still had this on 2026-12-30.
  `a_right_to_left_word_in_two_styles_stays_in_order` in `src/render.rs` checks
  it.
- `shape.rs`, `ShapeLine::layout_spans`: when a line begins with text that runs
  against it, such as the number in `#2 عملي`, one word of that text was not in
  the line's width, and the line was drawn that much too far left. Only a line
  that continues another one starts inside a word now.
  `a_number_before_a_right_to_left_word_has_its_width` in `src/render.rs`
  checks it.
- `shape_run_cache.rs`: the key has the direction too, because a bracket is
  another glyph in each, and `len` says how many words are held. Bayan turns the
  `shape-run-cache` feature on and trims it in `Renderer::begin_frame`.
  `a_word_from_the_cache_is_the_word_shaped` checks it.

# Local vte changes

`vendor/vte` is vte 0.15.0 from crates.io, without its `doc`, `tests` and
`.builds` folders. What differs from upstream:

- `lib.rs`: text between controls reaches `Perform::print_str` as a run. Its
  default calls `print` for each character, so other users see no difference.
- `ansi.rs`: `Handler::input_str`, whose default calls `input` for each
  character. `REP` repeats the last character of the run.
- `ansi.rs`: REP works only right after the character. VPR ignores the margins
  (`Handler::move_down_through_margins`). `CSI ? J` and `CSI ? K` erase as `J`
  and `K` do, because no cell can be protected.
- `ansi.rs`: `Handler::soft_reset` and `Handler::report_setting`, and LF, VT and
  FF call `Handler::newline`, so new-line mode (`CSI 20 h`) has an effect.
- `ansi.rs`: `CSI ? 996 n` calls `Handler::report_color_scheme`.
- `lib.rs`: the digits of a CSI sequence are read in one loop.
- `lib.rs`: when a read ends inside a character, only that character is taken
  from the next one. Upstream drops a whole character that follows it when
  another begins before the fourth byte.

- `lib.rs`: an OSC is kept up to 8 MiB, the rest is dropped, and its buffer is
  given back when it ends. Upstream's `std` build has no limit.

# Local portable-pty changes

The vendored `portable-pty` stays at upstream 0.9.0. Preserve these changes when
refreshing it; do not overwrite the tree with a clean upstream archive.

- `cmdbuilder.rs`: for `cmd.exe`, an argument with quotes goes out as it is
  inside one outer pair. cmd does not know `\"`.
- `conpty_resolve.rs`: System32-only kernel32 fallback; no PATH/CWD DLL lookup.
- `conpty_bundle.rs`: Bayan-owned module. Reads the compile-time
  `resources/conpty.json` manifest. Both Microsoft package files require
  their exact architecture-specific SHA-256, a valid Authenticode chain,
  leaf publisher `Microsoft Corporation`, and cached revocation checks for
  the chain excluding its root. No network or permission UI is used at
  runtime. Unknown/stale revocation state rejects the bundle.
- The verifier opens ancestors from root to leaf, checks the opened
  directory handles for reparse points, and retains them without delete
  sharing. It retains both image handles without write/delete sharing.
  This prevents replacement between verification, DLL mapping, and the
  later OpenConsole launch. LoadLibraryExW takes a path, not a file handle;
  the retained handles protect that path throughout the host lifetime.
- `psuedocon.rs`: optional pinned bundle first, with inbox fallback on
  rejection or launch failure. Resize and close use the API that created
  each pseudoconsole. Elevated processes never use the optional bundle.
  The 1.22+ Microsoft rewrite forwards VT by default; historical bit 0x8
  now selects grapheme width and is not used for passthrough.
- `psuedocon.rs`: right after the program starts, `ReleasePseudoConsole`
  (bundled host, Windows 11 24H2) lets the output pipe end with the last
  program in the console. Without the export a thread waits for the program
  and closes the console. Upstream leaves that to the caller, and Bayan's
  reader was never told that a shell had ended.
- `psuedocon.rs`: a program that cannot start fails with Windows' own words
  alone. The command and folder in debug form go to the log only.
- The Windows dependency section adds `sha2` and `serde_json`, already
  present in Bayan's locked dependency graph. No crate version was upgraded.

The host-loading approach was reviewed against PR #73 and Microsoft's
Windows Terminal source, then implemented with mandatory pins, strict
publisher/revocation checks, retained handles, and no elevated bundle.
The rest of #73 is not imported or marked merged by this change.

`scripts/install-conpty.ps1` downloads only the pinned Microsoft NuGet
package and verifies both file hashes and Microsoft signatures before
copying the pair. `src/conpty_load.rs` compiles the production verifier
into the Bayan test harness. The explicitly invoked native probes cover
signature/pin acceptance, write locks, and a real console OSC 52 round trip.

- `cmdbuilder.rs`: `env_keys()` exposes raw `OsStr` environment names so
  elevated-spawn sanitation also covers inherited registry values and names
  whose values are not Unicode. The normal command builder remains unchanged.
- `reg_sz.rs`, `cmdbuilder.rs`: a `REG_EXPAND_SZ` environment value gets its NUL
  before `ExpandEnvironmentStringsW` reads it. The registry does not promise
  one, and upstream read past the end of the buffer.
- `inherit_env.rs`, `cmdbuilder.rs`: a variable somebody changed before
  starting Bayan stays changed in its panes, with the registry's new `PATH`
  folders behind it. Upstream overwrote it with the registry's value.
- `procthreadattr.rs`: the attribute list is zeroed words. Upstream used a
  byte vector with `set_len` over memory it had not written.

Elevated Git Bash uses a mandatory protected startup plan independently of
OSC prompt integration. Startup/environment hooks are removed from the final
command builder, including its HKCU environment base. The completion
filter from #71/#81 is integrated; its planted-path branches run in real
Bash tests, with controlled ownership metadata for branches unavailable
on Git Bash. Live WSL-root isolation remains unverified. Do not treat WSL
elevation as a security boundary.

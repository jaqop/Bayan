# Bayan — بيان

**An Arabic-first, agent-ready terminal emulator, written in Rust.**
**طرفية بالعربية أولاً، جاهزة لوكلاء الذكاء الاصطناعي، مكتوبة بلغة Rust.**

[![CI](https://github.com/jaqop/Bayan/actions/workflows/ci.yml/badge.svg)](https://github.com/jaqop/Bayan/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](Cargo.toml)

![Bayan's settings in Arabic](docs/images/settings-ar.png)

## Download

**[Download Bayan for Windows](https://github.com/jaqop/Bayan/releases/latest/download/bayan-setup.exe)**
and run it. It installs for you alone, asks for no administrator, and Windows
lists Bayan under installed apps, where you can remove it. The program is not
signed yet, so Windows SmartScreen may ask: **More info**, then **Run anyway**.

**[حمّل بيان لويندوز](https://github.com/jaqop/Bayan/releases/latest/download/bayan-setup.exe)**
ثم شغّله. يُثبَّت لحسابك وحدك، ويظهر في قائمة برامج ويندوز ويُحذف منها.
البرنامج غير موقّع بعد، فإن سألك ويندوز فاضغط **مزيد من المعلومات** ثم
**التشغيل على أي حال**.

To install nothing, take `bayan-*.zip` from
[the newest release](https://github.com/jaqop/Bayan/releases/latest), unzip it
anywhere and run `bayan.exe`. ومنه أيضًا نسخة بلا تثبيت.

## First minutes

| To | Do |
|---|---|
| Paste | right-click: the first click pastes what you copied |
| See the menu | right-click twice, or **Shift**+right-click to skip the paste |
| Find any command | **Ctrl+Shift+P**, then type its name in your language, English or Arabic |
| Change the look | click **…** in the tab bar, then Theme or Settings |
| See every tab | click **+8** after the last tab, when eight tabs do not fit |
| Show tabs, files and changes beside the terminal | the first button of the bar |
| Open a tab, close a pane | **Ctrl+T**, **Ctrl+Shift+W** |
| Keep programs running without the window | close it and press **Enter**; open Bayan to return |

The interface follows the Windows display language, in 99 languages. The button
under the pages of the settings lists them all, with a search. The
translations have not been read by native speakers yet: a correction is one line
in `src/locales/<id>.tsv`. Cherokee, K'iche', Quechua and Wolof are not
translated and get English. A new language is that one file and one entry in
`src/lang.rs`; a test names every string still missing.

| العربية | English | Русский | 日本語 |
|---|---|---|---|
| ![](docs/images/palette-ar.png) | ![](docs/images/settings-en.png) | ![](docs/images/settings-ru.png) | ![](docs/images/settings-ja.png) |

Bayan is the Rust successor to [EasyTer](https://github.com/jaqop/EasyTer): same mission — a
terminal where Arabic is a first-class citizen and AI agents (Claude Code)
are first-class tenants — rebuilt on a GPU-era foundation.

## Why

Every mainstream terminal fails Arabic: Alacritty renders disconnected
letters, kitty declined BiDi outright, the rest ship half measures. And none
of them treats a fleet of AI agents as a primary workload. Bayan exists for
the intersection nobody serves.

## Architecture (M1)

| Layer | Crate | Origin |
|---|---|---|
| VT emulation | `alacritty_terminal` | Alacritty's battle-tested core |
| ConPTY | `portable-pty` | extracted from WezTerm |
| Shaping / BiDi / fallback | `cosmic-text` | System76's text engine |
| Window / GPU | `winit` + `wgpu` | glyph-atlas quads, one pipeline, vsync |

A reader thread feeds the emulator behind a mutex and nudges the UI thread —
the same architecture EasyTer proved in production. EasyTer's regression
suites (`dev/test_input_ux.py` and friends) serve as Bayan's behavioral
specification; `src/keys.rs` carries the same key-encoding tests.

## Milestones

- [x] **M1** — window + PowerShell over ConPTY + shaped, BiDi-correct text
- [x] **M2a** — dual text engine: non-Arabic rows on a strict grid
      (column-pinned ASCII runs; icons/powerline/box-drawing per cell,
      compressed to fit), Nerd Font auto-pick, zero-width diacritics
      (tashkeel) render
- [x] **M2b** — Arabic rows compress to the window when the shaped line
      overflows; the cursor on RTL rows resolves through the shaped layout
      (logical column ≠ visual x); live monitor-scale changes rebuild metrics
- [x] **M3** — mouse selection (drag / double-click word / triple-click
      line, auto-copy on release), clipboard (Ctrl+V pass-through in TUIs,
      bracketed-paste injection guard), wheel scrollback + indicator +
      Shift+PageUp/Down, Ctrl+F literal search with wrap-around; Ctrl
      shortcuts resolve by PHYSICAL key so they work on Arabic layouts
- [x] **M4** — Claude mode: visual→logical BiDi reversal (EasyTer's
      algorithms, ported with their edge cases), auto-enabled when the
      alternate screen belongs to a `claude` command (Ctrl+F2 = manual toggle,
      green badge); OSC 133 prompt marks injected into PowerShell power the
      command detection; OSC 52 sets the clipboard; OSC 9;9 tracks the cwd
      onto the tab title — all scanned split-safe with carry. OSC 7
      (`file://`) reports the same directory; see "BiDi controls and the
      current directory" below
- [x] **M5** — tabs (Ctrl+T inherits the cwd, Ctrl+Tab cycles,
      Ctrl+Shift+W closes, click to switch; renderer-drawn bar), session
      persistence (~/.bayan/session.json restores every tab in its
      directory), and the agent-cockpit seed: a green busy dot on any
      background tab producing output — you see the Claude that finished
      while you were elsewhere
- [x] **M6** — command-block lights in the gutter (green/red/grey from OSC
      133 exit codes) with Ctrl+Shift+Up/Down prompt jumping; optional
      ~/.bayan/config.json (font_family, font_size); Ctrl+wheel live font
      zoom with Ctrl+0 reset (debounced background renderer rebuilds)
- [x] **M7** — splits: Ctrl+Shift+E side-by-side / Ctrl+Shift+O stacked
      (they nest in any mix, as many as fit), Alt+arrows cycle focus, click
      focuses, green border marks the focused pane, every pane has its own
      PTY size; Claude-row selections now copy LOGICAL-order Arabic; BEL
      from a background pane lights an amber attention dot on its tab
      (Claude asking for an approval — the cockpit signal)
- [x] **M8** — resizable panes (drag the divider; weighted layout, resize
      cursor on hover) and the agent cockpit (Ctrl+Shift+D): a card listing
      every tab — amber = waiting for your approval, green = working, dim =
      idle, with the running command or idle directory; arrows + Enter or a
      click to jump
- [x] **M9** — the shaped-run cache: the paint loop now re-shapes only
      CHANGED lines (generational LRU, EasyTer's dirty-row lesson) — a
      fully-cached frame's shaping cost dropped from ~1.5ms to ~4µs
      (~340×, release build, 40 rows, at 43017b0; `cargo test --release
      measure_cache_speedup_probe -- --nocapture` prints the two figures
      without asserting them, and on 4a570b7 it gave 1.14ms and 5.1µs,
      ~220×); full
      layout persistence: every tab's panes, split axis, weights and focus
      survive a restart (pre-M9 session files still restore)
- [x] **M10** — the wgpu renderer: every frame is one draw call of quads
      (glyphs from a shelf-packed 2048² atlas, solid rects via a white
      texel), WGSL pipeline with straight-alpha blending, vsync'd present,
      DX12-first with GL fallback; Arabic shapes through the same cosmic-text
      cache and rasterizes into the atlas — verified pixel-identical to the
      CPU renderer. The window stays hidden until the first frame (GPU
      init, about 0.4s on the development machine; not measured by any
      test) so there's no white flash.
- [x] **M11** — cap-proof command marks WITHOUT upstream changes: Grid's
      scroll_up advances a non-zero display_offset by exactly the scrolled
      amount, so the feed parks the offset at 1, reads how far it moved,
      subtracts history growth — an exact eviction counter (EasyTer's
      dropped counter, reborn); text attribute fidelity: bold (real Amiri
      Bold bundled), italic, underline, strikethrough, dim, hidden, all
      through the shaping cache and quad pipeline; atlas resets now
      self-heal with one scheduled redraw
- [x] **M12** — the EasyTer parity tail: paste guard (a confirm card before
      any multi-line/huge paste — Enter sends, Esc drops), drag & drop file
      paths (quoted, shell-ready), long-command finish alerts (taskbar flash
      + amber tab dot when unfocused), a global quake hotkey (Ctrl+Alt+`
      summons/hides Bayan from anywhere), and full theme colors
      (bg/fg/16-color palette) in ~/.bayan/config.json
- [x] **M13** — the glyph atlas grows a NEW page (texture-array layer)
      when one fills, instead of M10's wipe-everything reset — no flash even
      with big fonts + emoji + Arabic + CJK all live; the GPU texture array
      is recreated with more layers only on the rare growth. Verified by
      forcing thousands of distinct glyphs across several pages: page-0
      Latin/Arabic and page-N CJK render together, uncorrupted, in one call.
- [x] **M14** — differential redraw: a frame whose quad set is byte-identical
      to the last (and no new atlas glyph) skips the GPU submit entirely, so
      a still terminal stops re-rendering (laptop battery win); ligature
      infrastructure — a `ligatures` config toggle, ligature-capable font
      preference (Cascadia Code / Fira / JetBrains lead when on), and batched
      ASCII-run shaping that forms `-> => != …` the moment the shaper enables
      `calt` (dormant today: cosmic-text 0.12 builds its shape plan with no
      user features — an upstream limit, honestly flagged, not a Bayan bug)
- [x] **M15** — a real in-app settings panel (Ctrl+, or the tab-bar gear —
      a clickable button is layout-proof where a comma shortcut fought the
      Arabic layout): clickable theme tiles with palette previews, live
      apply, persisted to ~/.bayan/config.json on close
- [x] **M16** — the table-stakes settings set, from a survey of what
      Windows Terminal / Alacritty / WezTerm / Ghostty / kitty ALL offer:
      cursor style (block/bar/underline) + blink (530ms rhythm that parks
      solid after 15s idle, so M14's still-terminal-stops-rendering win
      survives), scrollback size, font-family cycler over INSTALLED
      monospace fonts, copy-on-select toggle, bell modes (attention dot /
      system sound / silent), default shell for new tabs (PowerShell 5 /
      pwsh 7 / cmd — the PS family keeps UTF-8 + oh-my-posh + OSC 133,
      others degrade gracefully), content padding, window opacity (layered
      alpha; winit wipes the bit on set_visible, so it's reapplied),
      hide-tab-bar-with-one-tab, and a close guard (Enter/Esc card when
      closing a pane or the window mid-command). The panel itself became a
      ledger: every row reads [control] ··· leader dots ··· [label], the
      book-index idiom. Bonus fix: a UTF-8 BOM in config.json (what
      Windows editors write) no longer silently discards the whole config
- [x] **M17** — the keybinding editor: 12 rebindable actions behind one
      keymap (chords resolve by PHYSICAL key, extending the Arabic-layout
      guarantee to custom bindings), keycap-chip rows, press-to-capture
      with conflict detection, Delete restores defaults, only non-default
      bindings persist. Fixed by design: Ctrl+Tab, zoom, Alt+arrows,
      plain Ctrl+C, the quake hotkey
- [x] **M18** — real programming ligatures: pure-ASCII grid runs shape
      directly through rustybuzz WITH the font's default features (calt/liga
      finally fire — cosmic-text 0.12's shape plan is featureless), then
      rasterize through the SAME SwashCache/atlas via hand-built CacheKeys.
      The baseline comes from the startup probe so both shapers draw on the
      identical line; a font whose substituted advances leave the terminal
      grid falls back to cosmic (ligature fonts encode -> as glyph PAIRS
      precisely to keep per-cell advances). Style quadrants (bold/italic)
      resolve their own faces; Arabic, mixed text and ligatures-off keep
      the cosmic path untouched. Verified live: -> => != === ~~> render as
      joined glyphs in Cascadia Code NF, column-exact, and toggle off cleanly
- [x] **M19** — native toast notifications with zero WinRT/COM: a
      Shell_NotifyIcon tray icon whose NIF_INFO balloons render as real
      Windows 10/11 toasts (Action Center included). Fires when a long
      command finishes while Bayan is unfocused; NIIF_RESPECT_QUIET_TIME
      defers to focus assist, so do-not-disturb files them silently in the
      notification center instead of interrupting. Clicking a toast — or
      the tray icon — summons the window (the msg hook that already serves
      the quake hotkey). A settings toggle (default on) previews itself
      when flipped on; every exit path funnels through one quit() so no
      ghost icon lingers in the tray. The balloon text renderer turned out
      to lay words in LOGICAL order left-to-right — no BiDi reordering,
      RLM/RLO ignored (established by A/B captures) — so Arabic strings
      are handed over in VISUAL word order: Claude mode's philosophy,
      aimed the other way
- [x] **M20** — cosmic-text 0.12 → 0.19: the new engine shapes through
      harfrust with default OpenType features (and grows an explicit
      FontFeatures API), so the ordinary batched Buffer ligates — the M18
      rustybuzz bypass is retired wholesale (enum, direct shaper, hand-built
      CacheKeys, the dependency itself: rustybuzz left the tree, harfrust
      arrived with the bump). Proven equivalent before surgery: a probe
      crate showed 0.19 producing the IDENTICAL glyph pair for `->` that
      the bypass produced. Bonus the bypass never had: mixed Arabic+code
      lines go through the whole-line BiDi path, which now ligates its
      ASCII segments too. Verified live: → ⇒ ≠ ≡ joined AND مرحبا بالعالم
      connected, correctly ordered, on the same line
- [x] **M21** — wgpu 24 → 30, six majors in one hop. The migration is 37
      lines of `gpu.rs`; the obstacle was that wgpu 30 wouldn't build on
      Windows AT ALL. wgpu-hal 30 depends on windows 0.62 directly and on
      gpu-allocator 0.28, which declares `windows = ">=0.53, <=0.62"` — a
      RANGE, and cargo resolved it to 0.58 off our old lockfile, so
      dx12/suballocation.rs passed a 0.58 `ID3D12Heap` into a 0.62
      `CreatePlacedResource` and failed inside a crate we don't own. The fix
      is resolution, not code: `cargo update -p windows@0.58.0 --precise
      0.62.2` pins the range to its ceiling and collapses the graph to one
      windows-core (upstream, same family as gfx-rs/wgpu#6687). The API
      changes that carried meaning: `get_current_texture` no longer returns
      `Result` but a `CurrentSurfaceTexture` enum whose **Suboptimal variant
      carries a usable texture** — render it, or resizes blink;
      `SurfaceConfiguration` gained `color_space`, whose Default is
      documented as reproducing wgpu's historical behavior, which is exactly
      what M10 proved pixel-identical to the CPU renderer, so Default is the
      correct choice and not the lazy one; `present()` moved to `Queue`;
      push constants became `immediate_size`; `multiview` → `multiview_mask`.
      Verified, not assumed: 58 tests pass, a live capture shows ligatures
      still joining and مرحبا بالعالم still connected and ordered on the same
      line (M20 intact through a GPU rewrite), and BAYAN_ATLAS_STRESS forces
      page growth with thousands of CJK glyphs rendering uncorrupted beside
      the page-0 powerline prompt in one frame (M13 intact). Honest scope:
      clippy isn't installed on this toolchain (the build is warning-clean
      instead), and M14's differential redraw wasn't re-measured — the quad
      set is untouched by this change, but that's an argument, not a benchmark
- [x] **M22** — alacritty_terminal 0.24 → 0.26 and portable-pty 0.8 → 0.9.
      One breaking change in the whole tree: vte 0.15 takes `advance(handler,
      &[u8])` instead of one byte per call, batching internally — so the feed
      loop collapses into a single call and gets faster for free. The risk here
      was never the compiler, it was silence: M11's cap-proof eviction counter
      leans on Grid's exact `scroll_up`/`display_offset` semantics, and a minor
      bump could have shifted them without breaking the build. That's what the
      unit test pinning "27 scrolled - 8 kept = 19 evicted" is for, and it still
      passes — 58/58 green. Verified live beyond the tests: the PTY spawns under
      portable-pty 0.9 and real commands run, and the OSC 133 command-block
      lights still read exit codes correctly — green beside `echo ok`, red
      beside a failing command, in the same frame
- [x] **M23** — the tail of the dependency sweep: base64 0.22 → 0.23,
      pollster 0.4 → 1.0, windows-sys 0.59 → 0.61, plus a semver-compatible
      refresh across the tree (bytemuck, serde, serde_json, libc, cc and
      friends). Zero source changes — all three majors landed clean, which is
      worth recording precisely because the two bumps before them didn't.
      **winit stays at 0.30 deliberately:** 0.31 exists only as
      `0.31.0-beta.2`, and a terminal people actually work in doesn't run on a
      beta windowing layer. Verified: 58/58, and a live capture shows the
      OSC 133 marks and Arabic shaping unchanged. Left honest: the toast path
      (Shell_NotifyIcon, the biggest windows-sys consumer) compiles and the app
      runs, but a balloon was not caught on camera — quiet hours file it to the
      Action Center — so that one is built-and-running, not eyeball-verified
- [x] **M24** — kitty keyboard protocol. alacritty_terminal 0.26 already
      parsed `CSI > u` / `CSI < u` / `CSI = u` / `CSI ? u` into a per-screen
      flag stack, and the stack was inert because `Term::new` left
      `kitty_keyboard` at its default of false. Turning it on is the whole
      of the mode tracking. One real bug in that crate came with it:
      `CSI =` updates `TermMode` but the query reply reads the push/pop
      stack, so a set-then-query probe (how an app checks that the flags
      stuck) answered 0. The feed path pops the stale top and pushes the
      mode bits back in front of each query, so the reply matches the flags
      the encoder uses. A zero mode does not push onto an empty stack: a
      startup `CSI ? u` must not invent a level.
      The encoder is EasyTer's `kitty_encode_key` for the disambiguate
      flag — Esc, shift+Enter, ctrl+space, ctrl/alt letters become CSI u;
      plain text and unmodified Enter/Tab/Backspace/arrows stay legacy —
      extended to the other four flags. Alternate keys are layout-aware:
      the primary code is the active layout's unshifted character, the
      shifted alternate is the glyph the layout actually produced (Arabic
      kasra, not `to_uppercase` of ش), and the base-layout alternate is the
      PC-101 key in that physical position (`ش` on the A key reports `97`).
      Protocol off is the old encoder, including Ctrl+C by physical key on
      an Arabic layout. Proven by the encoder tests and a headless term
      test of push/pop/set/query plus the alt-screen stack swap. Not proven
      live: `kitten show-key`, Neovim, and Claude Code need a Windows
      session this tree was not run in.
      The follow-up made the protocol **opt-in**. ConPTY (the system conhost
      behind portable-pty) has been reported to swallow the ESC of `CSI u`
      ([rio#1607](https://github.com/raphamorim/rio/issues/1607),
      [microsoft/terminal#19847](https://github.com/microsoft/terminal/issues/19847)),
      which would turn Ctrl+C into the literal text `[99;5u`. Until that is
      verified on a real Windows session, `keyboard.kitty_protocol` defaults
      to false. Off, `Term::new` is given `kitty_keyboard: false`, so the
      parser never touches its stack — including the forms a digit/semicolon
      scanner misses (`ESC [ > 1 NUL u`, a C0 before the intermediate, a
      `:` sub-parameter). `CSI ? u` is answered by us with `CSI ?0u` (the
      same probe reply Rio sends when the protocol is off), including a
      query vte still accepts because a C0 inside the CSI does not end it
      (`ESC [ ? NUL u`). The encoder
      masks the kitty bits out of `TermMode` so a hostile push cannot make
      a key emit CSI u. Set `kitty_protocol` to true to enable the encoder.
      A PTY-level characterization test
      (`kitty_csi_u_input_is_dropped_by_conpty_characterization`) shows
      ConPTY's input translation currently drops a CSI u written to the
      master (the raw-stdin child receives nothing), so the protocol stays
      default-off until a host forwards it byte-intact; the test flips if
      that ever changes and prompts re-evaluating the default.
      On, the crate is [alacritty commit `542147067dd016fc5f49120ef0ba605a98a4e3a7`](https://github.com/alacritty/alacritty/commit/542147067dd016fc5f49120ef0ba605a98a4e3a7)
      (`0.26.1-dev`, the fix for [alacritty#9071](https://github.com/alacritty/alacritty/issues/9071)).
      Published 0.26.0's `push_keyboard_mode` evicts from `title_stack` and
      panics at depth 4096, and that panic survives any scanner because vte
      completes a CSI on C0 and `:`. The pin changes the eviction to
      `keyboard_mode_stack`. Recognized pushes still stop at 16, kitty's own
      cap. The requirement is `0.26.1-dev` rather than `0.26` because Cargo
      will not select a pre-release for a plain `0.26` requirement, and the
      patch was then unused. A vendor of 0.26.0 was the fallback if this
      commit did not build against our API; `cargo check --tests` for
      `x86_64-pc-windows-gnu` did build, so the pin is what shipped.
      TODO: remove `[patch.crates-io]` and go back to the crates.io release
      once alacritty_terminal 0.26.1 is published.
      With disambiguate on but alternate keys off, a non-ASCII chord is
      reported as its PC-101 key (`keyboard.kitty_base_layout_fallback`,
      default true) — `ؤ` on the C key is `CSI 99;5u`, not `CSI 1572;5u` —
      so Claude Code can still be interrupted. That is a deliberate
      departure from the spec; turn the fallback off to send the Arabic
      codepoint.
      A crashed full-screen program leaks its flags into the shell. The
      reset pops only the **current** screen's stack, by the number of
      levels that were counted, including a level whose mode is 0. Flag
      bits alone do not make it pop, and it does not emit `1049`.
      Visiting the other screen cleared the selection, clobbered DECSC, and
      wiped the alt grid on the way back in — a prompt turned a TUI blank.
      It is a no-op when the protocol is off or that stack is empty. It runs
      on `OSC 133;A`, on shell exit through the session's own parser (not a
      fresh one), and on Ctrl+Shift+K. That chord is the rebindable action
      `reset-keyboard`: it is taken from the program in the terminal, and
      `keybinds` can move it. RIS (`ESC c`) zeroes both depth counters,
      because the parser clears both stacks and a stale cap would drop the
      next push. AltGr is text when `text` is not that key and not its
      PC-101 shift, compared case-insensitively, so Ctrl+Alt+Shift+A and
      Ctrl+Alt+Shift+1 stay chords. It types with the protocol off too:
      AltGr+E is €.
- [x] **Security (High)** — the four High findings from the audit
      (`docs/SECURITY_AUDIT.md`). OSC 52 no longer writes the OS clipboard
      unless `osc52` is `"copy"`, the window is focused, and the write comes
      from the focused pane of the active tab; the sequence must end in BEL
      or ST, a `?` query is never answered, and the decode backstop is 64 KiB.
      One scan can only see about 48 KiB (a single 64 KiB read) or about
      51 KiB (that read plus the 4 KiB carry). The paste guard treats CR
      (Enter on ConPTY), the other line breaks, other control characters,
      and strong bidi / zero-width spoofs as confirm-first (LRM, RLM, and
      ALM in a paste do not), shows the reason and a
      preview on the card, and strips ESC and the other C0/C1 bytes before
      the text is sent. `accept_local_cwd` is the shared gate for a working
      directory — drive-letter paths only, so a UNC or `\\?\` path from
      OSC 9;9 or `session.json` is dropped before `is_dir` can open SMB. A
      dropped file is quoted for the shell that pane was spawned with
      (PowerShell single quotes, including the smart quotes, cmd double
      quotes, POSIX single quotes for Git Bash and WSL, fish with `\`
      doubled before the apostrophe, a nushell raw string), and a
      drop into vim, less, a shell that is not at its prompt, or a name
      with a bidi mark or override asks first.
      Proven by the unit tests named in the audit; not exercised here as a
      live window
- [x] **M30** — mouse reporting. Clicks, drags and motion reach the program
      when it asks: xterm 1000 (press/release), 1002 (drag), 1003 (any
      motion), encoded as SGR 1006 or the legacy X10 byte form when 1006
      is off. X10 stops at coordinate 95: the wire byte is that plus 32,
      and ConPTY's UTF-8 pipe turns 0x80 and above into U+FFFD, so a click
      past column or row 95 is not reported. Mode 1005
      is not encoded (no silent X10 fallback). Buttons numbered 128 and
      up, and the horizontal wheel, are not reported. Coordinates are the
      pane's cells — padding and split gaps
      are not cells, and a click in the second pane is that pane's column
      0. On a row Bayan reorders (the whole-line BiDi path), the column is
      the glyph under the pointer, not `x / cell_w`: the left of مرحبا is
      the last logical cell, and ١٧٥ is not mirrored. Claude rows go
      through the same restoration as the painter, then the index map
      points the glyph back at the grid column Claude stored. Shift+drag
      stays a local selection, and Shift+wheel scrolls that pane's own
      history even on the alt screen. A focus loss, a tab switch, opening
      a new tab, or a pane close releases a tracked button (or drops the
      grab if tracking is already off) so Alt+Tab cannot keep dragging.
      The paste confirm card and the close card block the pointer too.
      Mode 1004 sends CSI I / CSI O when the window or the focused pane
      changes. A `Focused` event passes its own bit, because
      `Window::has_focus` can still read true for a moment after blur
      and would swallow CSI O; every other path asks `has_focus`, including
      the moment the program turns the
      mode on, and a RIS forgets the last CSI I so the next one is sent
      again. The wheel still scrolls the pane under the pointer and is
      not reported at all over the tab bar or the padding; Ctrl+wheel is
      still font zoom. Scrollback itself moves by pixels when
      `scroll.smooth` is on (the default): a touchpad keeps the fraction
      of a line, a notch eases in, and `"scroll": {"smooth": false}` is
      the old whole-line jump. The alt screen still turns the wheel into
      arrows. The suite size after this merged with main is
      under M31. Not proven here: a live htop /
      vim `mouse=a` / lazygit / Claude Code session — this tree doesn't
      run a window on the machine that built it. Windows CI is the build
      that does.
- [x] **M31** — hyperlinks. OSC 8 is already on the cell
      (`Cell::hyperlink`); a run of cells that share one id is a span, and
      the bytes are not parsed a second time. Cells an OSC link does not
      cover are scanned for `http`/`https` URLs and for `path:line[:col]` /
      `path(line,col)` (rustc, gcc, MSVC, grep). Hover underlines the span
      through the same shaped glyph boxes a click uses, and the pane's
      bottom strip shows the target — so a label that differs from its URI
      is visible. The underline is not a shaped-run style bit: baking it
      into the cache key would reshape the line on every hover change.
      Ctrl+click opens the link. Shift+click stays a local selection and
      wins over Ctrl. A plain click while mouse tracking is on still goes
      to the program, Ctrl modifier bit included; the window asks
      `link::click_owner` before `mouse::Route::press`, and an overlay
      (settings, cockpit, paste guard, close guard, the refused-link card)
      blocks the click so a link under a card does not open.       Only `http`
      and `https` are association-opened, and never through `cmd /c start`:
      `ShellExecuteW` gets the URI as the single `lpFile`. A `file` URI
      association-opens only after `accept_local_cwd` has accepted a drive
      path — UNC, `\\?\`, `\\.\`, `\??\`, a colon after the drive letter,
      a comma, a quote, and `\\` anywhere are refused before `exists`,
      because a stat of a UNC path opens SMB and can leak NTLM — and only
      when the extension is on the document/media allowlist (`.txt` `.md`
      `.log` `.json` `.csv` `.pdf` `.png` `.jpg` `.jpeg` `.gif` `.webp`
      `.bmp` `.svg`). Everything else, including no extension, is revealed.
      An existing 8.3 name is expanded with `GetLongPathNameW` and both
      the UNC gate and the allowlist run again on the long path; a `~`
      component that cannot be expanded is revealed. `javascript:`,
      `ms-*`, `search-ms:`, `data:`, and anything else are refused on a
      red card whose keys say Enter closes. A URL with userinfo, and any
      non-ASCII host, shows the real host first (punycode for IDN) and
      waits for a different card; Enter is what opens it. Control
      characters and bidi overrides are refused too, including after
      percent-decoding (a stray `%` is not one of those), and a target
      longer than 2048 bytes is refused. `path:line` never
      association-opens the file. The editor is a `Command` argument
      vector from `editor` in the config (`code -g {file}:{line}:{col}`);
      `{file}` `{line}` `{col}` are substituted in one pass after the
      template is split, so a path with spaces is one argument and a
      `{line}` inside the filename is left alone. The path is absolute, so
      a file named `-n.rs` cannot become an option. Absent that key,
      `code.exe` on PATH (or the `Code.exe` beside VS Code's `code.cmd`)
      is used; a bare `.cmd` is not spawned, and there is no association
      fallback if the editor fails to start. With no editor, the folder
      opens as `%WINDIR%\explorer.exe` with raw `/select,"<path>"`, not a
      shell. A relative path with no pane cwd is refused rather than
      resolved against Bayan's own directory. A missing file is the card,
      unless the path has a `~` component that could not be expanded, in
      which case it is revealed. Relative paths that do resolve use the
      pane cwd OSC 9;9 already stores (`link::cwd_hook`, the same
      `accept_local_cwd` gate); OSC 7 should write that same field.
      Unquoted paths that contain spaces are not detected, including a
      tail like `y\a.rs` inside `C:\x y\a.rs:12`. HIDDEN cells are not
      clickable. Spans are cached per row and dropped when the pane's PTY
      wakes, when it scrolls, and on relayout; that wakeup also clears the
      hover. `exists`, the editor lookup, and the browser, the editor, and
      explorer are spawned off the UI thread, and that thread initializes
      COM before `ShellExecuteW`. Proven: 158 `#[test]` functions (118 on
      main before these link tests), including OSC 8 open/close, URL
      punctuation and surrounding Arabic, the four file:line shapes, the
      scheme allowlist, the UNC forms, the association allowlist, every
      old blocked extension plus PATHEXT, ADS colons, injected 8.3
      expansion, explorer `/select`, a missing file, one-pass
      placeholders, the absolute path, a stray `%`, the extra invisible
      characters, a spaced path that must not match, hidden cells, the
      row cache, the script hosts, userinfo, an IDN punycode card,
      control/bidi rejection, the editor argv (no shell), an RTL hit
      through `column_for_click`, and the overlay short-circuit in front
      of `Route::press`. Not proven here: a live hover underline,
      `ShellExecuteW` actually launching a browser, or a real editor spawn
      — this tree doesn't run a window on the machine that built it.
- [x] **M32** — the agent's own signals, drawn. OSC 9;4 progress (ConEmu's,
      read by Windows Terminal, Ghostty, WezTerm, Konsole — and emitted by
      Claude Code under `terminalProgressBarEnabled`) becomes a 3px bar along
      the tab's bottom edge: green working, red failed, amber paused, dim
      full-width while indeterminate, with a "42%" lead-in on the cockpit row.
      Desktop-notification escapes in all three dialects — OSC 9;message
      (iTerm2/ConEmu), OSC 777;notify (rxvt, what Ghostty and WezTerm speak),
      OSC 99 (kitty) — raise a native toast when the window is unfocused or the
      tab is in the background; a BEL from an unfocused window does too, so
      `preferredNotifChannel: terminal_bell` in Claude Code lands somewhere you
      can see. The shell gets `TERM_PROGRAM=Bayan`, `TERM_PROGRAM_VERSION` and
      `COLORTERM=truecolor`. Verified live: a 60% report typed through the real
      ConPTY path draws the bar under the tab (PrintWindow capture,
      pixel-sampled). Learned again on the way: `cargo test` does not relink
      `target/debug/bayan.exe` — the first two captures were of a stale binary
- [x] **M33** — RETIRED, and kept here because the log is the point.
      Ctrl+click link opening was built on this branch while M31 was being
      built on main, and `links.rs` was the smaller, later, worse of the
      two: 530 lines of plain-text scanning against `link.rs`'s 4700, with
      no OSC 8, no URI or IDN handling, no editor route, and no confirm
      card. It was deleted in the merge; M31 is the link feature. Do not
      reintroduce a second scanner.

      Three things it found outlived it, because main did not have them.
      SGR underline and strikethrough were simply absent on any row holding
      Arabic — the grid path draws them from columns and the BiDi path has
      no columns — so decorations now travel as byte ranges of the shaped
      string and come back as pixels through `highlight`, correct through
      Claude restoration because `byte_cols` is. `Flags::DIM` computed
      `fg.0 * 2 / 3` on a `u8`, which overflows for every channel above
      127, i.e. most foregrounds: a debug panic on the first faint
      character. And an untouched config serialized `"keyboard"` out of
      nothing, so saving one minted settings the user never set.

      Two limits that applied to `links.rs` applied to `link.rs` too: a
      mapped network drive was still stat'd, and a junction or symlink
      aimed at a UNC share defeated any gate that reads the path as text.
      Both are closed by `localpath.rs` («Local all the way down», below).
      Gating on the canonical path, as first planned, would have been too
      late: the open that produces it has already connected to the share.
- [x] **M34** — the window comes back where you left it: session.json carries
      the last non-maximized rectangle plus the maximized flag, restored only
      if enough of the title strip lands on a monitor that is still connected
      (a window last seen on an unplugged second screen must not return
      off-screen). Verified live: moved and resized through the OS, closed
      cleanly, relaunched — same rectangle to the pixel
- [x] **M35** — Ctrl+Tab returns to the tab you were just on (browser/IDE
      stack behaviour, a top Ghostty request): holding Ctrl and pressing Tab
      again walks further down the history, Shift walks back, releasing Ctrl
      commits the stop. `tab_switch: "order"` restores the classic cycle.
      Verified live with driven input: three tabs, click the first, Ctrl+Tab —
      the third (previously used) tab activates, where a plain cycle would
      have picked the second
- [x] **M36** — right-click pastes. Before this, the right button only reached
      a program that tracks the mouse and was dropped everywhere else, so
      there was no mouse paste at all. The first attempt copied Windows
      Terminal: copy if there is a selection, else paste. It failed in real
      use, because copy-on-select leaves the highlight up after a drag, so the
      next right-click copied a second time instead of pasting. Now right-click
      pastes through the paste guard, like Ctrl+V. It copies only when
      copy-on-select is off. A tracking program still hears the click unless
      Shift is held, and an overlay blocks it (`mouse::right_click`, ordered
      like `link::click_owner`). Verified live with real mouse input: dragging
      across `COPYTEST-12345` put it on the clipboard, and a right-click pasted
      it at the prompt
- [x] **M37** — clean-code gate. First whole-tree `cargo fmt` (a mechanical
      commit, listed in `.git-blame-ignore-revs`). CI now fails on
      `cargo fmt --check`, on any clippy warning (`-D warnings`) and on a
      RustSec vulnerability (`cargo audit`, which also found and dropped a
      yanked clipboard-win 5.4.1). `// SAFETY:` comments went on the `unsafe`
      blocks outside `main.rs`. Two lessons. First, GitHub's stable clippy
      (1.99) rejected `chunks_exact(2)` in `shells.rs` the day the gate went
      on, while the local 1.97 had never heard of that lint, so `-D warnings`
      on `stable` means accepting new lints as they ship. Second, the old
      "delete config.json before cargo test" rule was folklore. No test reads
      it. What the tests really did was append their deliberate `b_broken`
      plugin failures to the user's `~/.bayan/plugins.log`. Under `cfg(test)`
      that log now goes to `%TEMP%`
- [x] **M38** — four features from a survey of what people ask terminals
      for (Ghostty's most-voted discussions, Windows Terminal's 1.18/1.19
      headliners, agent-CLI workflow write-ups). Each is a rebindable action,
      so it is in the shortcuts editor and the palette too.
      **Tab names** (Ctrl+Shift+R): the palette opens in naming mode, the
      typed text becomes the name on Enter, and its last row gives the folder
      name back. Control characters and bidi embeddings, overrides and
      isolates are stripped, so a name cannot reorder the tab bar; 40
      characters at most. The name is saved in `session.json`.
      **Broadcast input** (Ctrl+Shift+B): typed keys and pastes go to every
      pane of the tab. Each pane gets the key encoded for its own modes
      (application cursor, kitty flags) and the paste wrapped for its own
      bracketed-paste mode, not a copy of the focused pane's bytes. The tab
      label starts with `»` while it is on, and it turns off when the tab is
      down to one pane.
      **Pane zoom** (Ctrl+Shift+Z, WezTerm's chord): the focused pane fills
      the tab and the label ends in `+N` for the N hidden panes. Hidden panes
      get an empty rect, so they are not drawn, not hit by the pointer, and
      not resized, and their programs never see a resize to nothing.
      Alt+arrows move the zoom with focus; a split or a pane close ends it.
      **Copy last output** (Ctrl+Shift+L): Enter at a prompt now records the
      row below the cursor on that prompt's OSC 133 mark, so a command's
      output is the rows from there to the next prompt. The block is
      selected, which is the feedback, and copied through `copy_selection`,
      so Claude rows are restored the way a mouse copy restores them. An
      empty Enter does not hide the command before it. It needs shell
      integration, so cmd copies nothing.
      Also fixed: the palette ignored the space bar (winit names it), so no
      label or name with a space in it could be typed.
      Proven by unit tests on the pure parts (`clean_tab_name`, `tab_label`,
      `rename_rows`, `zoom_rects`, `broadcast_targets`, `output_lines`,
      `term::last_output_range`, the saved name round trip), and by a
      Windows-target `cargo check`/`cargo clippy -D warnings`/`cargo fmt
      --check` from a Linux container. Not proven here: a live window. These
      were written where Bayan cannot run, so `cargo test` and a
      launch-and-screenshot round on Windows are still owed
- [x] **M39** — a right-click menu. M36 made right-click paste, and that was
      all it did: there was no menu, so nothing in Bayan could be found by
      right-clicking. Now a right-click on a pane opens a popup at the
      pointer: نسخ التحديد (only with a selection), لصق, copy last output, search,
      both splits, zoom and broadcast (only with a split, each labelled with
      the way it will flip), new tab, rename tab, close pane and settings.
      Every row is a keymap action, so a row does exactly what its shortcut
      does. It is the palette in a menu mode, not a second overlay: arrows,
      Enter, Esc, the wheel and type-to-filter already worked, the hovered
      row is the selected one, a click outside closes it, and a second
      right-click moves it. It opens to the left of the pointer, because the
      UI reads right to left, and flips right or up at the window edges
      (`render::menu_origin`). Who owns the click did not change
      (`mouse::with_menu`): a program that tracks the mouse still hears it,
      Shift still keeps it local, and an overlay still blocks it.
      `"right_click": "paste"` in config.json brings back M36's paste on
      right-click; anything else, or nothing, is the menu. `BAYAN_PASTE`
      still pastes: with the menu on it takes the menu's لصق row
- [x] **Security pass, 2026-10-31** — every open item of that day's
      defensive review (NEW-01…07, BAYAN-005…017) addressed in one change.
      Program toasts (OSC 9 / 777 / 99) are opt-in (`"osc_notify": true`),
      need a BEL/ST terminator, have control/bidi/zero-width characters
      stripped and length caps, and always carry Bayan's own title
      («بيان · tab»); the program's title goes in the body. OSC 133 `B`
      carries the session nonce like `A` and `D`, and a bare `B` clears
      "at prompt" instead of setting it. oh-my-posh theme names outside
      `[A-Za-z0-9._-]` are never listed, previewed or written to `$PROFILE`.
      Plugin palette actions are badged «إضافة», may not reuse a built-in
      label, are capped, and wait on the paste-guard card instead of being
      written raw; Enter then types them into the focused pane only,
      unbracketed (so a trailing CR still runs the command), with every
      control but CR and Tab removed. WSL distro names that would split into extra `wsl.exe`
      arguments are skipped; `split_command` only ends the program at a
      `.exe` that ends a word, preferring one that exists. CI has
      `permissions: contents: read` and every action pinned to a commit
      SHA. `BAYAN_*` hooks compile only into debug builds or
      `--features dev-hooks`, and the profile log no longer records which
      key was pressed. Prompt-picker previews render on a `bayan-posh`
      worker, selected theme first. The cockpit and close guard show
      PTY-shaped text through `link::preview`. Config keybinds must pass
      `is_bindable`. A `D` without an exit code says «انتهى الأمر», not
      success. Restore is capped at 16 tabs, quit kills every shell, and
      `Session` kills its child on drop. `meta`/`parser` locks recover from
      poisoning. The launcher directory goes through `accept_local_cwd` +
      `usable_spawn_dir`, Bayan's own folder is skipped, `is_under`
      understands `\\?\`. A failed `RtlGenRandom` turns
      shell integration off instead of using time+PID. cwd and links share
      `link::is_forbidden` (the cwd form keeps ZWNJ/ZWJ, which Persian folder
      names need). `d3d12`, `dcomp` and `d3dcompiler_47`, which wgpu loads
      dynamically by bare name, are pre-mapped from System32. NEW-04 is only
      partly closed: `dxgi.dll` and `opengl32.dll` are static imports,
      resolved before `main`; closing that needs `/DEPENDENTLOADFLAG:0x800`
      at link time, untested, so install Bayan somewhere only you can
      write. An OSC 8 span whose visible text names a web address for a
      different host (any word of it, punctuation stripped, bare
      `paypal.com` included) waits for the host card — a heuristic: text
      drawn outside the span is not seen.
      An independent review of the patch found the plugin-send semantics,
      the static-import gap and the NEW-07 bypasses above; all three were
      fixed or recorded before this landed. Proven: `cargo test` on
      Windows, 363 passed; a release build launched with the tab × showing;
      CI on PR #24 green (build + test, MSRV, fmt + clippy, audit) with the
      SHA-pinned actions and `permissions: contents: read`.
      **Re-verification, same evening (R-01…R-08).** A second static review
      of the fixed tree found 4 Low and 4 Info items, mostly where M38/M39
      (broadcast, tab ×, middle-click close) meet the confirm cards. A
      confirm card now remembers its pane and sends nothing if that pane
      is no longer focused, and tab-bar clicks and middle-click close are
      swallowed while one is up. A dropped path goes to the focused pane
      only, never to broadcast panes, and a paste card says how many panes
      Enter reaches. The plugin card shows the whole payload, wrapped, with
      every CR visible, and plugin sends cap at 512 chars. The prompt picker
      renders only the featured themes and the selected one on open, the
      rest on highlight, never a theme with a `command` segment, never from
      a non-local `POSH_THEMES_PATH`, and runs oh-my-posh by absolute path,
      skipping Bayan's own folder. The forbidden set covers the invisible
      Hangul fillers and variation selectors, and toasts use the full set.
      The prompt nonce travels in `BAYAN_PROMPT_NONCE`, is copied into
      `$global:__BY_N` and removed before anything else runs, so it is not
      on the PowerShell command line or in any child's environment. Tab
      titles are fitted by measured width: the cell-count version still cut
      "Desktop" to "Deskto" on a real Windows font after the first fix.
      Behaviour changes to know about: program toasts are off until
      `osc_notify` is set; plugin actions ask before typing and can no
      longer send ESC sequences or Ctrl keys; only PowerShell's nonce'd
      `133;B` marks the prompt, so drops into cmd, bash and WSL panes
      always show the confirm card; picker previews of non-featured themes
      appear when highlighted
- [x] **QA follow-up, spawn and restore** — the context menu's copy row is
      «نسخ التحديد», the same string `Action::Copy` carries, so the menu
      stays on the keymap. `wsl.exe` is the `GetSystemDirectoryW` copy.
      Discovery skips WSL when that file is absent, and a saved shell line
      that still says `wsl.exe` is rewritten to that path. Save and a
      relative link take `meta` with `lock_or_recover`, and a scan rejects
      `.lock()` followed by `.unwrap()` even across lines. A restored tab
      is updated only when its first shell started, so its extra panes,
      layout, focus and name stay with that tab. Restore stops at four
      panes, the same cap as a live split. If every saved tab fails to
      start, one new shell still opens. `config.json`, `session.json` and
      `$PROFILE` are flushed to a temp file in the same directory and then
      replaced. The profile also keeps a one-time `.bayan.bak` from before
      the first rewrite. The orphaned "weighted split" doc line above
      `saved_split` is gone. Proven here: `cargo fmt`, `cargo clippy
      --all-targets --target x86_64-pc-windows-gnu -- -D warnings`, and the
      unit tests under wine. Four render tests that measure Windows font
      metrics failed in that environment
      (`cosmic_ligates_batched_ascii_runs`,
      `arabic_tui_text_does_not_move_an_anchored_status`,
      `tab_close_hits_the_drawn_control_and_misses_the_title`,
      `tui_fields_respect_pane_edges_and_leave_vertical_room_for_marks`);
      `render.rs` was not changed. The ConPTY loader tests and the
      PowerShell preview timeouts were not run here. The Windows CI suite
      covers them.
- [x] **Nested splits** — a tab's panes are a tree of splits (`layout.rs`),
      so «تقسيم: جنبًا إلى جنب» and «تقسيم: فوق بعضها» split the FOCUSED pane
      the way they say and mix freely: two side by side, then the right one
      stacked. Before, a tab had one axis taken from its first split, so
      after that both actions did the same thing. Splitting along the axis
      a pane already sits in adds a sibling that shares its size. Closing a
      pane collapses its split; dividers drag at every level and the cursor
      follows the divider under it. Panes stay one flat list, so focus,
      broadcast, zoom and the close guard are unchanged. The session file
      saves the tree; a file from before restores as one row or column.
      Proven by six unit tests on the pure tree (rects, split, remove,
      dividers and drags, session round trip). Chrome Arabic (menus,
      settings, cards) now shapes in Segoe UI: Cascadia Code's monospaced
      Arabic stretched every letter to a full cell
- [x] **Tab groups** — each group holds its own set of tabs, so related
      sessions stay together and switching groups never mixes unrelated
      tabs into the bar. Ctrl+Shift+G opens a new group on one fresh tab;
      Ctrl+Shift+PageDown / PageUp, or a click on the blue chip at the
      bar's leading edge (`⇄ مجموعة 2`), steps between groups and lands on
      the tab each group was last on. The bar, its arrows, the tab × and
      Ctrl+Tab (in both orders) see only the group on screen. The palette
      lists «المجموعة: …» to jump, «نقل التبويب إلى …» and «نقل التبويب إلى
      مجموعة جديدة» to regroup the active tab, and «تسمية المجموعة»; the
      right-click menu offers مجموعة جديدة. With one group nothing changes:
      no chip, the bar is the old bar. A group is a TAG on each tab, not a
      container (`groups.rs`): tabs never move in the one flat list, so a
      background group's panes still get their DSR replies, bells, exits
      and toasts by pane id, and the MRU and close-card indices stay
      valid. Closing the visible tab stays in its group; closing a group's
      last tab drops the group and goes to the most recent tab elsewhere.
      The chip shows an amber dot when a tab in ANOTHER group is waiting
      on you, and the cockpit, which spans every group, prefixes each row
      with its group. Group numbers stay with the group while it lives.
      The session file saves group names and each tab's group; a file from
      before restores as one group, and a one-group session writes no
      group keys. The shortcuts editor's rows now tighten to fit the
      window: at 20 actions its card ran past a 900px window's bottom
      edge (caught by the existing layout tests). Proven: `cargo test`,
      388 passed (11 new: the group model, MRU walks confined to a group,
      the close rule, palette rows, session round trip, chip geometry; the
      chip also joins the press-order and chord round-trip tests); clippy
      and fmt clean; a debug build
      launched with `BAYAN_GROUPS=1`, captured with `PrintWindow` on
      Bayan's own HWND (PID-checked, alive before and after), shows the
      chip and only the second group's one tab, and the same build without
      the hook shows the unchanged bar. Not verified on screen: clicking
      the chip, the PageUp/PageDown chords, restore of a saved multi-group
      session, the attention dot
- [x] **Shell menu** — a right-click anywhere on the tab bar (a tab, its
      ×, the group chip, the arrows and plus, the empty strip) opens a
      menu of the installed shells: PowerShell, PowerShell without its
      profile, PowerShell 7, Command Prompt, Git Bash and each WSL distro,
      as `shells::detect` finds them, the default for new tabs marked
      «الافتراضية». A row opens a new tab with that shell in the group on
      screen, through the palette's existing `PaletteRow::Shell` path (a
      failed spawn shows the same card). The pane's right-click menu gains
      «تبويب جديد بطرفية…», which opens the same list, so it is reachable
      with the bar hidden; it is the one pane-menu row that is not a keymap
      action. The caption buttons, the gear and the resize edges keep no
      right-click meaning, and a card, panel or the cockpit swallows the
      press (`chrome::right_press`). Until background detection reports,
      PowerShell and cmd stand in. Proven: `cargo test`, 390 passed (the
      press decision for every bar spot, the rows and default mark);
      clippy and fmt clean; a debug build with `BAYAN_SHELLS=1`, captured
      with `PrintWindow` on Bayan's own HWND (PID-checked, alive before and
      after), shows the menu listing this machine's five detected shells
      with Git Bash marked default. Not verified on screen: a real mouse
      right-click, picking a row
- [x] **English interface** — Bayan's own chrome can be English. The
      settings header has a language button written in the language it
      switches TO («English» in Arabic, «العربية» in English), so a reader
      of either can always find the way back; the switch is immediate and
      saved as `"language": "en"` in config.json (anything else, or
      nothing, was Arabic until M48, which follows Windows). English is left to right: the settings ledger
      and the shortcuts editor are mirrored (labels left, controls right,
      each control group keeping its order, so «‹ name ›» and «− 16 +»
      still read left to right), menus open to the right of the pointer
      with labels left and shortcuts right, and the close card's text
      starts at the left. Every interface string (149) is a
      `tr("عربي", "English")` pair at its point of use (`lang.rs`), so a
      label cannot drift from its translation in a separate table. What
      programs print in a pane is untouched. Shell names are translated
      when drawn, not when detected, because detection runs once on a
      background thread. BAYAN-007's built-in-label check now refuses a
      plugin label that matches a built-in in EITHER language, since
      plugins load once and the language can change afterwards. Under
      `cfg(test)` the language is per thread, so English tests cannot flip
      Arabic ones running in parallel. Proven: `cargo test`, 395 passed
      (mirrored settings geometry, menu direction, English rows, the
      plugin check in both languages); captures of a debug build with
      `BAYAN_LANG=en` through `PrintWindow` on Bayan's own HWND show the
      settings panel, the palette and the shell menu in English and
      mirrored, and the Arabic panel unchanged apart from the new button.
      The first English capture showed «Silent / Sound / Alert» running
      into each other; English bell segments are wider now. Not verified
      on screen: clicking the language button in a live window, the
      shortcuts editor, the cards and the cockpit in English
- [x] **Arabic font, and every installed monospace** — a new settings row,
      «خط العربية» / "Arabic font", picks the font Arabic text in the
      terminal is drawn with: Auto (the terminal font's own Arabic, as
      before) or any installed font that maps the probe letters ب ع ه ي ل —
      on the development machine that is Kawkab Mono, Simplified Arabic
      Fixed, Cairo, Tajawal, Dubai, Sakkal Majalla, Traditional Arabic,
      the DecoType families and the bundled Amiri among them. Only Arabic
      runs change font (`ui_font_runs`, the chrome's splitter); Latin text
      on the same row stays in the terminal font. Rows with Arabic were
      already shaped as whole lines and hit-tested through the shaped
      layout, so a proportional Arabic font (Cairo) needs nothing new from
      the grid. The coverage scan reads each face's cmap once per process
      (`skrifa`, re-exported by cosmic-text, no new crate). A name in
      config.json (`"arabic_font"`) that is not installed or cannot draw
      Arabic counts as Auto. The font cycler now also lists every installed
      MONOSPACED family after the known programming fonts, so Ubuntu Mono,
      Noto Sans Mono, DejaVu Sans Mono, Kawkab Mono and anything installed
      later appear without a code change. Fifteen settings rows no longer
      fitted a 700px window (caught by an existing test): rows tighten to
      fit, down to a floor. Proven: `cargo test`, 398 passed, including a
      shaping test that inspects each glyph's font: with Amiri chosen,
      every Arabic glyph of `echo مرحبا` is Amiri and no Latin glyph is;
      captures of the same typed line with Auto, Kawkab Mono and Cairo
      (`BAYAN_ARABIC_FONT`, `BAYAN_TYPE`) show three different Arabic
      letterforms beside unchanged Latin, and the settings row reading
      Kawkab Mono. Not verified on screen: clicking the cycler arrows
- [x] **Kawkab Mono bundled** — `fonts/KawkabMono-Regular.ttf` (SIL OFL
      1.1, unmodified; notice and licence in `fonts/OFL-KawkabMono.txt`)
      loads beside Amiri, so the Arabic-font row offers a monospaced
      Arabic font on every PC, not only on one that has it installed. It
      is a choice, not a new default: Auto is unchanged. Regular weight
      only (~260 KB); upstream publishes no compiled fonts in its git
      tree, and this file is the one Ghostty redistributes. `fonts/OFL.txt`
      had a header copied from EasyTer that named Vazirmatn and Noto Naskh,
      which Bayan never shipped; it now lists what is in the folder.
      Proven: `font_lists_find_arabic_fonts_and_every_installed_monospace`
      requires Kawkab Mono in the Arabic list from a bare renderer
- [x] **Two defects from the first hands-on pass** (real clicks and keys
      through `SendInput` on a sandboxed profile). (1) In the Arabic
      interface the Arabic-font row read blank on Auto: `draw_val` shaped
      the value with `align_left = false`, so «تلقائي», an RTL paragraph,
      was right-aligned inside the run's 1,000,000 px buffer and drawn far
      off-screen while `measure` gave the right width. «PowerShell سريع» and
      English «Auto» start with a Latin letter, so they never showed it.
      Values now shape left-aligned. (2) A restored session brought every
      tab back on the default shell: `SavedTab` kept no shell. Each pane's
      command is saved beside its cwd (`None` for the default, and no field
      at all when every pane is), and restored only if
      `shells::is_restorable` accepts it — the fixed PowerShell/cmd forms,
      the installed Git Bash, `wsl.exe -d` with a safe distro name — so
      session.json cannot name a program to run; anything else, or a shell
      that no longer starts, comes back as the default. Restore itself
      stays opt-in (`"restore_tabs": true`). Proven: tests for the value's
      glyph positions (and the off-screen cause), the restorable set, and
      the shell round trip including a planted `calc.exe`. Seen in that
      pass and left as is: in Cairo the end-of-line block cursor overlaps
      the next Arabic letter's edge, and the shell menu opened from + covers
      the bottom 10 px of the ‹ › + buttons
- [x] **Local all the way down** — closes the two M33 limits. A Ctrl+clicked
      file and a new tab's directory both pass `localpath::walk_live` before
      anything stats them: the drive must not be `DRIVE_REMOTE`, and each
      component's attributes are read without following it, root first, so
      every read sits under directories already known to be local. A
      symlink or junction is not refused outright (pnpm's `node_modules` is
      made of them): its target is read from the reparse data
      (`FSCTL_GET_REPARSE_POINT` on a handle opened with
      `FILE_FLAG_OPEN_REPARSE_POINT`), and the walk restarts on that target
      when it is a local drive path, through the same `accept_local_cwd`
      gate. A UNC or volume target, a link type it does not decode, a loop
      past 32 hops, or a read that fails for any reason but "not found" is
      refused with «الملف ليس على قرص محلي», never revealed, since Explorer
      would follow the link too. Cloud placeholders (OneDrive) are reparse
      points that are not name redirects, so they pass. The old new-tab
      check read only the LAST component, so a junction in a parent
      (`C:\proj` → `\\server\share`) still reached the share; that is
      closed too. Ghostty's kitty-graphics path check
      (`GetFinalPathNameByHandleW` after the open) was the prior art and
      the reason not to copy it: it checks after the open has already
      connected. Proven by 19 tests on the pure walk and reparse-buffer
      decoder (a fake volume with junctions, relative and rooted symlinks,
      loops, a mapped drive, cloud and WSL tags, truncated buffers), and
      a `link.rs` test that every action refuses rather than reveals. Proven
      live on Windows at review (Nov 2026): a local junction and a relative
      symlink open, a junction to a missing file is Missing, and a symlink
      to `\\127.0.0.1\…`, a local junction chained into it, and a junction
      to a `\\?\Volume{…}\` path are refused as not local. Not run
      against a real SMB share. A volume mount point (a link to
      `\??\Volume{GUID}\`, a volume's root) was refused too; since #36 the
      walk goes through it in place and checks every component below it,
      while a link to a folder inside a volume is still refused. A
      link swapped between the walk and the open (TOCTOU) is not covered.
- [x] **Copy mode** (Ctrl+Shift+X, WezTerm's chord) — select and copy
      scrollback without the mouse. It runs on alacritty_terminal's vi
      mode, which already moves the cursor, scrolls the view after it and
      stretches the selection; `copymode.rs` only maps keys to it. Arrows
      or h j k l move, w b e by word (Shift for whitespace words), 0 and $
      (or Home and End) to the line's ends, g and Shift+G to the top and
      bottom of the scrollback, PageUp/PageDown by a screen. v starts a
      selection, Shift+V a line selection, Ctrl+V a block; pressing the
      same one again drops it. y, Enter or Ctrl+C copies and leaves; Esc or
      q leaves without copying, and leaving returns the view to the prompt.
      Keys resolve by physical key, so the Arabic layout keeps every one,
      and no key reaches the shell while the mode is on. The cursor is a
      solid block that does not blink, and the top-right bar (the search
      bar's slot) reads «وضع النسخ: v تحديد · y نسخ · Esc خروج». On a cell
      laid right to left the horizontal keys swap, so Left still moves
      left; the renderer's shaped layout answers which way a cell runs
      (`Renderer::cell_rtl`), never the column index. A cursor that would
      sit past the end of an Arabic row snaps back onto its last character:
      the shaped path lays the row out to the cursor's column, and in a
      right-to-left line those blanks go visually left, so the word jumped
      toward the cursor (seen live before the fix). The action is in the
      shortcuts editor and the palette. Proven by 10 tests (the key map on
      an Arabic layout, motions and selections on a real `Term`, the snap,
      the bar) and live: real scan-code keys in a debug build copied a
      line to the clipboard, and PrintWindow captures showed the hint, the
      selection, the RTL arrow and a clean prompt after Esc. A vim count
      prefix repeats a motion (`3w`), `gg` is a single g, and the column is
      not remembered across short lines.
- [x] **Follow the Windows app theme** — `"theme": "system"` (the absent
      key means the same) tracks light and dark. `"dark"` and `"light"`
      lock the pair in `theme.rs`; a named scheme, or any hand-set
      `bg`/`fg`/`palette`, is not replaced when Windows changes. The
      signal is winit's `ThemeChanged` (emitted while the window's
      preferred theme is unset). It reads
      `HKCU\...\Personalize\AppsUseLightTheme` (DWORD 1 is light, anything
      else including a missing value is dark). The terminal palette, the
      tab bar (it already derives from the page colour), and
      `DWMWA_USE_IMMERSIVE_DARK_MODE` update together. The settings row
      «سمة النظام» offers النظام / داكن / فاتح. OSC 11 is not answered
      here. Proven by the resolution tests (system/dark/light against the
      registry DWORD, a named scheme and a hand-set background stay put)
      and the event-path test (a theme-changed signal replaces the
      palette and the caption flag, and does not touch a locked scheme).
- [x] **Screen readers** — NVDA, JAWS and Narrator reach Bayan through
      AccessKit (`accesskit` + `accesskit_winit`), whose Windows backend is
      UI Automation. A raw `IRawElementProvider` / `ITextProvider`
      implementation was the alternative: no extra crates, and the text
      events would be exactly Windows Terminal's. It would also be a large
      unsafe COM surface that three readers each interpret slightly
      differently. AccessKit already maps a document of text runs, a caret
      and a live region onto those UIA events, and it builds nothing until
      a client connects. On Windows that first client leaves the adapter
      active for the session, so afterwards the tree is rebuilt only when
      the stamp changes, at about 10 Hz, and the last state of a burst is
      always sent. That laziness is the reason to take the dependency
      instead of calling UIA directly. Each visible pane is a document whose
      lines are the grid's logical order (Arabic is not read in the shaped
      visual order; Claude rows go through the same restoration as copy).
      The cursor is the caret and the selection is a range on those runs.
      New output is a polite live region, held for 500ms and then spoken as
      one tail, so `cargo build` is not a line-by-line flood. An OSC 133
      finish replaces that tail with one sentence that includes the exit
      code. AccessKit raises LiveRegionChanged only when the name string
      changes, so the same sentence twice in a row (two commands finishing
      alike) toggles a trailing space to be spoken again. Tabs, panes, the
      command palette, the right-click menu and the
      confirm cards have names and roles in the UI language (Arabic by
      default). Focus follows the active pane, and a card or the palette
      takes it while it is open. The shaping path is unchanged. Proven by
      11 tests (a mixed Arabic+Latin line stays in storage order, including
      off a real `Term`; the caret column, including a wide glyph; the
      selection range; flood coalescing; the exit-code sentence; a repeated
      sentence re-firing; Arabic
      names and roles for tabs, panes, the palette and a confirm card;
      focus following the active pane; an unchanged stamp does not rebuild;
      a 60 Hz burst stays near 10 builds a second and still publishes the
      last stamp). Not verified on a machine: NVDA,
      JAWS or Narrator actually speaking a running Bayan. Character boxes
      for a magnifier's caret highlight are not provided, and a reader
      cannot move the selection: the document does not advertise
      SetTextSelection because nothing handles it.
- [x] **Shell integration for bash, WSL and cmd** — the PowerShell OSC 133
      wrapper is no longer the only one. Git Bash and MSYS bash get a temp
      `--rcfile`, WSL bash the same file after the distro's login shell is
      read from passwd, WSL zsh a `ZDOTDIR`, and cmd its own `PROMPT`
      wrapped in `$E` marks. The bash and zsh sequences are the ones
      PowerShell already emits (`D` with the exit code, `A`, `B`, all
      carrying the session nonce), so prompt jump, command blocks, "at
      prompt" drops and the exit-code gutter see the same marks. Bash and
      zsh also emit `C` at command start; the parser ignores it as a
      boundary. cmd cannot: `A` and `B` only, and no nonce, because every
      program cmd starts inherits `PROMPT` and could read it back. Its marks
      are untrusted: they reset a leftover BiDi mode and do nothing else, so
      cmd keeps the features it had without them. Unknown shells are not
      injected. `"shell_integration": false` turns it off, including for
      PowerShell. User rc files are never rewritten. An elevated token does
      not source them (and does not init oh-my-posh from the profile); the
      scripts sit in `%ProgramData%` with a random name, a protected
      administrator DACL and a high integrity label, and are deleted with
      the pane. A normal pane's files are in the user temp directory, current
      user only, not world-writable. Proven by the `shellint` plan tests
      (bash rcfile, login vs not, elevated, WSL bash/zsh/other, cmd, opt-out,
      unknown shell, WSLENV, the SDDL, the delete guard) and by feeding the
      emitted bytes through the same OSC 133 parser as PowerShell, including
      an Arabic prompt that must not show the sequence. Not run here: a live
      Git Bash, a WSL distro, or an elevated token — this tree was checked
      with `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings`
      and `cargo fmt --check`.
- [x] **Inline TUI borders next to Arabic** — measured 2026-11-19: Gemini
      CLI 0.68 draws its trust dialog on the primary screen, and on the row
      holding an Arabic folder name the closing `│` sat at x=1597 against
      1611 on the rows around it (one cell, 1650 px window). The narrow
      Arabic pulled the rest of the whole-line shape left. The field path
      that keeps borders on the grid already existed but ran only on the
      alternate screen and in Claude mode. `render::tui_path` now also sends
      a primary-screen row with Box Drawing (`U+2500..=U+257F`) there, and
      the click snapshot uses the same function. Powerline glyphs (private
      use) and Block Elements are left out, because shell prompts and
      progress bars are built from them and must stay one line. The
      lam-alef shift inside a field is unchanged; that is the dual engine's
      trade-off. Gemini CLI and Codex CLI 0.170 were also checked: both
      emit logical Arabic, so neither belongs in Claude mode. Proven by
      `primary_screen_box_rows_take_the_field_path`,
      `primary_screen_box_border_stays_on_its_column` (the border at 415
      instead of 425.9 before the change, equal after),
      `snapshot_and_paint_agree_on_the_tui_path`, and a live capture of the
      same Gemini dialog. The review of that change found two more, now
      fixed: a field row's grid cells (borders, spaces, Latin fields)
      recorded no click geometry, so a click on `tree`'s `├` or a box's
      closing `│` fell back to whole-line shaping and landed up to 8 columns
      off (`primary_screen_field_rows_click_on_their_grid_cells`); and a
      prompt glyph after a box's left border (`│ > …`) joined the Arabic
      field and moved past the text in an RTL row
      (`boxed_prompt_glyph_stays_on_its_column`). Claude mode's own prompt
      row is unchanged.
- [x] **M40** — SSH identity picker. «هوية SSH» in the palette, the SSH host
      menu and the right-click menu lists the key pairs in `~/.ssh`: a
      private key whose `.pub` sibling exists, sorted by name, plus a
      «الهوية الافتراضية» row that clears the choice; the active one is
      marked «الحالية». The chosen path is passed as `ssh -i <path>` before
      `-p` and `--`, stays in effect for the session until changed, and is
      not written to `config.json` or `session.json`. The path is validated
      (non-empty, no control characters or quote) and is the value of `-i`,
      so it cannot become an ssh option. The displayed command line quotes a
      spaced path, and `split_command` gained quote-aware argument splitting
      so the line round-trips. The picker marks the active key and, with no
      key pairs in `~/.ssh`, keeps the Default row with a hint instead of
      opening an empty menu; a selected key that later disappears is refused
      with a card before ssh starts. Proven by `ssh.rs` tests (discovery,
      directory join, argv ordering, injection, spaced round trip,
      `prepare_launch`, missing-file check) and `main.rs`'s identity-menu,
      empty-list, label, and missing-key card tests; the 1001-test suite,
      clippy and fmt are green. Not verified here: a live connection with a
      selected key.
- [x] **M41** — Phase 3 SSH follow-ups and the power-feature batch: ten new
      modules, no new crates, everything opt-in or bounded.
      **SSH/remote.** An SFTP browser (`sftp.rs`) runs System32's `sftp.exe`
      in batch mode (`-b -`, `BatchMode=yes` — keys and agent only), one
      bounded background run per operation (list/get/put). Remote names are
      server-controlled: quoted for the batch parser, and only a plain
      basename may become a local file name — separators, traversal, drive
      colons and control characters refuse the download. Persistent port
      forwards (`forwards.rs`, `ssh_forwards` in config.json) run as
      contained `ssh -N` children in a kill-on-close job with
      `ExitOnForwardFailure`, started/stopped from the palette; `auto_start`
      never runs elevated. A dropped SSH session is told from a clean
      logout by its farewell text (`ssh::drop_message`, lines joined so a
      narrow pane's mid-word wrap still matches): `ssh_auto_reconnect`
      retries up to three times, the budget reset by a minute of stability;
      without it a card asks — Enter reconnects, Esc closes. The documented
      cost is a rare echoed phrase ("broken pipe") reading as a drop.
      Telnet (`bayan --telnet <host> [port]`) was a stdio↔TCP bridge started
      in a ConPTY, which a released build could not show (see "The remote
      features, used for real").
      **Control API.** `control_api` (opt-in, never elevated) serves one
      JSON request/response line over a per-user named pipe carrying the
      mux's SID-only security descriptor; `bayan --ctl <json>` is the
      client. Ops: list, focus, new-tab, close-pane, split, send, batch —
      one remote command on at most 16 hosts, a tab per host, the command
      an argv element, never typed into a local shell. `send` goes through
      the ordinary paste guard: risky text raises the confirm card and the
      response says `pending`. Request lines and send text cap at 64 KiB.
      **Profiles and commands.** Custom `profiles` in config.json merge
      after the detected shells: command/args, cwd, env, colour/badge/icon,
      `pinned` one-click palette tabs, and `match` auto-selection rules
      (every present list must match; folder prefixes on component
      boundaries; host/user case-insensitive exact). `favorite_commands`
      pins commands first in the palette, inserted through the paste guard.
      `elevated_profile` relaunches a plain launch through UAC with a
      detected profile only — custom profile commands are deliberately not
      elevated by it.
      **Pane memory.** Paste history (`paste.rs`) is memory-only unless
      `paste_history_persist` is explicitly true, and an elevated window
      never loads or saves it; bounded at 32 entries of 64 KiB — an
      oversized paste bypasses history instead of truncating into it.
      Transformations (Base64, quoting) return text to the ordinary confirm
      card; they never write to a pane. Directory frecency (`frecency.rs`,
      `~/.bayan/frecency.json`) scores accepted OSC 7 / OSC 9;9 visits with
      a 7-day half-life, caps at 64, prunes deleted directories on load,
      and offers the top directories in the palette. Shell intel
      (`shellintel.rs`) keeps a bounded command log (256 per pane, 4096
      chars) from nonce-trusted OSC 133 D marks only, plus the pane's
      user/host, and offers the newest unique commands in the palette.
      Build issues (`issues.rs`) recognise the Rust, GCC/Clang and
      TypeScript diagnostic shapes, bounded at 64 per pane and 512 chars;
      a captured issue is a label the palette can copy, never a command.
      **Input and chrome.** A password-prompt lock (`passlock.rs`) arms
      from output only — the cursor's own line ending in a colon that names
      password/passphrase, Arabic included — showing a badge and suspending
      broadcast while the pane answers; nothing typed is stored, and
      command history stays safe because ssh/sudo prompts never carry
      trusted marks. `click_to_cursor` (off) moves the prompt cursor with a
      left click on its own row, sending only arrow keys; `cursor_trail`
      (off) fades a rectangle at the cursor's previous cell;
      `command_timeout` shows a countdown then `timeout` on a running
      command's tab — a visual deadline only, Bayan never kills the
      command. New chords: Quick Open (Ctrl+Shift+I, a cross-session
      title/command/cwd picker), Global Search (Ctrl+Shift+M, scrollback
      search across the session), Pause Output (Ctrl+Shift+U, a local
      display/reader pause — not the shell's Ctrl+S XOFF), Arrange Panes
      (Ctrl+F9, equalize splits), Export history with timestamps (Ctrl+F6).
      Proven by the new modules' unit tests — quoting and traversal
      refusal, batch validation, reconnect budgeting, profile merge/match,
      frecency scoring, issue shapes, prompt detection, history bounds,
      config round-trips, CLI parsing — inside the 1134-test suite: 1123
      passed, 10 ignored; the single failure is the documented local
      bash-PATH environment case, green in CI. `cargo fmt --check` and
      `cargo clippy --all-targets -- -D warnings` are clean. Not verified
      here: live SSH/SFTP/telnet connections, a live control-API session,
      or GUI captures of the new overlays; the release binary was not
      rebuilt (a running instance holds it).
- [x] **Startup: the cursor at 0.47 s instead of 1.1 s** — reported as "only a
      green screen, then the cursor a second or two later". Measured
      2026-12-24 on the reporting PC (i9-12900KS, RTX 3080 Ti, cmd, 609 font
      faces), sampling the screen from process launch. The largest part was
      the blink clock: it ran from `App::new`, so the "off" half fell just as
      the window finished fading in. It now restarts when the first renderer
      arrives and at the first shell output. Next, one wgpu instance held
      DX12 and GL and enumerated both on every start; GL is now opened only
      when DX12 has no adapter or only WARP. Last, `fonts.rs` starts the font
      scan before the event loop and keeps an index in
      `%LOCALAPPDATA%\Bayan\fonts.cache` (never for an elevated process).
      Old and fixed builds alternated, 3 and 5 runs, focus kept: window
      visible 336-354 ms to 280-297 ms; cursor there to stay 1086-1143 ms to
      460-477 ms (the old build also flashed it for 20-35 ms mid-fade).
      `renderer ready` went from about 381 to about 345 ms. Screenshots of
      the two builds were byte-identical, Arabic at the prompt included.
      What did not pay: the index saves about 40 ms of font loading but
      nothing visible on that PC, because the GPU is ready later anyway.
      Still open: DX12 adapter discovery is about 190 ms of the 345, and the
      first launch after a reboot was not measured.
- [x] **M42** — Workspace project search, pure Rust (`project_search.rs`):
      the palette row «بحث في ملفات المشروع» / "Search project files" opens
      a search rooted at the focused pane's folder. The walk uses the
      `ignore` crate (the walker ripgrep uses) plus the `regex` crate already
      in the tree — **no external `rg` binary**. Ignore files (`.gitignore`,
      `.ignore`, the global gitignore and parent ignore files) are honored
      **even outside a git repository** (`require_git(false)`); hidden files
      are skipped, symlinks are not followed, and the walk is bounded
      (2 MiB files, depth 64, 20 matches per file, 200 hits). It runs on a
      background thread delivering bounded batches through the event proxy;
      a cancel flag stops it promptly and the UI thread never blocks on it,
      so M9 (shaped-run cache) and M14 (idle redraw skip) are intact. Query
      modes: literal substring by default, an `re:` prefix for an explicit
      regex, and automatic Arabic loose matching for Arabic queries
      (`arabic_loose_pattern`: tashkeel/tatweel-insensitive, alef/ya/ha
      equivalence, ASCII/Arabic-Indic/Persian digits alike). The root passes
      `accept_local_cwd` (no UNC/SMB NTLM leak), re-checked on the worker;
      hit text is sanitized with `issues::clean` and drawn through
      `chrome_text`; selecting a hit opens `path:line:col` through the
      existing `link.rs` editor route (`walk_live` re-check, elevated
      restrictions) — no second opener. New crate: `ignore` 0.4.35
      (Unlicense OR MIT, MSRV 1.88 under the 1.89 floor; the CI msrv job
      arbitrates the transitive set). Proven by 10 unit tests
      (gitignore-outside-git, hidden skip, cap/truncation, Arabic char
      columns, loose variants, cancel, UNC refusal, empty query) inside the
      1152-test suite: 1142 passed, 10 ignored (serial, quiet timing; the
      bash-PATH case is green with Git's utilities on PATH and in CI).
      `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`
      clean. The dependency graph was compile-checked on Rust 1.89 locally
      (`cargo +1.89 check --all-targets`, clean), so the new crates fit the
      MSRV floor. Proven live: the `project-search` gui-smoke scenario
      (dev-hooks release, new `BAYAN_PROJECT_SEARCH=<query>` hook) plants a
      tree holding a plain Arabic line, a fully diacritized one, an alef
      variant and a match in a subfolder, plus an unrelated file; the bare
      query «مرحبا» returns exactly the four matching rows as
      `path:line:col` labels (footer «نتيجة 4»), the unrelated file stays
      out, and the card-ink threshold was calibrated against a zero-hit
      control (~86k vs ~54k samples, gate 68k). Full local gui-smoke suite:
      14/14 PASS.
- [x] **M47** — The PTY reader stops paying for bytes nobody wants. The perf
      gate had been failing on and off since M41 (main red on 2026-12-21:
      Arabic at 64% of vte against 76). Two causes. The timestamped export
      kept one map entry per line and walked the whole map on every read; it
      now keeps one entry per read (`line_times.rs`), because every line of a
      read has the same arrival time. And about ten passes each looked at
      every byte for an ESC, then took apart every colour change to find it
      was not theirs; `esc::next_live` steps over text, SGR and cursor moves
      with `memchr` (already in the tree through `regex`), and a read holding
      nothing else skips the filters altogether. Measured with
      `measure_reader_throughput`, as a share of bare vte, Windows build
      under Wine on a shared 4-core Linux box (noisy; two runs each):
      ASCII 60-72% to 90-97%, SGR 33-34% to 60-63%, Arabic 59-66% to 82-96%.
      Proven the same: 2,400 random streams of split, nested and cut
      sequences left identical grids, modes, marks, replies and carries in
      the old and new builds, read by read (a throwaway harness, not in the
      tree). In the tree, the fast paths are tested against the bytewise
      filters, the scanners against a check at every position, and the line
      times against the map they replaced.

- [x] **M48** — The first five minutes. People who were shown Bayan said they
      could not use it, so this fixes what a newcomer meets, not what a
      regular user asks for. **PowerShell loads your profile.** Every tab ran
      with `-NoProfile`, so aliases, functions and modules were missing. The
      flag stays on the command line, and the startup script dot-sources the
      four `$PROFILE` files once the prompt nonce is out of the environment;
      the prompt marks wrap whatever prompt the profile sets. "PowerShell
      سريع" still skips it, and an elevated window never reads it. Proven by
      running the real script in PowerShell 7.4.6 with a profile that defines
      a function, one that sets a prompt, and one with a failing line. Limit:
      a profile that itself says `throw` leaves that tab without prompt marks;
      wrapping it in `try` was tried and hid the error. **Text on OpenGL.** On
      a machine without a usable DX12 adapter the window showed rectangles and
      no letters, because wgpu's GL backend makes a one-layer texture a plain
      2D one while the shader samples an array. GL now gets two layers and
      never a multiple of six, which it would read as a cube map. Reproduced
      and fixed under Wine on Mesa. **Device language.** With no `language` in
      config.json the interface follows the Windows display language, whatever
      it is. The first version of this knew Arabic, English and Russian only,
      which missed the point; there are now 99 languages, one table each, and
      a searchable list instead of a button that cycled. `every_string_is_translated`
      checks every table, and another test lays the settings panel out in every
      language and fails when a label meets its control, because German and
      Tamil labels are not the length of Arabic ones. Labels too long for a
      fixed place are compressed to fit. Limit: no native speaker has read the
      translations, and Cherokee, K'iche', Quechua and Wolof are not written.
      **Keys.** F2, F6, F7 and F9 go back to
      the program; Bayan's are Ctrl+ the same key. **Search.** The palette and
      the settings search match a name in the shown language,
      English or Arabic ("settings" finds الإعدادات), and the palette reads right to left in Arabic. **Tabs.** Tabs
      that do not fit were simply gone: ▤ now lists every tab and counts the
      hidden ones, and session.json moved to a palette row. **Less at once.**
      The right-click menu went from up to 23 rows to the common ones plus
      "More commands…"; settings open on 13 rows with "More settings" for the
      rest, and every control ends at the same edge; the theme's name moved off
      the Font row to the heading above its tiles; a first window shows one
      line saying where things are. **Two bugs the screenshots found.** The
      right-click menu was placed with an estimated height, so a click in the
      lower half of the window sent it to the top edge; it now opens at the
      pointer. Settings rows that are not shown drew their button labels on
      top of each other in the window's corner. **Checked on a real Windows
      PC** at 150% scaling: PowerShell loaded a real profile, and settings
      in five languages, clicks, the right-click menu, the language list and
      14 tabs were tried there. Two faults showed only there and are fixed:
      stepper values were cut ("10…" for "100%"), and the tab list named
      every tab alike, so rows now start with the tab's number. Not tried: a
      Windows whose display language is not English. The pictures here are the program itself,
      captured under Wine with OpenGL.
- [x] **Fast without a GPU** — Bayan now fits its drawing to the machine it
      runs on. GitHub's hosted runners, four cores and no graphics card, stood
      in for a slow PC; old and new builds took turns inside one job.
      **Painting.** With no usable GPU, Windows runs our shader on the
      processor (WARP). Timed alone, WARP needed 110 to 210 ms for one
      1100x700 screen of text, and still about 70 ms with a shader that read no
      texture, so the shader was not the thing to tune. `paint.rs` now draws
      the same quads in plain memory, `damage.rs` finds the rows that changed,
      and WARP only shows the result. A PC with a GPU keeps the shader. A test
      draws one frame through both and allows two shades of difference, and CI
      runs the live pixel proofs through each. **Pace.** `pace.rs` measures
      what a frame costs and rests that long before drawing more output, so a
      fast PC never rests and a key's echo never waits. A flood of lines is
      read in batches and wakes the window on a timer, through a 128 KB pipe
      instead of 4 KB. **Memory.** wgpu no longer reserves 128 MB blocks, and a
      new letter uploads its own pixels and not a 16 MB page.
      **Proven on those runners:** a key to its submitted frame went from
      109-158 ms to under 2 ms where presenting is slow, and stayed under 2 ms
      where it was already fast; a 16 MB file went from 33-58 s to 15-25 s;
      idle private memory from 291 to 115 MB, ten tabs from 314 to 138 MB.
      **What did not work.** Redrawing only the changed rows, still on WARP,
      fixed typing and made the 16 MB file about twice as slow, because more
      full-window frames got through. Waking the window less, resting longer
      by WARP's own frame time, and another present mode did not fix that;
      batching the reads won back 12 to 20%.
      **On a real GPU** (i9-12900KS, RTX 3080 Ti, 144 Hz; medians, the two
      builds by turns): idle private memory 376 to 212 MB, ten tabs 399 to
      237 MB, the 16 MB file 6.9 to 6.0 s, a key to its frame 1.1 to 1.0 ms,
      which is one step of the probe. One frame of English, Arabic and colours
      had no differing pixel. Starting is unchanged: over 20 pairs the first
      frame came at 492 and 489 ms. In both builds it follows `gpu ready` by
      about 145 ms with Firefox in front and by 8 ms with another program
      there; the cause was not looked for. **Not measured:** a real slow PC.

- [x] **Claude's Arabic from cmd** — Found while trying the agent status on a
      PC whose shell is cmd: Claude Code's Arabic was drawn backwards. Claude
      mode asks which command is running, and cmd's prompt marks carry no nonce,
      so Bayan never noted one. The command typed behind such a mark now decides
      how Arabic is drawn and copied, and only that: `running_cmd`, the prompt
      state and cwd trust are as before. The name a program reports by OSC 7501
      was not used, because Claude inside `wsl` or `ssh` reports it too and
      may write logical Arabic. A long status in the cockpit is now cut with
      "…" inside the card.

- [x] **Claude's Arabic, to the end** — Two faults seen while using Claude Code
      in Bayan. **An Arabic line ending in a Latin word was drawn left to
      right**, so «مرحبا 123 test» came out with its parts swapped, in Claude's
      input box and in its answers. The row's direction was read from its first
      letter while the row was still in Claude's visual order, where that is
      the last word. It now comes from the same guess that restored the text.
      The test draws the rows Claude Code 2.1.358 sent, recorded through the
      pinned console host. **After leaving Claude its Arabic turned
      backwards**, because restoration ends with the program. Those rows are
      now rewritten into logical order in the grid when the prompt returns, so
      copy, search and the screen reader get them right too. Remembering which
      rows were Claude's was the alternative; it breaks when a resize reflows
      them. Trying it on a real PC showed two more. **«123 مرحبا test» lost
      its last letters**: cosmic-text places an RTL line that starts with a
      number left of zero by the number's width, and the field's clip hid that
      part. **List items had their number at the wrong end**: Claude reverses
      the item and then adds `1. `, `- ` or `● ` on the left. Limits: «مرحبا 123 test» and «مرحبا test 123» arrive as the same
      bytes, so copying the first gives the second. A line with more Latin than
      Arabic letters that ends in Latin is still taken for English. A console
      host that repaints the screen after a resize may send old visible rows in
      visual order again.

- [x] **Claude's tables, and a question before closing** — Claude runs the
      BiDi algorithm over a whole table row. A row starting in Arabic came out
      mirrored, borders included, and Bayan restored each cell where it stood.
      Rows are now undone as a whole (`bidi_table.rs`) for drawing, copy, the
      screen reader and after Claude exits. A number
      beside Arabic can belong to either side of it, and the first version put
      the 225 of «من 100% إلى 225%» in the next cell, on a real PC. Now every
      reading is tried and the one with its borders under the table's own
      rules (`├───┼───┤`) wins; without a rule in sight the padding of the
      cells decides. The tests take rows recorded from Claude Code 2.1.358 and
      send 4096 made-up rows through `unicode-bidi` and back: of the 3753 with
      Arabic, every one comes out as a row that would have been sent the same
      way, 3535 exactly from the row alone and 3687 with a rule. Limit: the
      rest cannot be told apart, such as «256 سطرا» and «سطرا 256» in a cell
      after English. The padding also tells a table
      from boxes side by side, whose fields stay where they are.
      A table left on the screen after Claude exits keeps the number of
      «256 سطرا» on its right: every cell of a box now has a direction of its
      own, not that of the row's first cell. Limit: the console host that
      comes with Windows counts tashkeel as a column, so without the bundled
      `conpty.dll` the last border of a row like «سطرًا │» is one column off.
      **Closing a cmd window with Claude Code at work did not ask first.** The
      question goes by the running command, and cmd's prompt marks prove
      nothing, so none was noted. The command typed behind such a mark is now
      a hint for that question and still for nothing that needs trust.

- [x] **Light on big projects** — What other Rust terminals and the Rust forums
      do about speed, memory and different machines, compared with Bayan's code
      and taken over where a measurement said so.
      **Project search** used one thread and copied every line. It now walks
      with every core but one (`ignore`'s parallel walker, as ripgrep does) and
      runs a literal over a whole file at once. Searching 29,940 files (1.2 GB,
      four cores, Linux, files already cached) for a word that is not there
      went from 1,340 to 125 ms. Limit: hits of different files no longer come
      in a fixed order, and past 200 hits two runs may show different ones.
      On a hosted Windows runner the new walk through the cargo registry takes
      325 ms with no match and 9 ms to 200 hits; the old one was not timed
      there.
      **Scrollback.** The grid keeps a 24-byte cell for every column, so short
      lines are mostly blanks. Rio compresses history with LZ4 after a second
      of quiet, WezTerm clusters it, Tern packs it into pages. Bayan stores the
      blank end of a line as one cell (`pack.rs`), which needs no decoding: a
      packed line reads like any other. Full of source code (52 characters a
      line on average), 100,000 lines went from 281 to 114 MB at 120 columns
      and from 464 to 120 MB at 200. Packing them takes 0.1 s in steps of under
      half a millisecond, and reading output is as fast as before. On hosted
      Windows, 100,000 lines at 120 columns went from 302 to 92-95 MB, in 88 to
      92 ms. Limit: a line that is full, or coloured to its end, gets nothing
      back.
      **Agent status (OSC 7501).** Claude Code 2.1.295 and later says whether it
      works, waits, is done or failed. Bayan answers its support query, shows
      the state and its message in the cockpit, keeps the amber dot on a
      background tab for as long as an agent waits, and sends a toast when one
      starts to wait while the window is not in front. The toast says «بانتظارك»
      and the tab's name only; the program's own text stays in the cockpit.
      Proven on a hosted Windows window (`agent-waiting`, with a working and an
      ended program as controls): the first version of that proof counted amber
      pixels, passed for all three, and now looks for the dot's shape. Limit:
      the program only hears that Bayan supports this through the bundled
      console host. Windows' own host (seen on build 26100), which an
      administrator window always uses, drops the answer and replies to DA1 by
      itself. Reports get through both.
      With Claude Code 2.1.358 on the author's PC the cockpit showed idle,
      working, waiting with the amber square, and done, and the amber dot showed
      on Claude's tab with another one active. Not seen there: the toast, and a
      real permission question (the question was a choice between two answers).
      **Looked at and not taken.** The bundled console host against Windows' own
      on 16 MB of output: 15.0 s each, but hosted windows run as administrator,
      which never loads the bundled one, so this says nothing yet. Zero-width marks per cell are already capped
      by the alacritty commit in use. LZ4 on top of the packing would save more
      and make scrolling back decode; it can follow if this is not enough.
      `panic = "abort"` stays off because `catch_unwind` is used.

- [x] **M49** — An icon that follows the language. The tray showed the stock
      Windows application icon, because `toast::init` had asked for that one
      since M19. It now shows Bayan's. A second icon with a blackletter B,
      drawn as a broad pen would and simplified at 32 pixels and below, joins
      ب: languages written in the Arabic script get ب and the rest get B, on
      the window, the taskbar button and the tray, at once when the language
      changes; the jump list and Explorer's "Open Bayan here" follow at the
      next start. Both are drawn from the `.ico` files the exe embeds, so the
      separate 64-pixel copy is gone. Limit: the exe file has one icon, ب, and
      a shortcut or taskbar pin made from it shows that one.
      **The tooltip under a menu.** The shell menu's button kept its tooltip
      on screen after the menu opened, over the first rows. A menu, a palette
      or a dropdown now drops the tooltip of whatever it covers. Proven in all
      99 languages under Wine: with no saved language and the system set to
      each one, Bayan opened in it (Serbian Cyrillic and Pakistani Punjabi by
      handing it the Windows name, which Wine cannot report), and the menu
      was drawn with no tooltip on it; without the fix the same probe caught
      the tooltip. Limit: the only real Windows tried is an English one.

- [x] **M50** — English spell check. A misspelled word gets a red wave in the
      line being typed: anywhere in Claude Code's input box, Arabic around it or
      not, and inside the quoted prose of a shell command
      (`git commit -m "…"`). Right-click it for up to four corrections and
      «إضافة إلى القاموس»; a correction is typed into the program with the arrow
      keys and Backspace, and nothing is deleted until the screen shows the
      caret at the word. Nothing is ever corrected by itself. The word at the
      caret is left alone until it is finished.
      The dictionary is Windows' own (`ISpellChecker`, no new crate and no word
      list in the exe): a word goes to one thread once, and painting reads the
      remembered answer. It stays on the PC. A word is wrong only when both
      American and British English say so. Names, paths, flags, code, words
      with capitals inside a sentence and about 300 terms of the trade
      (`async`, `repo`) are not checked. Turn it off with "English spell
      check" in the command palette or `"spell_check": false`.
      Limits: a Windows with no English spell checker marks nothing. An
      administrator window does not load the checker. With
      `"right_click": "paste"` there is no menu to correct from, only the wave.
      In Claude's vim mode a correction needs insert mode.
      Proven in live windows on one Windows 11 PC with English Windows: the
      wave, the menu, and corrections in cmd, in Claude's box in English, and
      in Arabic sentences of one to three rows. The first round failed on the
      Arabic one: Claude draws the row again when the caret leaves its end, so
      the word is now found by its place in the text, not its cell. The
      corrections were started by a debug hook, not a mouse click.

- [x] **Arabic in Claude's input box: the cursor and English-first lines** —
      Two faults left open by the entries above, both reproduced with Claude
      Code 2.1.358 itself. **When an Arabic draft wrapped, the cursor sat on
      the wrong end of the second row.** Claude puts the terminal's cursor at
      its place in the text, not over the letter in that column. Bayan knew
      that only for the row with the `❯`. Every row of the box now takes the
      same path, and all of them start from the left edge.
      **A line of English then Arabic came out in the wrong order** once it had
      a bracket, a number or punctuation among the Arabic: each Arabic word was
      turned round where it stood, but Claude moves everything between the
      first and the last Arabic letter together. Of 2,495 made-up English-first
      lines sent through `unicode-bidi`, 740 came out wrong before and 41 now;
      of 4,837 Arabic-first ones 907 and 24. The rest have a number that could
      have been typed on either side of its neighbours. An older test held a
      path like `D:\الكتابة\…` with its folders in typing order. Claude 2.1.358
      does not send it so, and the test now has what it sends.
      «test مرحبا» and «مرحبا test» arrive as the same letters. The blank under
      the caret tells them apart while the line is typed (`claude_box.rs`), and
      the answer is remembered for the message Claude prints from it, for copy
      and for the screen reader. It is kept in memory only. Limits: a line
      pasted whole over several rows shows the caret in its last row only, so
      the others still go by the majority of letters. Two messages with the
      same letters in both orders share the later answer. The `!` shell mode of
      the box is not covered.

- [x] **M51** — What the other Rust terminals had and Bayan did not. The code
      of Alacritty, Rio, WezTerm, Zellij and Warp since March 2026 was read
      against Bayan's. No code was copied from Warp (AGPL).
      **Scrollback memory** (Rio's idea, own format). Once a pane is quiet, its
      history is kept as text with a style per run instead of 24 bytes a cell,
      and decoded when it is read. 100,000 lines at 120 columns, before and
      after, on Linux: source code 98.6 to 16.2 MB, coloured to the end of the
      line 110.7 to 17.1, Arabic with tashkeel 238 to 25.8. Costs: the first
      search after packing takes 1.1 to 2 times as long (189 to 283 ms), later
      ones the same; output over a packed Arabic history is slower (204 to
      296 ms for the corpus); reading all of it brings the memory back for about
      a second. Lines with hyperlinks are not compressed. A fuzz test feeds a
      packed and a plain terminal the same input and compares every cell, and
      the 45 Alacritty recordings pass.
      **Four engine faults.** Three from Alacritty: a crash when a region
      scrolls while the view is scrolled back, `CSI 1 J` leaving a line, and a
      search that never ended. The fourth is still in Alacritty: a line cleared
      in a colour and then widened kept the colour. The first one also made
      Bayan's marks and pictures drift from their lines.
      **Copy with one letter** (WezTerm's quick select). Ctrl+Shift+Q labelled
      links only. It now also labels commit ids, paths, addresses, UUIDs and
      long numbers: a letter opens a link and copies the rest, Shift+letter
      copies either. The letters did nothing on an Arabic layout; they go by the
      key now. `127.0.0.1:8080` was taken for a file and its line; no more.
      **The command stays in sight** (Warp's sticky header). Scrolled back into
      a long output, the pane's first row shows its command, with the colour of
      how it ended; a click goes back to it. Never over Claude, a search, copy
      mode or a drag. `"sticky_command": false` turns it off.
      **cmd gets its marks.** Jumping between commands and copying the last
      output did nothing in cmd. Enter at its prompt now records the command;
      cmd reports no exit code, so its light is grey.
      `{` and `}` move by paragraph in copy mode.
      Not taken: Rio's faster parser (on Windows the console host is the slow
      part), mode 2027, left and right margins, Warp's blocks and cloud agents.
      On GitHub's Windows runner 100,000 lines of source code went from 302 to
      18 MB, Arabic from 303 to 34.
      The first live run on a Windows 11 PC at 150% found three faults the
      tests had not. The hint labels were placed by the chrome's cell, not the
      terminal's, and drifted off their words (links had this before).
      Jump-to-next-command never moved after a jump up. And the pane kept 117 MB
      after 100,000 lines, not 18: the renderer held up to 8,192 shaped lines
      nobody saw, about 430 bytes a letter. They are now let go by letters, not
      by lines.
      The second live run passed all of it. The same 100,000-line file in the
      same window, private bytes before, at the peak and 6 s after: main 219,
      582, 582 MB; this 204, 469, 246 MB. Printing took 1.38 and 1.42 s.
      Limit: a hint label is a little wider than a cell and touches the second
      letter.

- [x] **M52** — An installer. Bayan was only ever a zip or a build folder, so
      Windows did not list it and it could not be removed from there.
      `installer/bayan.iss` (Inno Setup 6) installs per user into
      `%LOCALAPPDATA%\Programs\Bayan` without an administrator, adds the Start
      shortcut, and shows up in installed apps. The shortcut shows
      the blackletter B (icon 1 in `bayan.exe`), because a shortcut cannot
      follow the interface language. Uninstalling keeps
      `~/.bayan`, and removes "Open Bayan here" only if it points at that copy.
      The release workflow installs, checks and uninstalls what it built.
      Not signed, and it does not update itself.
- [x] **M53** — Bayan opens without the GPU, and draws lines and blocks itself.
      **The GPU opens when it is needed.** Opening a DX12 device is 160 ms
      inside the driver and about 150 MB, for a page that mostly stands still.
      Windows now start drawn by the processor (`screen.rs`), and the GPU is
      opened in the background after twelve frames dearer than a 144 Hz refresh
      within two seconds. A window of ordinary size never got there in these
      tests; one of 3840x2100 did under a flood. `"renderer": "gpu"`
      opens it at once, and a transparent window still has to. A large area is
      painted by up to four threads.
      **Lines and blocks are drawn, not looked up.** `boxdraw.rs` computes box
      lines, blocks, shades, braille, sextants and the powerline shapes for the
      cell's exact pixels. Before, joints bulged, full blocks had hairlines
      between them, and a font without U+E0B0 showed some other font's glyph.
      **Text is sharp again.** Every window that was not maximized had been
      showing its picture one row squeezed, on the GPU as well: winit keeps
      the last row of an undecorated window's client area below the window's
      edge, and the swapchain was resampled to bring it in. A letter came out
      in a different shape on every line. The buffer now has only the rows the
      window shows. Checked pixel by pixel against a plain GDI copy of the same
      picture, which nothing resamples: normal, resized, maximized, restored
      and full screen, by the processor and by the GPU, at 150 % scale.
      **What did not work.** Painting through GDI, which reads slower on most
      runs, so it is only the fallback.
- [x] **M57** — cmd types like a modern shell, and Bayan fits on a USB stick.
      **Suggestions** (`suggest.rs`). While a command is typed, the rest of the
      newest one that began the same way stands after the cursor in faded
      letters. Right or End takes it, Ctrl+Right takes a word, and nothing is
      sent before that. For cmd, bash and Windows PowerShell 5.1; pwsh, fish
      and nu have their own. Ctrl+R in cmd lists the earlier commands. They
      are kept in `~/.bayan/history.txt`; a command that looks like it holds a
      password or a token, or that starts with a blank, is not, and an
      administrator window neither reads nor writes the file. Off with
      `"command_suggestions": false` or from the command palette.
      **One alias list** (`aliases.rs`) for cmd, bash, zsh and PowerShell: type
      `alias gs=git status` in the command palette, or fill `"aliases"` in
      config.json. `$1`..`$9` and `$*` are the arguments. New tabs have them.
      **Portable** (`portable.rs`). Make a folder `bayan-data` beside
      `bayan.exe` and everything Bayan keeps goes there instead of `~/.bayan`.
      A Git for Windows unpacked into `bayan-data\git` is offered as Git Bash,
      and its tools are found by every shell.
      The release workflow builds two of them. `bayan-portable.zip` has that
      folder and `Get Git.cmd`, which downloads the official archive, checks it
      against the hash in `resources/git.json` and unpacks it there.
      `bayan-portable-git.zip` has Git and its tools in it already. Under the
      GPL, handing out those programs means handing out their source from the
      same place, so `bayan-portable-git-sources.zip` goes with it: the source
      package of every program inside, in its exact version, from Git for
      Windows and MSYS2, each held to the hash in `resources/git-sources.tsv`
      (`scripts/git-sources.py` writes that list for a new Git). They are published
      one package at a time and not as a set.
      CI uses both as an ordinary user: unzips, commits, reaches https, opens
      Bayan, and looks where the session was saved. It also fails if one
      program in the copy has no source in the third file.
      **What did not work.** Defining a PowerShell alias through the provider:
      `Remove-Item alias:..` means all aliases, not one named `..`.
- [x] **Faster typing, behind a switch.** Bayan hands its frame over soon after
      the key; much of the rest is the road to the desktop, which seems to read
      a window's own surface later in its cycle than it takes a flip-model
      frame. So `"renderer": "fast"` (`screen::Route::Copy`), "Faster typing,
      more memory" in Settings, copies each frame into that surface through a
      hardware D3D11 device. The driver takes memory for it, so it is off by
      default. The device opens behind the first picture and GDI draws until
      it is ready.
      **What did not work.** Hardware flip, tearing on either device, the same
      copy on WARP, and GDI with a flush. Turning off the driver's own worker
      threads made the device lighter.
      **Proven** on a PC with a graphics card: the picture is the one GDI
      draws, pixel for pixel, in seven of nine states of the window, normal
      and maximised among them. After minimise and restore, and after quick
      resizes, about 40 pixels differ, as many on the default route. A quiet
      window drew no frame to move to the card with, so the card being ready
      now asks for one: 0.2 to 0.3 s after the start, by itself.
- [x] **M63** — cmd knows Git: its commands at Tab, its branch at the prompt.
      **Tab** (`complete.rs`). `git swi` and Tab writes `switch`; `git switch f`
      and Tab goes on with a branch. One answer is written, several are carried
      as far as they agree, and then a list opens. For the commands and common
      options of git, and the commands of cargo, docker, dotnet, gh, npm, pip,
      pnpm, rustup, scoop and winget. With no answer the key is cmd's own and
      completes a file name, as before. Off with `"tab_completion": false`.
      **The branch** stands in faded letters at the far end of the prompt's
      row, for as long as the row has room. It is drawn, not printed, so it is
      never copied and the prompt never waits for it. Off with
      `"git_branch": false`; both are in the settings, under Behavior, and in the
      command palette.
      **Git is never run for either** (`git_refs.rs`), nor is its configuration
      read: a folder's configuration can name programs for Git to start.
      `HEAD` and the names of the refs are read as files, on a thread of their
      own, on local drives only. So the branch says nothing about unsaved
      changes, and a repository in the reftable format shows none. A branch
      whose name cmd would run as a command (`a&calc`) is not offered.
      cmd's prompt now reports its folder, so a new tab opens where cmd stands.
      Neither works in an administrator window.
- [x] **M64** — Ctrl+Shift+T brings back the tab closed last.
      It returns with its splits, folders, shells, name, colour and group, and
      so do the nine closed before it, one per press. It is also in a tab's
      menu and in the command palette. With nothing to bring back, the keys
      open a new tab, as they did until now.
      **Shells come back, what ran in them does not**: no command is started
      again, and the old output is gone. A tab that was an SSH connection, or
      was opened to run one command, comes back as the default shell, without
      its old name, so that a local prompt never wears a server's name.
      The list is in memory and ends with the window.
- [x] **M65** — A picture is pasted as the path of a PNG.
      Ctrl+V, a right-click or the menu, with a picture on the clipboard and no
      text, saves it in `.bayan\pasted` and types its path: quoted for the
      shell at a prompt, bare for a program such as Claude Code, and as
      `/mnt/c/...` in WSL. It used to do nothing. Text on the clipboard always
      wins, and Claude Code's own key for pictures (Alt+V) still reaches it.
      The files go after seven days. Nothing is saved from an SSH or telnet
      tab, whose server could not open the file, nor in an administrator
      window.
- [x] **M67** — A tab dragged onto a pane's edge splits it.
      Press a tab on the bar and pull it down over the panes: the tab that was
      on screen before shows, the half the dragged one would take is outlined,
      and letting go there puts both side by side or one above the other. A tab
      that is already split goes in whole. Its programs keep running, they only
      change place. In a pane's middle, or back on the bar, nothing is split,
      and moving a tab along the bar still reorders it. It is refused, with no
      outline, when a pane would get too small, when the tab would hold too many,
      and while a pane of the tab below is zoomed.
- [x] **M68** — Only the lines you look for, out of the last command's output.
      "Search the last output" in the command palette lists what the last
      finished command printed. Typing leaves the lines that hold it, `re:`
      starts a regular expression, the first row copies all that are left, and
      choosing a line scrolls to it. A line the pane wrapped is one line. The
      newest 5000 lines are listed. It reads the marks of shell integration, so
      a shell without them, and a command still running, have no list. Nor has
      an output whose lines a new window width wrapped anew: the marks count
      rows, and "Copy last output" used to take the wrong ones there. Nothing
      was added to the right-click menu, and there is no key for it.
- [x] **M69** — The PC stays awake until a long command ends.
      "Keep the PC awake until the command ends" in the command palette holds
      off sleep for the command that runs in this pane, or for the next one if
      nothing runs yet. A cup on the tab says so, the same row takes it back,
      and it ends with the command; one of less than five seconds, such as a
      `cd`, does not use it up. It is never on by itself. The screen may still
      turn off. It stops only the sleep that comes from nobody using the PC:
      closing the lid, the power button and choosing Sleep work as before, and
      Windows may cut it short on battery. A program that stays open, such as
      Claude Code, counts as one command until it is closed. In a shell that
      does not mark its prompt it lasts until it is taken back or the pane
      closes: Bayan cannot see the end of a command there.
      A command typed ahead in cmd or PowerShell is followed by looking for a
      program under the shell, so a cmdlet typed ahead is missed, and so is
      anything typed ahead in bash or WSL.
- [x] **M54** — Joined emoji, flags and icons, and menus that open menus.
      **Joined emoji, flags and icons.** A family, a skin tone or a flag is one
      character two cells wide, where Bayan drew its parts side by side. The
      grid now follows grapheme clusters, as the bundled console host already
      did; the cursor position of 35 test strings was read from that host. The
      icons of a Nerd Font and the country flags, which Windows has no pictures
      for, come with Bayan, so no font has to be installed. The exe grew by
      3.5 MB for them.
      **Menus.** The right-click menu has an icon on each command, and three of
      its rows open a menu beside it: the installed shells, the history
      commands, and the themes. The window wears a theme while the pointer or
      the arrow keys are on it, and Esc or moving off takes it back. A long menu
      scrolls. Right and left arrows go in and out, mirrored in Arabic.
      **24 themes, six more of them light**, up from 8. The settings gallery
      shows them in rows, and Ctrl+Shift+P finds them by name.
      **A program can ask what it runs in.** `CSI > q` gets the name and
      version, and mode 2027 says clusters share cells.
      **Proven** with posted pointer moves on a real window: opening each menu,
      a diagonal move into the child across another row, the wheel, preview,
      leaving, and Esc.
      **Not done.** XTGETTCAP, theme-change notices (2031) and in-band resize
      (2048) are unanswered.
- [x] **M55** — Rounded corners, and a cursor trail that moves.
      Menus, cards, tabs, buttons and switches have rounded, smoothed corners,
      and menus a soft shadow. The corners are quarters of one circle in the
      glyph atlas, so neither painter changed and the shader did not either.
      **The cursor trail is a real one.** The old `cursor_trail` faded one cell
      and was repainted every 600 ms, so it never moved. Now the cursor
      stretches toward the place it jumps to and lands in under 0.4 seconds.
      Typing starts no trail, and nothing is drawn once it lands. It is off
      until switched on in Settings, Cursor.
      **Left out.** Retro-screen filters need a GPU pass over every frame, and
      Bayan's windows mostly run without the GPU.
- [x] **M56** — A side panel for those who want one. It is closed at first, and
      the window looks as it did but for one button at the start of the tab bar.
      The button, or Ctrl+F8, shows it and hides it again, and Bayan
      remembers which. Three lists, picked by icons:
      **Tabs**, with what runs in each and a close button.
      **Files**, the folder of the focused pane as a tree. It follows `cd`. A
      click opens a folder, or a file in the editor; a right-click writes the
      path at the prompt, quoted for the shell, as dropping the file would.
      **Changes**, what `git status` says there, with the branch.
      It asks once for each repository before Git reads it.
      The edge drags to any width. In a right-to-left language the rows start
      on the right.
      **It costs nothing while closed**, and little while open: a thread reads
      the folder after output has been quiet for 0.7 seconds, never more than
      once in two seconds, and less often where Git is slow. Nothing polls.
      An administrator window has no Changes list, because `git status` may run
      programs a repository names. A folder on the network is not read.
      **Proven** with posted clicks on a real window: show, hide, the three
      lists, opening a folder, the wheel, dragging the edge, the right-click,
      dark and light, English and Arabic.
      **Ctrl+Shift+O splits again.** The prompt picker had taken the stacked
      split's shortcut. The picker is an action now, on Ctrl+F10 and in the
      command palette, and both can be rebound.
      M60 gave it the keyboard and a place in the accessibility tree.
- [x] **M58** — A menu for each tab. A right-click on a tab, in the bar or in the
      side panel, shows that tab and opens its menu: rename it, give it one of
      seven colours, move it to a group, duplicate it, open a tab with another
      shell, copy its folder's path, close it, close the others in its group, or
      close those after it. The colour is a line under the tab's name and comes
      back with the session. The rest of the bar still opens the list of shells.
      Closing several tabs asks once when a command runs in any of them.
      **Split panes have room.** The frame of a pane stood on its first column
      and row, so the text touched it. It stands in the middle of the seam now,
      and stacked panes have the same seam as those side by side. With no
      padding, or with the scrollbar hidden, nothing moves.
      **The bar's signs are drawn from the bundled symbol font**, sharp at every
      scale, where some were letters of the terminal's font and one was built
      from squares.
      **Proven** with posted clicks on a real window of three tabs: the menu, a
      colour, and closing the others; the colour was in `session.json`. The
      split and the menus were looked at in English, the tab menu in Arabic too.
      **Not done.** The confirm card for several tabs has not been seen on
      screen. The new strings were not reviewed by native speakers.
- [x] **Seventeen free fonts inside Bayan, and a new default.** JetBrains Mono,
      Fira Code, Cascadia Code and Mono, Hack, Source Code Pro, Maple Mono,
      Iosevka Term, IBM Plex Mono, 0xProto, Geist Mono, Roboto Mono, Ubuntu
      Mono, Inconsolata, Victor Mono, Monaspace Neon and DejaVu Sans Mono are
      in the font list on every PC, with nothing to install.
      **Who never chose a font or a size** now gets JetBrains Mono at 16, which
      was Cascadia (or whatever was installed) at 18. A font or size already
      chosen stays. JetBrains Mono is the most installed free programming font
      in the two large counts we found: Homebrew's installs over a year and
      Arch Linux's package statistics. For the size there is no large survey;
      16 pixels is 12 points, a common terminal default.
      **Only the font in use is loaded.** The others cost no startup time and
      no memory, and never lend a letter to the chosen one. The program file
      grows by 17 MB, the installer by roughly 4.
      **Arabic** in a font that has none is drawn by Cascadia Mono, as before,
      instead of being left to whichever font Windows offers. Arabic in italic
      text no longer changes font: Cascadia's italics have no Arabic.
      **Proven** by a test that shapes Latin and Arabic in all seventeen, in
      regular, bold, italic and both: every letter from the right font, on the
      grid, joined, with its marks. `picture_of_terminal_fonts` draws them for
      the eye, at any scale.
      **Two faults the Windows runs brought up.** An installed Cascadia Mono
      from before it had Arabic won by its name; the bundled one replaces it. A
      bold weight a font lacks, such as 600, sent bold text to another font; it
      now uses the nearest weight the font has.
      **Not included:** Meslo LG, whose files carry Apple's copyright and no
      licence of their own; Consolas and other fonts that may not be passed on.
      They are still used when installed.
- [x] **M59** — Closing the window can leave its programs running. With a
      program running, closing asks: **Keep running** (Enter), **Stop**
      (Delete) or **Cancel** (Esc). Kept programs go on without a window, and
      opening Bayan again brings back the same tabs, splits and scrollback.
      Settings has "When the window closes" to always keep or never keep. The
      icon near the clock names what runs when the pointer is on it, and its
      right-click menu returns to Bayan or stops everything.
      **How.** The window is hidden and its process stays. The session
      multiplexer (`mux.rs`) was the other way: it would have put a pipe
      between every shell and its window, and it brings back 256 KB of output.
      **Limits.** The programs end with the process: at a sign-out, a restart,
      an update of Bayan (the installer says so first) or a crash. An
      administrator window is never kept. A launch with arguments (a folder, a
      profile, a command) opens a window of its own.
      **Also changed.** A tab opened on a program, such as `ssh` or
      `npm run dev`, now counts as running when the window closes; it had no
      prompt to say so and was ended without a question.
      `scripts/test-keep.ps1` runs the cycle on Windows in CI: close, return,
      each button, a sign-out message, and an update and an uninstall over a
      hidden window.
- [x] **M60** — The side panel by keyboard, and tabs in the command palette.
      Ctrl+Shift+F8 takes the keyboard to the panel, opening it if it is closed,
      and Esc takes it back; the row it is on has a frame. Arrows, Page Up and
      Page Down, Home and End move. Enter opens. Left and Right close and open a
      folder, the other way round in a right-to-left language. Tab shows the
      next list, Space writes the file's path at the prompt, Delete closes a
      tab. A shortcut or a click goes back to the terminal by itself. For a
      screen reader the panel is a tree: the rows on screen, their depth,
      whether a folder is open, and the length of the whole list.
      **The palette has five tabs** where its title was: commands, tabs, files,
      output and history. They are the searches Bayan had, each behind its own
      shortcut. Tab, Shift+Tab or a click changes between them, and what was
      typed stays. History is new as a list: every pane's finished commands,
      where the palette had room for twenty.
      **Proven** by tests of the movement, the tree and the tabs' places, and by
      looking at both drawn by the processor's painter, dark in Arabic and light
      in English.
      Tried with real key presses in a window: moving, opening a folder, End
      and Home, all three lists, Enter, Delete and Esc, and Tab through the
      palette's five tabs.
- [x] **The view follows the output again after a full-screen program.** With
      lines in the scrollback, leaving `less` or `vim` left the view one line up.
      It stood still while output went on below it, until a key was pressed, and
      every mark (jump between commands, images, timestamps) moved by the length
      of the scrollback. Counting the lines that leave the scrollback moves the
      view for a moment, and it was moved back on the wrong screen when the same
      read switched screens. The count is kept on the main screen now. Found by a
      measuring script whose last picture never came.
      **Two versions of Cascadia Mono on one PC** sent Arabic beside a font
      without it to Segoe UI: Windows had an old one for all users and the user a
      newer one. When upright copies of a bundled font disagree about Arabic,
      the bundled one is used.

      **Not done.** No screen reader has read the tree.
- [x] **M61** — A new look, part 1: type, colours, the tab bar and the menus.
      **The interface has its own type.** It was written in the terminal's
      monospaced font at 16 px. It is now Segoe UI at 14, and what is a command
      or a path stays monospaced.
      **One set of colours.** `skin.rs` works them out from the terminal's own
      background, text and palette: the window's frame, the sheet the terminal
      is on, cards, lines, one accent. Every theme gets chrome that matches it,
      and a test reads each ink against each ground in every theme of the
      gallery. High Contrast still uses the system's colours. The default dark
      background is a neutral grey instead of blue-black, the light one white.
      **The bar.** The terminal is a sheet with round corners inside the
      window's frame. A tab has the icon of what runs in it, and only the one
      on screen is filled. The arrows, the shell chevron, the gear and the
      Claude label are gone from the bar: there is a button for the side panel,
      the tabs, a plus, a search and one menu (…). A right-click on the bar
      still lists the shells, and the wheel over it goes from tab to tab, in
      place of the arrows. **In a right-to-left language the whole bar is
      mirrored**, window buttons included, and the side panel is on the right.
      **The menus.** The pointer's menu starts with copy, paste, search and
      select all side by side, icon over name. Rows are taller, a divider is a
      thin line and not an empty row, and every icon is from one set (Lucide,
      ISC licence) at one size.
      **Cards** have buttons in the accent, in red or quiet, and a notice is a
      small card under the bar, clear of the line being typed on.
      **Proven** by tests of the bar's and the menu's places in both
      directions, and by looking at every scene drawn by the processor's
      painter (`src/look.rs` writes them as pictures), in Arabic and English,
      dark and light.
      **Part 2: the settings have pages.** They were one column of 44 tight
      rows behind a "More settings" button. Now seven pages stand where reading
      starts (Appearance, Font, Cursor, Tabs, Behavior, Notifications, System)
      and the open one shows its rows in groups. The card keeps its size from
      page to page, a long page scrolls by pixels, and the search looks through
      all of them, in the shown language, English or Arabic. A theme is a small
      picture of a session in its colours with its name under it. A list of
      fonts or shells opens under the control it belongs to and marks the one
      in use. Up and down walk the rows, left and right change them, Tab
      reaches the pages. **Inside**, a row was a field in four structures and a
      block in five functions. It is now one line in a table (`settings.rs`),
      placed, drawn and clicked by one piece of code. **Proven** by a test that
      lays out every page in every language, in a wide and a narrow window, and
      finds no name on its control and nothing outside the card.
      **Part 3: cards, lists and split panes.** Every card that asks something
      (paste, link, error, close, prompt style, the cockpit) has one frame: an
      icon that says what kind it is, a title, the text from the edge where
      reading starts, and its buttons at the other. The coloured strip along
      the top is gone, and in Arabic nothing starts on the left any more except
      a command or a path, which sits in a box of its own. The cockpit is
      columns: the tab's icon, its name, what it does, and a dot only when it
      works or waits. The shortcuts editor lost its leader dots and has round
      keycaps, the command palette has the settings' search field, and the
      search bar is on the left in a right-to-left language. A menu is as wide
      as its words: one width for all cut Russian and German names. **Split
      panes** no longer have a box each. One thin line stands in the middle of
      the seam and runs to the window's edge, and the panes without the
      keyboard are faded a quarter (`inactive_dim`, 64 where it was 34). High
      Contrast keeps a frame round the pane with the keyboard, because fading
      alone is not enough there. **Proven** by a test that finds no cut name in
      the menus in any language, one that checks the lines meet and stay off
      the panes, and pictures of every card in Arabic and English, dark and
      light. **A screen reader** is told where the keyboard is in the settings,
      the shortcuts and the cockpit, which were silent to it. The seam costs 17
      pixels where it cost 8, one column at most of most fonts. With no padding
      it is still one pixel.
      **Tried in real windows** on a hosted Windows machine: Narrator reads the
      settings aloud ("Window opacity: 100%"), High Contrast, 125% and 150%,
      twelve tabs, the wheel over the bar, in Arabic and English. It showed that
      the first window at 150% on a full HD screen reached behind the taskbar.
      It is kept inside the desktop now. A review of the whole change found
      seven more faults, fixed with it: the end of a menu out of reach in a
      window a little too short, Ctrl+Alt+Left moving a tab right in the
      mirrored bar, link addresses, a scrollbar and the cockpit's progress too
      faint on a light theme, prompt previews in the wrong font, and a theme
      chosen by the arrows out of view.
      A day of use on a real PC found the next ones. Twelve tabs hid seven of
      themselves instead of getting narrower, and a window 480 pixels wide
      showed no tab at all: tabs now share the bar, the longest give way first,
      and the one on screen always shows. The shortcuts editor squeezed 42 rows
      into a short window until none could be read: it is one column that
      scrolls. The arrows put on every theme they passed: they move a ring now,
      and Enter picks. The theme menu opened by key turned a light window dark,
      because it started on another row than the theme in use.

      **Part 4: what each thing is for.** A setting whose name does not say
      what it does has a line under it, in all the languages, or an example
      where one says more than a sentence. Reading the code for those lines
      showed that the contrast setting acts only under High Contrast; the name
      alone never said so. The command list has named parts. A theme is shown
      larger. The search marks every match in view, its card stays at one edge,
      and next, previous and close are buttons as well as keys. A cockpit with
      more agents than fit scrolls, by key and by wheel. The question whether to
      trust a folder is wrapped, never cut, in every language.

      Counting frames on Windows found two storms that were there before the new
      look: a showing tooltip, and a background tab that printed in the last two
      seconds, each made every frame ask for the next one, thousands a second.
      The tooltip asks once now, and the busy dot is drawn on its timer.

      **Part 5: long text in a small window.** Every card was drawn with names,
      searches and values far too long for it, in a window of 620 by 440, in
      Arabic, English, German and Japanese. What was wrong:
      - The word that marks an administrator window was never in the bar in a
        right-to-left language, and in no language once tabs filled the bar.
        It has its own place now, and the tabs share the rest.
      - In a search field the caret stood before the first letter when the text
        ran against the interface, such as a path in Arabic. The end of a long
        search was cut, so the letter just typed was not seen.
      - A line of keys starts with a Latin name, so in Arabic it ran left to
        right and each key stood beside what another key does.
      **Proven** by tests for the mark and the caret, and in real windows on
      Windows in Arabic, English and Japanese, an administrator one among them.
- [x] **M62** — Bayan used in Hebrew, Russian, Chinese and English the way it
      had been used in Arabic. Each language was typed, deleted, copied and
      searched in a real window on Windows, by key codes under that language's
      own keyboard, with the menus and settings in it. What was wrong:
      - Claude Code sends Hebrew in screen order, as it does Arabic. Bayan
        turned only Arabic back, and turned Russian or Chinese words inside an
        Arabic sentence around with it. Every right-to-left script goes back
        now, and every left-to-right one stays. Dates and percentages follow
        the rule for the word before them, which differs after Hebrew.
      - Search did not find a right-to-left word in Claude's rows, nor a word
        written without its vowel marks.
      - A drag that ran past the window's right edge left out the first letters
        of a right-to-left line, which are the ones at that edge.
      - Command aliases did nothing in PowerShell with prompt marks on: the
        statement before them had no semicolon.
      - A double-click took a whole Chinese sentence. Words end at `，。「」،؟«»`.
      - Alt with a letter typed the local letter on a Russian, Hebrew or Greek
        keyboard. It sends the Latin letter of that key.
      - Ctrl with a letter typed that letter in PowerShell on an Arabic, Russian
        or Hebrew keyboard: Ctrl+C, Ctrl+R, Ctrl+A, Ctrl+Z, Ctrl+W, all of them.
        PSReadLine looks a chord up by the layout's letter. Bayan's PowerShell
        script binds the same functions under the letters of the installed
        layouts.
      - `C:\مجلدي الجديد\ملف.txt` had its folders shuffled, because a path was
        taken to end at a space. It now runs to the closing quote, the `>` of
        the prompt or the next `\`, and two folders in one right-to-left script
        keep their order.
      - `(מהיר)` after a Latin word had its brackets on the wrong side, as had a
        bold Arabic word followed by a plain colon: a fault in cosmic-text,
        fixed in `vendor/`.
      - Two themes had Arabic names in every language, and Chinese text used
        half-width punctuation.
      - The light beside a finished command was painted over the first letter of
        its prompt. It is in the padding now.
      - Seven drags of 240 did nothing, in every language. A press reaches Bayan
        without its place, so it took the last motion's, and a press delivered
        before that motion landed where the pointer had been, on the scrollbar.
        The place now goes in ahead of every button: none of 240 failed.
      **Limits.** A number that follows a bracket inside a right-to-left Claude
      row can still land on the wrong side of it.
- [x] **The engine under a conformance suite and made-up output.** The reader
      and the engine now run without a window on Linux, under esctest2, in CI;
      `docs/CONFORMANCE.md` says what that covers and what still fails. What it
      found:
      - A letter was lost when a read ended inside the one before it.
      - Answers to a program's questions could leave in another order than the
        questions came.
      - Relative cursor moves went through the scroll margins, and landed on the
        wrong row in origin mode. The cursor was reported from the wrong row
        there, and a restored cursor forgot origin mode and its charset.
      - `CSI ! p`, the soft reset programs send to leave a clean terminal, did
        nothing.
      - Compared with the bundled console host's own screen over 507 outputs:
        deleting more characters than the row had left wiped what was before the
        cursor, erasing half of a Chinese character left the other half behind,
        and a letter typed after an edit at the right edge went to the next row.
      - Neovim over ssh ran with 256 colours: it asks the terminal which colour
        is set, and Bayan did not answer.
      **Not done.** Left and right margins, rectangles and protected cells.
- [x] **Bengali, Tamil, Khmer and katakana keep the cursor in place.** Bayan
      gave no cell to a vowel written after its letter, so after `বাংলা` or
      `தா` the cursor stood left of where the console host had it, and what
      came next was written over the text. The same held for the marks of
      half-width katakana, for the soft hyphen, and for a Khmer or Javanese
      vowel after a stacked consonant. **Proven** by 3,700 strings measured in
      the bundled console host and in Bayan. Known to differ: `۝`, which the
      host gives no cell; characters newer than the host's Unicode; and old
      Hangul letters that stand alone.
- [x] **M66** — The code read again for faults: all that changed since v0.1.0,
      then `main.rs` and `render.rs` from end to end. What it found and fixed:
      - Changes in the side panel ran Git in a folder nobody had vouched for.
        It asks once per repository now.
      - Closing a tab or the window looked at the focused pane only. It asks
        about a program in any of them, and `cmd /c build` or `bash -c` counts
        as a program.
      - When a pane before the focused one ended, the keys went to its
        neighbour.
      - `session.json` and `layouts.json` that do not read are kept as `.bad`
        before anything is written over them. Two windows no longer erase each
        other's layouts and paste history.
      - A shell that does not start says so, and a window never opens without a
        tab: `cmd.exe` is the last resort.
      - Ctrl+Shift+N opened the saved tabs a second time. 32 saved tabs come
        back, not 16, and with more a copy is kept as `session.json.bak`.
      - Through the control pipe, `send` types into the pane it names alone,
        and is refused while a confirmation is open.
      - More ways to write a password on a command line stay out of
        `history.txt`, and aliases respect single quotes.
      - A number with a right-to-left mark in it, as an Arabic date has, was
        not drawn at all. Digit shaping changed nothing on screen; now it does.
      - A wrapped Arabic paragraph changed its direction when its first row
        scrolled away.
      - The lights beside commands showed over full-screen programs, the label
        of Ctrl+Shift+Q could stand away from its link, and text being composed
        ran out of the pane at the right edge.
      - A frame the screen lost is drawn again, and a frame like the last one
        is skipped on the processor too.
      - Tab at cmd's prompt completes only while nothing runs in that cmd, and
        a key pressed right after Tab no longer loses it. A list of names stops
        at 2000 and says how many more there are.
      - A picture is measured before it is decoded, and one above 66 million
        pixels is refused. In an ssh or a WSL started in cmd, a pasted picture
        is treated as that shell needs.
      - A pane's log keeps the lines of a screen that is cleared inside a
        synchronized update, and `CSI ? J` takes the pictures with the text.
      - A closed tab whose shell does not start can be reopened later.
      - A click in the scrolled command list could run the command above the
        one clicked. In Arabic the open side panel covered the search card.
      - A countdown that ran out went on saying "1s". A pane moved to another
        tab is split with the profile it was started with. Backspace in a
        telnet line takes back what stands on the screen, whatever its width.
      **Proven** by tests for the rules above that are plain functions. What
      needs a live window (the first pane ending, a shell that is gone, a key
      right after Tab) was read, not played.
      **Limit.** Two windows still share one `session.json`: the last to close
      wins.
- [x] **Right-click pastes first, the menu second.** M39 had given the whole
      right button to the menu. Now a right-click pastes the copied text at
      once, as in Windows Terminal, and a second one on the same pane opens the
      menu, however late it comes. Typing, another button or newly copied text
      starts over. The first version asked for a double click, and in real use
      the second click came too late and pasted twice. The first paste stays
      typed. Shift+right-click opens the menu without pasting. The menu also
      comes on the first click when there is nothing to paste, on a misspelled
      word, and on a selection that is not copied yet (copy-on-select off).
      Text that needs the confirm card has not been typed, so there the second
      click takes the card down and opens the menu. A program that tracks the
      mouse still hears the click. `"right_click": "menu"` in config.json
      always opens the menu, `"paste"` always pastes.
      **The cards take the mouse.** The keys under a confirm card ("Enter
      confirm · Esc cancel · Ctrl+E edit") were only text, so whoever pasted
      by mouse had to reach for the keyboard. Each is now a button that does
      what its key does, on the paste card, the link card and the error card,
      lit under the pointer. The label is the same translated string, cut at
      its dots. One answer can raise the next card in the same place, so a
      second click within half a second answers nothing.

- [x] **Security review of what landed since 5 December.** Two findings, both
      from reading the code. No attack was run.
      **Saved layouts reached the administrator window.** `layouts.json` holds
      command lines and any program of the user can write it, but an elevated
      window loaded it like the rest (M46), so a swapped command would have run
      as administrator once its layout was picked. It is no longer read there.
      A layout saved inside an administrator window lasts as long as the window.
      **A card could be answered before it was read.** The half-second guard
      counted from the last click on a card, so the second click of a double
      Ctrl+click on a doubtful link could land on the button of the card the
      first one raised. It now counts from the frame that first shows the card.
      The keyboard is not covered: Enter still answers at once.
      A gap this closed: hosted runners are administrators, and the notice
      about that is such a card. It had covered the terminal in the
      `context-menu` smoke run, which passed on the notice's own ink. The
      driver now closes it with its button first.

- [x] **Every `unsafe` block read.** The `unsafe-checker` skill joined
      `skills-lock.json`, and its checklist was applied to the 213 `unsafe`
      lines in `src` and to the vendored code Bayan runs on Windows. Four
      faults, none seen to crash.
      **Read past the end of a registry value.** Opening a tab expands the
      `REG_EXPAND_SZ` variables of the system and the user, `Path` among them.
      The registry does not promise a NUL, and portable-pty handed the bytes
      over without one, so a value written without it was read on into whatever
      followed. It is now cut at its NUL, or given one.
      **Two buffers of bytes held structs with pointers.** The mux read the
      user's SID that way, and portable-pty its process attribute list, which
      was also never written before use. Windows' allocator aligns both, so it
      worked by luck. Clippy's `cast_ptr_alignment` is now an error in CI.
      **The row swap trusted a debug check.** `Storage::swap` moves five words,
      and only a debug build asserted that a row is five words. The compiler
      checks it now.
      Left as they are: portable-pty's `kill` reports success as an error, and
      its `Future` waits on a handle it has closed. Bayan ignores the first and
      never calls the second. The skill's Miri step was not run: Miri cannot
      call Win32.

- [x] **The remote features, used for real.** M41 was proven by unit tests
      only. Now each feature ran on a hosted Windows machine against servers
      made for the run: Windows' own OpenSSH server and a Linux one, a telnet
      server, throwaway accounts and keys. The keys were typed into the window
      and the screen was read back through the accessibility tree.
      **A tab never noticed that its program had ended.** The pseudoconsole
      counts as a client of its own console, so the output pipe stayed open
      after `exit`, the reader waited for ever, and everything hung on that
      end: the tab stayed, and no dropped SSH connection was ever made again
      or asked about. `ReleasePseudoConsole` drops that count; on a Windows
      without it a thread closes the console when the program ends.
      **Reconnecting had never run, so its faults had not shown.** A drop is
      now told from a logout by ssh's exit code, not by words anywhere in the
      session, where a `curl` that said "Connection refused" an hour before
      was enough. The code is 255 for a connection that failed and -1 for one
      that broke, which Windows keeps as 4294967295: the first fix knew only
      255, and only killing a live connection showed it. The new connection takes the old pane's place. Two
      drops at once each get their card, when their pane is looked at. A
      refused key or a changed host key keeps its reason on screen and is not
      tried again on its own. A program that fails within three seconds also
      stays, until Enter or Esc.
      **SFTP** threw its first listing away because its own "working" row was
      still up. Every folder below the first was listed and read from the
      login folder. A download replaced a file of the same name, and one that
      took over 30 seconds was cut off. Now it takes a free name, and is
      `.part` until it is whole. A name Windows does not allow (`a:b`, `"q"`,
      `nul.txt`) is saved under the nearest one it does. Windows' sftp.exe reads
      `\"` as a path separator, so a quote in a name is sent quoted.
      **Telnet showed nothing at all** in a released build: a program without
      a console of its own gets none from ConPTY. It is a socket inside the
      window now, and it speaks ECHO, window size and terminal type, so a
      password stays hidden and full-screen programs fit.
      **`--ctl` answered into a dialog** that a script never sees. It prints,
      and returns 1 on an error; one silent client no longer blocks the rest.
      A command sent to several hosts keeps each result on screen.
      **Also:** `host:port` works wherever a host is typed, a port forward
      that ends says why, SFTP and port forwards are found by the palette's
      search, letters that no key carries (touch keyboard, dictation, input
      methods) reach the palette and the settings search, and a picture keeps its shape instead of filling whole rows.
      **Worked as it was:** passwords, keys, new and changed host keys, vim
      and Arabic over SSH, forwards both ways, all three picture protocols in
      cmd and over SSH, typing to all panes, JSON and Lua plugins, and both
      exports.
      **Not proven:** a server across a real network, and Ctrl+C over telnet: the test server hung up on it, with any client.
      **Limits.** iTerm2 pictures
      are PNG only. A picture does not push the cursor down (see Inline
      images).
- [x] **A password for SFTP and port forwards** — they had no terminal to ask
      in, so they took keys only, and a server ssh did not know yet was an
      error. Now ssh asks through a card (`askpass.rs`).
      **How.** ssh starts `bayan.exe` as its askpass helper. The helper hands
      the question to the window over a named pipe only this user may open,
      with a key made for that one connection and dead when it ends. The
      answer goes to ssh on the helper's output: not on a command line, not in
      an environment variable, not on disk. Every step in the SFTP browser is
      a login of its own, so the browser keeps the answer to that exact
      question and overwrites it with zeros when it closes. A wrong one is
      forgotten. A forward keeps nothing.
      **A new server** shows its fingerprint and asks once. **A changed host
      key is still an error**: ssh refuses it before it asks anything, so there
      is no yes to press.
      **What a hostile server can do.** Its text is marked as the server's,
      cleaned of control and direction characters, and cut. The card names the
      server that asks, which behind a jump host is not always the one that was
      opened. Keys on their way to the terminal when the card comes up do not
      answer it. Time spent at the card is not counted as a slow connection.
      **Proven live**, on a hosted Windows machine: a new server, a wrong and
      then a right password, a pasted one, 40 seconds of thinking, Esc, two
      forwards asking one after the other, and Windows' own OpenSSH server by
      password and by key (a group rule had kept the test account out before).
      The window's memory held the password once while the browser was open and
      not at all after it closed; no command line and no file ever held it. A
      changed key offered nothing to accept.
      **The live round found** the fingerprint running out of the card, the one
      thing there is to compare: it has its own row now, and a card squeezes a
      row that is too long. It also showed that the reason of a failed SFTP step
      was drawn under the palette it was about, and that for a
      changed key it read `@@@@@@`, the frame ssh draws around its warning.
      **A code review found** what the first live round could not: Esc made ssh
      send empty passwords, which a server counts as failed logins, so Esc now
      ends the connection. A card that went away mid-word let the next one, or
      the terminal, have the rest of the password. A folder that may not be read
      made the browser forget a right password. ssh's 15 second limit ran while
      a jump host's card was up. An input method showed what was typed.
      **A review of the whole browser and the last live round found** faults
      older than the card. A host with a port could not be browsed: `-p` is the
      port to ssh and something else to sftp, where it is `-P`. A folder that
      may not be read was shown as an empty one, because sftp.exe ends well
      after `ls` is refused. An upload could replace a link, or a file whose
      folder had not been listed, and a download a file that took its name
      while it ran. And 255 programs that opened the control pipe and said
      nothing ended it until Bayan was started again: one now has 5 seconds.
      **A second review, before any release,** made three things stricter. The
      card listens only after a pause counted from when it is drawn, not from
      when the question arrived. An ssh client older than 8.5 does not mark a
      server's own words, so there every question counts as the server's and no
      answer is kept. And a forward that is stopped is gone before its question
      is closed, so no empty password is sent.
      **Limits.** With such an old client every SFTP step asks again.

- [x] **Coloured blanks after Arabic text had cracks in them.** On a shaped
      row the cells past the text got a rounded place and a rounded width, so
      where a cell is not a whole number of pixels, a one-pixel line of the
      pane's colour showed between two cells of the same background. Both edges
      are rounded now, as on the plain grid, and selection there uses the same
      boxes. Counted on one screen of Arabic with a coloured block, at 150 %:
      299 broken pixels before, none after. Found by a script that waited for
      a colour and had one of the cracks under its probe.

- [x] **Plain text is read about a fifth faster.** With a full scrollback every
      new line reuses the oldest one, which has to be read back from main
      memory to be emptied. A sampler put 60 % of the reading time there. The
      line due two scrolls later is now asked for ahead of time.
      In a window with 10,000 lines of scrollback, six rounds each by turns:
      plain text 151 to 187 MB/s (medians). Coloured text, Arabic, typing
      and idle memory did not move.
      **Tried and dropped:** emptying a line with one bulk fill was a little
      slower, and storing each line in its small form as it leaves the screen
      more than halved the speed of plain text.

- [x] **Chinese, Korean, emoji and table lines are read faster.** A run of
      such characters goes into the grid at once, as plain text already did,
      and an emoji is compared with the one before it only where the two can
      join. Parser and grid alone, MB/s: emoji 68 to 118, Chinese 173 to 239,
      table lines 234 to 317, Korean 121 to 148. Each character of the first
      two Unicode planes leaves the same cells in a run as it does alone.

## SSH tabs and the session multiplexer

An SSH tab runs the Windows OpenSSH client, `GetSystemDirectoryW()\OpenSSH\ssh.exe`,
in a new ConPTY tab. A copy on `PATH`, beside `bayan.exe`, or named by an
environment variable is never used, including when Bayan is elevated. The
command palette row «فتح SSH» lists hosts from `ssh_hosts` in
`config.json` and from `Host` lines in `~/.ssh/config`. Wildcard patterns
(`*`, `?`) and `Match` blocks are not destinations. The host is the tab
title. A host that starts with `-` is rejected, and `--` is placed before
the destination so the host cannot become an ssh option. Bayan does not
store a password; authentication stays with the ssh agent and keys.

```json
{ "ssh_hosts": ["example.com", "me@bastion.example"] }
```

`Include` directives inside the ssh config are not followed. An IPv6
literal is not a palette token; give it a `Host` alias and Bayan will pass
that alias to `ssh.exe`.

The palette's «هوية SSH» row, and the same row in the SSH and right-click
menus, lists the key pairs in `~/.ssh` — a private key with a `.pub`
sibling — plus a Default row that clears the choice. The selected key is
passed as `ssh -i <path>` before `-p` and `--`; it stays in effect for the
session until changed and is not written to `config.json` or
`session.json`. Bayan reads no key material: only the path reaches
`ssh.exe`. Keys without a `.pub` sibling are not listed, and a spaced path
is quoted in the displayed command line and passed as one argv element.
When no key pairs are found the picker still opens with the Default row and
a «لا أزواج مفاتيح في ~/.ssh» hint; a chosen key that goes missing is
refused with a card before `ssh.exe` starts.

The multiplexer is off unless config says so:

```json
{ "mux": { "enabled": true } }
```

With it on, «فتح SSH» asks a per-user server (`bayan --mux-server`) to own
the ConPTY. The window talks to that process over a named pipe. The pipe's
DACL allows only the current user's SID, the first instance is created with
`FILE_FLAG_FIRST_PIPE_INSTANCE`, and the mode includes
`PIPE_REJECT_REMOTE_CLIENTS`. The client opens the pipe with identification
QoS and accepts it only when the owner and the server process are that same
SID, so another account cannot sit on the name and read keystrokes. Both
ends are opened with `FILE_FLAG_OVERLAPPED`. The first version used
synchronous handles, with one thread reading each end while another wrote
it; Windows serializes I/O on a synchronous handle, so a write waits for
the read already pending and the first `Spawn` would never have left the
window. It passed CI because no test sent a frame through a real pipe;
one does now, in both directions, with both reads parked first. The
server writes each window's frames on that window's own thread from a
queue of 1024, so a window that stops reading cannot stall the others;
when its queue fills it is disconnected and its sessions stay in the
server, detached. An
elevated window does not start the server and does not connect: the pipe
name is only the user SID, and a normal process of that user must not be
able to ask an admin server to spawn a program. Several windows can connect
at once; each gets its own pipe instance. «فصل الجلسة» drops the tab and
leaves the session running in the server. «إعادة الاتصال» lists those
sessions and opens one again. The live replay is capped at 256 KiB, starts
on a UTF-8 and escape-sequence boundary, and device queries (`CSI 6n`,
`CSI c`, OSC `?`) are removed so they are not answered into the live
session. A session whose shell has exited restores from a bounded 4 MiB
disk ring (`~/.bayan/mux/<id>.log`), replayed through the same boundary and
query strip. «إنهاء الجلسة» kills one. Closing the window kills sessions
that are still attached and leaves the server running while any detached
session remains. The server process exits when the last session ends, and a
child exit keeps the process's status code.

A shell Bayan started itself (PowerShell, cmd, WSL) stays in the window
process, so the existing prompt injection is unchanged. Moving that ConPTY
into the server with `DuplicateHandle` is not done. The disk ring above
restores a mux session's recent output; full grid persistence for in-window
shells is still a separate item.

## Settings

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
GUI launcher), WSL bash and zsh, and cmd. `bash -c` and `bash script.sh`
are not injected. An unknown program — fish, nushell, dash, `sh`, a
Windows `zsh.exe` — is never injected, even when the key is on. Bash is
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
marks for `A` and `B` only. cmd has no hook that runs when a command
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

### Search, export, and session identity

`Ctrl+F` searches literal text. `Ctrl+Shift+F` opens regular-expression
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

### Full screen, clear, reset, new window, duplicate tab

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

Assign persistent colors by exact tab name (Ctrl+Shift+R renames a tab),
SSH title, or folder title in config.json:

```json
{
  "session_colors": { "production": "#fb1153", "staging": "#22aa44" },
  "osc52_read": false
}
```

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

## Inline images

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

**The image never moves the cursor.** The first build reserved the image's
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


## Lua config and executable plugins

`~/.bayan/config.lua`, next to `config.json`, is optional. Bayan runs it
only after the confirm card has approved that file's SHA-256. The script
receives the JSON config as the global `config` and may change it or
return a table; either way the result is merged over the JSON. On a
syntax or runtime error Bayan logs `~/.bayan/lua.log`, shows the message,
and keeps the JSON. The three keys `lua_approvals`, `lua_plugins`, and
`lua_plugins_dir` stay as they are in config.json.

Executable plugins are `<name>.lua` files in the directory
`lua_plugins_dir` names (absolute, or relative to the config directory).
Nothing in that directory runs until `lua_plugins` lists the stem, and
each file still needs its own hash on the confirm card. A changed file
is a new hash. There is no default directory and no default allowlist.

```json
{
  "lua_plugins_dir": "plugins",
  "lua_plugins": [ { "name": "hello", "spawn": false } ]
}
```

The plugin API is `bayan.bind(chord, fn)`, `bayan.on(event, fn)`, and
`bayan.send(text)`. `bayan.spawn(program, args)` exists only when that
entry's `spawn` is true, and `config.lua` never has it. `send` waits on
the same confirm card as a JSON plugin action. Events are `tab-opened`,
`title-changed`, `bell`, and `osc7-cwd`. Opening a tab dispatches
`tab-opened`. Bytes from the pane — escape sequences, OSC, hyperlinks,
bells, program output — do not enter Lua. One event accepts 32 handlers.
Every handler of one dispatch shares a single deadline.

The sandbox is Lua 5.4 via mlua, with `string`, `table`, `math`, and
`utf8` only. `io`, `os`, `debug`, and `package` are absent. `require`,
`loadfile`, `dofile`, and `string.dump` are removed, and `load` accepts
text chunks only. A metatable with `__gc` is rejected, because Lua 5.4
runs finalizers with the instruction hook switched off. `__close` is
rejected for the same reason: when the budget aborts a call, mlua clears
the Lua stack from inside the hook, and that runs the `__close` of every
to-be-closed slot in the running function with the hook off. The first
fix refused any chunk whose bytecode contained `OP_TBC`, the instruction
behind `<close>`. It missed the fourth value of a generic `for`, which is
to-be-closed with no `OP_TBC` at all: `for _ in f, nil, nil, obj do while
true do end end` with a spinning `obj.__close` had not returned after 20 s
against a 100 ms deadline. The scanner is gone. `setmetatable` now gives
the object a private snapshot of the metatable, so a script never holds a
live one and cannot add `__close` after the check, and `getmetatable("")`
returns `false` so the shared string metatable is out of reach too. With
no value able to carry `__close`, `<close>` and the `for` closing value
have nothing to run; a script that tries gets Lua's own "non-closable
value" error. The cost is that a metamethod assigned after `setmetatable`
is not seen until `setmetatable` is called again. Methods reached through
`__index` stay live. The hook also
cannot interrupt one C call, so `string.find`, `match`, `gmatch`, and
`gsub` first bound the matcher's worst case for that subject and pattern
(start positions times the ways the subject splits among the `*` `+` `-`
`?` items, times the pattern length, with `%b` and back-references
rescanning) and refuse a call over 10^7 steps. The first fix here capped
subject and pattern length and counted `.-` chains; `("a"):rep(1000)
:find("a*a*a*b")` passed all three and had not returned after 60 s. Measured in
a debug build, the costliest admitted calls take about 5 ms. These calls,
`string.rep`, and `table.move` also check the deadline themselves, since
a loop body calling one is only a few instructions and the hook runs every
thousand. `string.rep` refuses a result over 1 MiB and answers an empty
one directly: `string.rep("", math.maxinteger)` copies zero bytes 2^63
times, so the memory limit never stops it. `table.move` refuses more than
2^20 elements, because moving nils allocates nothing either. config.lua's
tables become JSON by Rust recursion outside the hook, so a table that
contains itself, nesting past 32 levels, or more than 100,000 values in
all is a config.lua error instead of a stack overflow on every launch.
Each call into Lua gets its
own instruction budget and its own short deadline, so one callback cannot
spend the next one's time. A loop is still cut off. Strings are UTF-8;
Arabic round-trips.

`bayan.spawn` returns `""` immediately. Stdout is discarded, and the
process is killed after two seconds, so it is not a way to open an
editor. At most four of these processes run at once. On Windows the
process is created suspended (`CREATE_SUSPENDED | CREATE_NO_WINDOW`),
placed in a job, and only then resumed, so it cannot outlive the job.
The values `config.lua` changes are not written back to `config.json`,
and editing a shortcut writes only that one action. A script longer than
the card shows its size and hash first. Enter reveals the rest, the card
scrolls, and a second Enter can approve only after a short pause and
only once the last row has been on screen.

An elevated token does not run any of it. That is `--elevated` after the
UAC prompt and Explorer's Run as administrator: the process token, not a
flag Bayan has to be the one to set. `config.lua`, executable plugins, and
the declarative JSON plugins are left unread. The window keeps the plain
JSON settings. When a `config.lua` or a plugin is actually present, the
window shows «سكربتات لوا والإضافات متوقفة لأن النافذة تعمل كمسؤول.»

## BiDi controls and the current directory

Bayan's language-agnostic BiDi test corpus ([`tests/fixtures/bidi_cases.json`](tests/fixtures/bidi_cases.json))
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

## Build

The Windows suite is 915 tests, 7 ignored by the default run (908
executed). CI on `e63bb89` printed `running 915 tests` and
`test result: ok. 908 passed; 0 failed; 7 ignored`. Counts inside a
milestone are what that change proved, not this total.

### Live smoke harness

`perf-gate gui-smoke` (tools/perf-gate) turns the one-off live captures this
README records into re-runnable pixel assertions, locally and on CI
(`gui smoke` job). It
launches a `--features dev-hooks` release in a fresh profile (deterministic
config, fixed 1000×700 window), drives it with the existing `BAYAN_*` hooks
or a real click, captures the PID-owned HWND with a DPI-aware `PrintWindow`,
asserts pixels, and stops only the process it started. The user's `~/.bayan`
is never read or written.

Run it against a dev-hooks release:

```
cargo build --locked --release --features dev-hooks
cargo build --locked --manifest-path tools/perf-gate/Cargo.toml
tools/perf-gate/target/debug/perf-gate.exe gui-smoke --binary target/release/bayan.exe
```

The scenarios pass, each proven non-vacuous (a wrong-expectation variant
fails): `selftest-red` (the capture path sees real pixels), `arabic-connected`
(shaped Arabic ink vs a spaces feed), `rtl-flush-right` (RTL paragraph flush
right), `cyrillic-ltr` (Cyrillic stays left — universality), `tui-border-columns`
and `cjk-columns` (Arabic / CJK fields keep the closing border on its grid
column, PR #100's measurement automated), `context-menu` (a second real
right-click, two seconds after the first, opens the menu),
`right-click-paste` (one pastes),
`paste-card-click` (a real click on the card's first button sends it), `palette`, `guard-card`, `settings-english` (overlay ink over
a quiet grid). Scenarios are isolated: the driver resets scenario functions
and clears every `BAYAN_*` hook per scenario, so one cannot leak into the next.
A failed scenario keeps its PNG; on CI the captures upload as artifacts.

Atlas and probe fixes (2026-11-13): resetting a full glyph atlas reserves
page 0's white texel again and reuses every cleared page. GPU sync copies
only changed pages, except when texture growth requires restoring them all;
an atlas upload forces a present even when the quad geometry is identical.
Shell/theme probes accept at most 1 MiB of stdout and share one deadline
for process exit and pipe drain. On Windows they enter a kill-on-close job
before running, so a descendant holding stdout cannot survive a timed-out
probe. Lua-spawn supervision keeps its existing behavior and shares that
same low-level job implementation.

Seven regression tests cover these cases, including real Windows child
processes. `BAYAN_ATLAS_RESET=1` in a debug build (or a release built with
`dev-hooks`) forces the allocator through its page cap for a live GUI check.
The checked window retained Arabic, colored backgrounds, selection/copy,
font/theme switching and config hot reload after these resets.

A minimized, quake-hidden, or occluded window does not paint. PTY output is
still read, and bells, toasts, and the tab attention dot are still recorded;
the frame is drawn once when the window is shown again, and cursor blink
resumes from that frame. While the window is up, a busy background tab keeps
the 600ms tab-bar dot and does not repaint its own grid on every read. The
decision is `gate_paint` / `plan_idle` / `minimized_now` (eight unit tests).
Nothing visible means `ControlFlow::Wait`, not a timer.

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
`--help` and `--version` print and exit. An unknown argument is an error.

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

```
cargo run --release
```

Requires Rust (MSVC toolchain on Windows). The Amiri font (SIL OFL, see
`fonts/OFL.txt`) is bundled so connected Arabic works from a fresh clone,
Kawkab Mono so a monospaced Arabic font is always on offer, and Symbols Nerd
Font and the Noto flags so icons and country flags show without installing any.
The terminal fonts in `fonts/terminal` are bundled too; their licences are in
`fonts/LICENSES-terminal-fonts.txt`.

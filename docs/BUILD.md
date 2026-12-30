# Building Bayan

```
cargo run --release
```

Requires Rust (MSVC toolchain on Windows). The Amiri font (SIL OFL, see
`fonts/OFL.txt`) is bundled so connected Arabic works from a fresh clone,
Kawkab Mono so a monospaced Arabic font is always on offer, and Symbols Nerd
Font and the Noto flags so icons and country flags show without installing any.
The terminal fonts in `fonts/terminal` are bundled too; their licences are in
`fonts/LICENSES-terminal-fonts.txt`.

Bayan builds for Windows. `CLAUDE.md` has the rules the code keeps, the
measuring commands and every debug hook. The [project log](HISTORY.md) has
what each change proved.

## Live smoke harness

`perf-gate gui-smoke` (tools/perf-gate) turns the one-off live captures the
[project log](HISTORY.md) records into re-runnable pixel assertions, locally and on CI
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

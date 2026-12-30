# Conformance tests

How Bayan's reader and engine are checked against what control sequences are
supposed to do.

## What runs

| Where | What |
|---|---|
| `src/vt_rules.rs`, every platform | One line per rule for what this project changed or relies on: margins, origin mode, saved cursor, soft reset, reported settings |
| `src/reader_fuzz.rs`, every platform | Made-up output. Where a read ends never changes the screen or the answers, and nothing panics |
| `cargo test --lib -p alacritty_terminal -p vte`, CI | The vendored engine's own tests, which `cargo test` in this folder does not run |
| `fuzz/`, by hand | The same bytes to the engine in long reads and one at a time, with resizes and the history packed: the two must agree |
| `scripts/conformance.sh`, the `conformance` CI job, Linux | [esctest2](https://github.com/ThomasDickey/esctest2), about 600 tests, at a fixed commit |

esctest2 is under the GPL. It is fetched and run, and no part of it is in this
repository. `tests/conformance/esctest-known.txt` holds only the names of the
tests that fail today. A failure outside that list fails the job. When a test
starts to pass the script says so: take its name off, or run the script with
`--write`.

`src/vt_host.rs` is the host behind it: a program on a pty, its output through
the same `process_chunk` as a pane, and the answers sent back. It answers one
question for the suite that Bayan refuses in the product, `DECRQCRA`, which
reads the screen.

By hand, the same host runs any program:

```
BAYAN_VT_HOST=vttest cargo test --bin bayan -- --ignored --exact \
    term::vt_host::host_a_program --nocapture
```

Lines on its input drive it: `k <hex>` presses keys, `r <cols> <rows>` resizes,
`d` prints the screen as JSON.

The fuzzer needs a nightly toolchain and `cargo install cargo-fuzz`:

```
cargo +nightly fuzz run engine -- -dict=fuzz/engine.dict -max_len=2048 -max_total_time=600
```

## What this does not cover

- Drawing. The host has no window.
- One known difference by where a read ends: a folder reported between `?2026h`
  and `?1049h` is taken when they come in separate reads, and refused in one.
- Windows' console host. With the bundled one a program's sequences reach the
  engine as they were written, so what is tested here is what a pane does. That
  host keeps a screen of its own beside it: on 2026-12-30 the two were compared
  on GitHub's Windows machine over 507 short outputs, and the rules in
  `src/vt_rules.rs` about edits at the edge and wide characters come from that.
  With the one inside Windows (an administrator window, or when the bundled one
  is refused) that host interprets them first and sends Bayan the result.

## What fails, by kind

- Left and right margins (`?69`, DECSLRM), and every test that sets them.
- Rectangles: DECCRA, DECFRA, DECERA, DECCARA, DECRARA, DECSERA.
- Columns inserted or deleted, and DECBI and DECFI.
- Protected cells: DECSCA. DECSED and DECSEL erase every cell.
- Going back over a wrapped line with backspace (`?45`).
- `?47`, `?1047` and `?1048`. Bayan follows them for the direction of text and
  the engine switches screens for `?1049` alone.
- The colour tests, because the host has no palette to ask.
- Window reports and moves, and other questions about printers and locators.

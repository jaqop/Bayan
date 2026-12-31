# perf/baseline.json

What the `perf` CI job compares against. Figures are from GitHub's hosted
`windows-latest` runner, not the author's machine.

| Probe | Baseline | From |
|---|---|---|
| throughput ascii | 78% of vte | 77, 78, 77 (three runs on 7803919 + the gate, 2026-11-13) |
| throughput sgr | 42% of vte | 42, 42, 41 (best of three per job, raised 2026-11-26; see below) |
| throughput arabic | 76% of vte | 76, 71, 81 (best of three per job, raised 2026-11-26; see below) |
| scrollback 10000 | 32.7 MB | 32.7, 32.7, 32.7 (three runs on 7803919 + the gate, 2026-11-13) |
| scrollback 100000 | 302.0 MB | 301.9, 302.0, 302.0 (three runs on 7803919 + the gate, 2026-11-13) |

The SGR share is 42% here and 51% on the author's machine: the ratio is
steady on one machine, not the same number on every machine. If GitHub
moves the runner to different hardware and a ratio shifts with no code
change, re-measure and update this file in a pull request of its own.

Raise a figure when a change improves it by more than the tolerance; the
job prints a note when that happens.

The sgr and arabic figures were raised on 2026-11-26 from three hosted
jobs: 44563757376 and 44565454669 (2026-11-19) and 45892354616
(2026-11-26), the first and last on 2658507. Each figure is the best of
the job's three runs; the baseline is the median of the three jobs.
Arabic is the noisy corpus: its best-of-three read 71 to 81 while the
reader rate held at 110 to 122 MB/s and the vte-alone denominator moved,
so the median keeps the gain without failing a quiet job.

On 2026-11-27 the throughput tolerance widened from 10% to 15%
(`tolerances.throughput`); the baselines themselves are unchanged and
still record the 2026-11-26 gains. PR #100's perf gate failed four of
five attempts with no code cause: that day's hosted runners ran about
25% slower across the board — the vte-alone denominator included — and
the best-of-three shares read sgr 37 to 40% and arabic 68 to 71%,
straddling the old floors of 37.8% and 68.4%. The share cancels most of
a runner's speed, but not all of it: both the reader and vte-alone fell
about a quarter, yet sgr read 41% on the calibration runner and 37% on
the slow one. The 15% band
(sgr 35.7%, arabic 64.6%, ascii 66.3%) covers the observed runner spread
and still fails a real regression over 15%. This is the same reasoning
that gives startup and latency their wide bands: a metric that scales
with the machine gets a band wide enough for the machines.

## Startup

Fastest of five starts, three jobs on `main` (6e3742c + the gate), same code:

| Job | vte alone, plain | gpu ready | first frame | renderer ready | first frame / gpu ready |
|---|---|---|---|---|---|
| 1 | 141 MB/s | 73.3 ms | 80.0 ms | 100.7 ms | 1.09 |
| 2 | 85 MB/s | 92.1 ms | 100.2 ms | 132.4 ms | 1.09 |
| 3 | 77 MB/s | 131.2 ms | 140.7 ms | 200.7 ms | 1.07 |

Hosted runners are not one machine: the same code took 80 ms on one and
141 ms on another. A first version of this gate allowed 50% over job 2's
figures and job 3 came within 7% of failing it with no change at all. So:

- **`startup`** (milliseconds) is a backstop. The baseline is the slowest
  job seen and the limit is 100% over it: above 280 ms to the first frame
  or 400 ms to a ready renderer fails. It catches hundreds of
  milliseconds, such as the font scan moving in front of the first frame.
- **`startup_ratio`** is `first frame presented` over `gpu ready` within
  one start, at 15%. Most of the time to the first frame is WARP coming
  up, which scales with the machine, so the ratio held at 1.07 to 1.09 on
  all three. Above 1.24 fails: roughly 10 to 20 ms of new work between the
  GPU being ready and the first frame.

Not caught: new work before `gpu ready` that is smaller than the backstop,
and anything after the first frame short of 400 ms. `renderer ready` minus
`first frame` read 21, 32 and 60 ms on the three jobs, too loose to gate.

Since M53 the window does not open the GPU at startup, and the mark is
`screen ready`: the software swapchain exists. The table above is the older
`gpu ready`.

**The ratio's baseline is 1.22 since 2026-12-30**, limit 1.40. It had stayed at
1.08, which belongs to `gpu ready`: M53 made the first part of the start
shorter, so the same work after it is a larger share, and 3ba9471 read 1.238 and
1.244 in two jobs, a pass and a failure on one tree. Seven hosted jobs since M53:

| Commit | First frame | Ratio |
|---|---|---|
| f8cca7f (M53) | 56.9 ms | 1.221 |
| 20ca04c (M53) | 81.4 ms | 1.18 |
| 46da6f8 | 81.4 ms | 1.176 |
| 8fecbed | 73.2 ms | 1.21 |
| 71eaaf7 | 61.4 ms | 1.216 |
| 3ba9471 | 63.0 ms | 1.238 |
| 3ba9471 | 59.2 ms | 1.244 |

From `screen ready` to the first frame that is 10 to 13 ms in every one of
them. The limit leaves room for about 8 to 16 ms of new work there, no more than
the old one did.

The first start of each job is cold and is not what the gate reads: up to
617 ms to the first frame and 3.9 s to a ready renderer. A hosted runner
has no GPU; the window opens on WARP.

The SGR throughput share read 35 to 42% across hosted jobs, the widest of
the three corpora. Its floor is 35.7% at the 15% throughput tolerance.

## Validation and local runs

The CLI requires every metric group and the expected corpus/history keys.
Baseline and measured values must be finite and positive; tolerances must be
finite and nonnegative. Each startup run must have a positive GPU mark,
then the first frame and renderer-ready mark in chronological order. A missing
or malformed policy/log fails instead of silently turning the gate green.

`perf-gate startup` (tools/perf-gate) waits for all three marks, uses a fresh
home and temporary directory for each run, and stops only the process it
launched. It uses `cmd.exe /d /q` to avoid executing a user's AutoRun. It does
not kill other Bayan windows or remove the user's profile log. The same
subcommand runs locally and on CI. Run it against a release build with
`--features dev-hooks`.

A run that misses its deadline is logged as a stalled start and skipped, not
fatal: a cold start on a loaded hosted runner can outlast 30 s with no code
change (PR #100's job, 2026-11-27). The script still fails closed when fewer
than `-MinRuns` (default 3 of 5) runs produce all marks, or when Bayan exits
early. The gate reads the fastest complete start as before; a stalled start
carries no marks and no `--- startup run` block.

The hosted baseline is retained. Local hardware measurements are evidence,
not a reason to relax hosted-runner thresholds. The startup ratio/backstops
remain a wide net, not a universal 10% cold-start limit.

## Latency, idle memory, idle redraw

Same `bayan.exe` as the startup step (`cargo build --locked --release
--features dev-hooks`). No second full build.

| Probe | What it measures | Gate |
|---|---|---|
| `latency key->frame p95` | 50 keys via `BAYAN_TAP` (`a`, Backspace, 150 ms apart) through `type_key`. Not `BAYAN_TYPE` (that writes the PTY and skips `key_sent`) and not SendInput. A loaded runner can stretch one echo past the 150 ms gap, so `key_sent` keeps the earlier key and n lands under 40 (PR #100's job read n=38, 2026-11-27); the script then runs the whole tap once more and reports the attempt with more samples. Only that attempt's PROBE lines reach the log. | n < 40 fails. Lower is better. Tolerance is 100% over the slowest hosted p95, the same shape as startup, because WARP + ConPTY + cmd echo move together. |
| `latency render` | per sample, key->frame minus key->pty-output. Printed so the spread is on the job log. | Not required. Add it with a tighter tolerance only when three hosted runs show it is stable. |
| `idle_memory private` | `Get-Process` `PrivateMemorySize64` of the Bayan process, one quiet `cmd /d /q` tab, 5 s after the prompt settles. Working set is printed and not gated. cmd and ConPTY are not included. | Lower is better. Median of three hosted runs. 10% when the spread is narrow; wider when it is not, and the spread is recorded here. |
| `idle_redraw visible` | blink off (`cursor_blink: false`), one quiet tab, 5 s. | presents and redraws must both be 0. |
| `idle_redraw minimized` | `BAYAN_IDLE_BUSY=1` keeps a background tab busy; the script calls `ShowWindow(SW_MINIMIZE)`. | **Report-only.** `MINIMIZED_REDRAW_REQUIRED` in `tools/perf-gate/src/lib.rs` is the one-line switch. A missing or malformed line still fails. Non-zero counts do not, until that flag is true. The 600 ms busy-dot pulse and wakeup/title/bell redraws while minimized are stopped by a separate change; this probe is ready for that change. |
| `idle_redraw tabs10` | `BAYAN_TABS=10`: ten `cmd /d /q` tabs, the first active. Same 5 s window once the counters settle. | presents and redraws must both be 0. Required. |
| `tabs_memory private 10 tabs` | private MB of that ten-tab window after the 5 s. | Lower is better, 10%. |
| `cat_time 16 MB seconds` | `type` of a 16,000,000-byte ASCII file (200k lines) in the `Command Prompt` profile (`-p`), typed by `BAYAN_TYPE` with `& exit`; the script reads the file once first so an on-access scan is not timed. From `first pty output` (cmd's prompt, so cmd start-up is included) to the later of cmd's exit and the last change in the frame counters, once both are 2 s past. Scrollbar autohide is off so its delayed hide frame is not counted. Fails if private memory rises less than 16 MB (the file never reached the scrollback). | Lower is better. 100%, a backstop like startup. |
| `cat_memory 16 MB peak private` | peak private MB during that cat, sampled every 100 ms. | Lower is better, 10%. |

`BAYAN_FRAME_COUNTERS=1` (with `BAYAN_PROFILE`) writes
`%TEMP%\bayan_frame_counters.txt` as `redraws=N presents=M` on each
increment, replaced with `MoveFileExW` so a reader does not see a torn
line. Redraws count at `redraw()` entry. Presents count only after
`gpu.render` returns true (an occluded swapchain does not). The latency
probe does not set `BAYAN_FRAME_COUNTERS`, so that file replace is not on
the key->frame path.

Three complete `windows-latest` runs of the same probe code (runs
43519776309, 43520662670, 43520674052), 2026-11-13:

| Run | key->frame p50 | p95 | n | render p50 | render p95 | private MB | working set MB | visible p/r | minimized p/r |
|---|---|---|---|---|---|---|---|---|---|
| 43519776309 | 126.4 | 149.3 | 46 | 111.2 | 132.4 | 291.1 | 124.8 | 0/0 | 0/733 |
| 43520662670 | 128.5 | 154.7 | 46 | 111.2 | 141.9 | 291.4 | 125.1 | 0/0 | 0/643 |
| 43520674052 | 102.0 | 127.0 | 46 | 88.2 | 107.4 | 291.3 | 124.9 | 0/0 | 0/822 |

- **Latency.** Slowest p95 is 154.7 ms. The baseline is 155 ms and the
  tolerance is 100%, so the job fails above 310 ms. The same binary, on
  three earlier runs whose idle step did not start, read p95 134.5, 140.6
  and 179.1. 179 is inside the 310 ms band. A tighter band would fail a
  quiet runner change.
- **Render gap** (key->frame minus key->pty-output), p95: 132.4, 141.9,
  107.4 on the three runs, and 120.8, 129.8, 151.7 on the earlier ones.
  That is the same kind of spread as key->frame, not a stable remainder,
  so it is printed and not gated.
- **Idle memory.** Private MB 291.1, 291.4, 291.3. Median 291.3. The
  spread is 0.3 MB, so the tolerance stays 10% (fail above 320.4 MB).
  Working set was 124.8, 125.1, 124.9 and is not gated.
- **Visible redraw** was 0 presents and 0 redraws on all three.
- **Minimized redraw** was 0 presents (the swapchain is occluded) and
  733, 643, and 822 redraws. Report-only until `MINIMIZED_REDRAW_REQUIRED`.
  A 600 ms pulse would be about eight entries in five seconds. The count
  is ~150/s because `about_to_wait` calls `request_redraw` on every wait
  while a background tab is busy, and that redraw wakes the loop again,
  minimized or not. The confirmation run read 846 redraws in the same
  window.

### Ten tabs and a large cat

The cat waits for cmd, not for the pane. On inbox ConPTY a child's exit
leaves conhost running and the output pipe open, so the reader never sees
EOF and the pane stays (the same on e63bb89, before this probe). The
script waits for Bayan's child `cmd.exe` to exit, then for the frame
counters to hold still.

The first version ended at 3 s with no frame and was wrong twice over.
The frame counters can hold still for seconds while a flood is still
arriving, and on the hosted runner the first open of the fresh file was
held up long enough that the loop ended before any output (private
memory rose 1.9 to 3.6 MB on three runs; the same `type` outside Bayan
read all 200,000 lines). Installing the pinned OpenConsole pair did not
change that, so the console host was not the cause. Locally the same
loop read 5.08 s, 2.24 s and 0.02 s on the same binary.

The second version (`-- cmd.exe /d /c type`) still read +0.2 MB on the
runner, with no `cmd.exe` child at all. The runner's `runneradmin` token
is elevated, and an elevated Bayan drops a `--` command by design
(`main.rs`, `command: if elevated { None }`) and opens its elevated
default shell. So the cat opens the cmd profile with `-p`, which an
elevated launch accepts, and types the command. The same holds for the
other probes' `-- cmd.exe /d /q`: on the runner the quiet window, ten
tabs, latency and startup run the elevated default shell, not cmd, and
their baselines are what that shell measured.

The author's machine, 2026-11-15, release + dev-hooks, rustc 1.100: one
quiet tab 393.6 MB private; ten tabs 420.2 MB (+27 MB for nine more
tabs), 0/0 redraws. The cat as `cmd /c`, three runs: 6.68, 6.44, 6.37 s,
peak private 428.6 to 431.4 MB; as the typed cmd profile: 8.51, 7.17,
8.96 s, peak 428.9 to 429.3 MB.

First hosted run (43694739816 on b7dceeb): one quiet tab 291.2 MB, ten
tabs 313.8 MB (+22.6 MB), 0/0 redraws; two later runs read 314.2 and
313.9. `tabs_memory` is 313.8. The minimized window read 0 presents
and 0 redraws on those runs.

The typed cmd-profile cat, first hosted run (43714995789 on e87874a):
64.11 s, peak private 597.5 MB. Those are `cat_time` and `cat_memory`;
one run, not yet the median of three. 64 s is about eight times the
author's machine (7.17 to 8.96 s) on the same code, and the runner grew
about 300 MB during the cat where the author's machine grows 30 to 50 MB
(roughly the 10k-line scrollback).

What it is not, measured on the author's machine on 2026-11-15 (cat only,
same release + dev-hooks binary):

| Run | cmd exit | last frame | redraws/presents | private start → peak |
|---|---|---|---|---|
| hardware adapter, 4 cores | 7.53 s | 7.76 s | 9/6 | 397 → 428 MB |
| WARP (`force_fallback_adapter`, `d3d10warp.dll` loaded), 4 cores | 8.00 s | 8.12 s | 9/6 | 340 → 391 MB |
| WARP, 2 cores | | 13.20 s | | peak 385 MB |
| WARP, 4 cores, a UIA client reading the tree | 8.06 s | 8.39 s | 12/9 | 341 → 395 MB |

Cores are a process affinity mask inherited by cmd and conhost. The
frame holds the terminal lock only while `draw_pane` lays out the pane;
the WARP rasterization in `gpu.render` runs after the lock is dropped.
So WARP, four cores, and an accessibility client do not explain 64 s.
The runner is Windows Server 2025 (`windows-2025-vs2026`, build 26100)
with the inbox console host, as is this machine (26200); the plain
`type` outside Bayan took under 4 s there. The idle step now prints a
`large cat split:` line (cmd exit, last frame, frame counts, start
memory, and whether an accessibility client asked for the tree) so the
next hosted run says which side the time is on.

Subcommands: `perf-gate latency`, `perf-gate idle` (tools/perf-gate).
`scripts/measure-latency.ps1` stays the local SendInput tool.

### 2026-12-30: the first keys on a machine are the shell's

From M53 on, key->frame p95 read 12.6, 21.4 and 51 ms in three of 15 jobs, with drawing at 1.0 to 1.5 ms p95. Before it, one job of 42 read above 10. The
limit is 20. Runs of the builds before (1e7db38) and after (3f26653), per key:

| Runs | p95 before | p95 after |
|---|---|---|
| by turns on six machines, 48 each, the machine's first run in "before" | 1.9 to 4.1 ms | 1.3 to 4.7 ms |
| the first typing after five starts, 16 fresh machines each | 1.7 to 3.8 ms | 1.4 to 3.8 ms |
| the two runs after that, 32 each | 1.8 to 3.7 ms | 1.1 to 3.9 ms |

Bayan did not get slower. What differs is the first key on a fresh machine,
which waits for the shell before a byte comes back: 41 to 57 ms before, and 342
to 969 ms after on 14 of 16, 13 of them with a second key of 7 to 85 ms. The older build
does the same (243 to 719 ms) when no start has come before it. So the likely
reason is the startup step: it stops Bayan once the renderer is ready, which M53
made sooner, and the shell is stopped before it has loaded. p95 of 50 keys
forgives two slow ones, so a third key late for any reason failed the job.

`perf-gate latency` now types 10 keys in a run it throws away, then measures.
The baseline and the limit are unchanged. Every key's time is printed, so a slow
run shows which keys were late.

### 2026-12-27: a painter for machines with no GPU

The hosted runner has no GPU, so these figures are what `src/paint.rs`
replaced. Old (7b51ebf) and new builds ran by turns inside one job, on three
kinds of runner, because the same code differs by 2x between them.

| Probe | Old | New | Baseline now |
|---|---|---|---|
| key->frame p50, runners where presenting is slow | 109 to 158 ms | 1.2 to 1.8 ms | |
| key->frame p50, runners where it is fast | 1.3 to 1.6 ms | 1.4 to 1.9 ms | |
| key->frame p95 | | 1.9 ms | 10 ms |
| idle private | 291 MB | 114.7 MB | 114.7 MB |
| ten tabs private | 314 MB | 137.5 MB | 137.5 MB |
| 16 MB cat, EPYC 9V74 | 35.0, 36.2 s | 14.8, 15.0 s | |
| 16 MB cat, EPYC 7763 | 51.4, 57.7 s | 24.9, 24.8 s | 25.1 s |
| 16 MB cat, fast-present runner | 36.9, 33.1 s | 19.2, 21.1 s | |
| cat peak private | 412 to 585 MB | 260 to 399 MB | 398.7 MB |

The new key->frame rows were read before the painter, when WARP redrew only
the changed rows; the gate's run after it read p50 1.4 and p95 1.9. The time
ends at the submit, not at the monitor. The p95 baseline is
10 ms rather than 1.9 because the 100% band around 1.9 is thinner than one
scheduling hiccup; above 20 ms still catches a return to WARP. The cat
baselines are the slowest runner's.

The first cat of a job is not comparable: the window is covered, the old build
presented 2 to 8 frames in all, and it took 12 to 35 s.

### 2026-12-30: the window opens without the GPU (M53)

One hosted run, on f8cca7f. The new baselines sit a little above what it read,
because one run says nothing about the spread between runners.

| Probe | Old baseline | f8cca7f read | Baseline now |
|---|---|---|---|
| reader, share of vte: plain / SGR / Arabic | 78 / 42 / 76 % | 99 / 68 / 101 % | 90 / 60 / 90 % |
| idle private | 114.7 MB | 31.5 MB | 40 MB |
| ten tabs private | 137.5 MB | 54.1 MB | 62 MB |
| cat peak private | 398.7 MB | 79.7 MB | 120 MB |
| first frame / screen ready | 1.08 | 1.221 | 1.22 |

The ratio went up because its divisor went down, not because the first frame
got later: the screen is ready at 46.6 ms and the frame is up at 56.9. The 15%
is now 8.5 ms of new work, inside the 10 to 20 ms this check was made to catch.

### 2026-12-31: the glyph atlas starts small, and grid rows are cached without colour

One hosted run each, main (595b043) and the change (d0173d5). The new baselines
sit a little above what it read, as before.

| Probe | Old baseline | 595b043 | d0173d5 | Baseline now |
|---|---|---|---|---|
| idle private | 40 MB | 29.8 MB | 14.7 MB | 17 MB |
| ten tabs private | 62 MB | 52.5 MB | 37.3 MB | 41 MB |
| cat peak private | 120 MB | 78.7 MB | 44.2 MB | 50 MB |

The working set of the idle window did not move (44.6 MB in both): most of the
atlas page had been promised and never touched. The two runs were on different
machines, so their times say nothing about each other: `cat` read 12.7 s before
and 20.9 s after, and the fourteen latest runs, main's among them, fall in two
groups, 10.7 to 14.7 s and 18.9 to 21.0 s.

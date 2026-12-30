# Roadmap index

**Updated:** 2026-12-05 (M43–M46 landed on `main`).

The specs under `docs/superpowers/specs/` carry the approved scope and the
owner decisions; the project log (`HISTORY.md`) records what was built and proven.
This file indexes both. It is not a second source of truth.

## Landed

| Item | Spec | Evidence |
|---|---|---|
| Inline TUI rows with Arabic keep their borders | `specs/2026-11-19-inline-tui-fields-design.md` | project log "Inline TUI borders next to Arabic" |
| Phase 2 a11y: vim count prefixes | `specs/2026-11-28-phase-2-accessibility.md` | PR #128 |
| Phase 2 a11y: magnifier caret boxes | `specs/2026-11-28-phase-2-accessibility.md` | PR #129 |
| Phase 2: output triggers (PR 1) | `specs/2026-11-28-phase-2-output-triggers.md` | PR #130 |
| Phase 2: snippets (PR 2) | `specs/2026-11-28-phase-2-snippets.md` | PR #131 |
| Phase C C1: keyboard tab reorder | `specs/2026-11-28-phase-c-tab-ux.md` | PR #121 |
| Phase 3: SSH identity picker | `specs/2026-11-28-phase-3-ssh-identity.md` | PR #132, merged `be91591` |
| Phase 3 follow-ups + power features (M41) | — | project log M41; PR #132, merged `be91591` |
| Phase C C2/C3: mouse drag-reorder, pane swap + detach | `specs/2026-11-28-phase-c-tab-ux.md` | commit `b83051c` et al.; PR #132, merged `be91591` |
| Phase 2: mux disk scrollback | `specs/2026-11-28-phase-2-mux-disk-scrollback.md` | commit `1d97319`; 4 MiB ring + dead-session restore; PR #132 |
| Workspace project search (M42) | — | project log M42; `project_search.rs` (`ignore` + `regex`, pure Rust); PR #132 + live proof `91bb49e` |
| M43: live search highlight/count, fuzzy palette, issue jump + preview | — | merge `30f07e1`; suite 1147 |
| M44: hint jump over pane links (Ctrl+Shift+Q) | — | merge `4e37857`; RTL-anchored chips; suite 1149 |
| M45: vim macros in copy mode (q / @ / @@) | — | merge `aa577d5`; bounded registers; suite 1150 |
| M46: named layouts (save / apply / delete) | — | merge `379e40e`; `layouts.rs`; suite 1153 |

## Approved / open

| Item | Spec | Next increment |
|---|---|---|
| Phase A: terminal polish | `specs/2026-11-28-phase-a-terminal-polish-design.md` | A1 ConPTY image delivery + repaint harness; A2 RTL image anchor |
| Phase B: agent TUI compatibility | `specs/2026-11-28-phase-b-agent-tui-compat.md` | Codex / OpenCode / Pi / oh-my-pi matrix |
| Phase 2 a11y: SetTextSelection | `specs/2026-11-28-phase-2-accessibility.md` | deferred until a live NVDA session is available |
| Phase 2: fish / nushell integration | `specs/2026-11-28-phase-2-fish-nu-integration.md` | approved Option A; fish first, then nu |
| Phase 3: SSH follow-ups | `specs/2026-11-28-phase-3-ssh-identity.md` | known-hosts UI (forwards, SFTP, reconnect built — M41, pending merge) |
| GUI live smoke harness | `specs/2026-11-27-gui-live-smoke-harness-design.md`, `plans/2026-11-27-gui-live-smoke-harness.md` | driver + scenarios in progress; README step pending |
| Foldable command blocks (audit item 5) | — | engine-scale: a display mask over OSC 133 blocks must stay consistent with selection, copy, search and the eviction counter (M11); needs a design pass before code |
| Floating panes (audit item 11 remainder) | — | engine-scale: an overlay pane outside the split tree touches focus, hit-testing and the frame photograph; quake mode is the existing precedent |
| Ordinary-pane scrollback persistence (audit item 13 remainder) | — | the mux 4 MiB ring (`mux::push_tail` / `read_history_tail`) is the reuse point; restore must feed saved text through the session-restore path without re-running escapes |
| tmux control mode (audit item 14) | — | engine-scale: a control-mode client over PTY/stream; scope and security surface need an approved spec first |
| Perf-gate policy | `perf/README.md` | owner decision open: median-of-runs or class-aware tolerance; hosted runners span hardware classes (PR #132 merged with the advisory FAIL) |

## Reference

- `specs/2026-11-27-audit-id-refactor-map.md` — BAYAN-xxx to refactor map,
  evidence for ordering structural work.
- `plans/2026-11-19-inline-tui-fields.md` — landed plan for the inline TUI fix.
- `perf/README.md`, `tools/perf-gate/` — CI perf gate and hosted baselines.

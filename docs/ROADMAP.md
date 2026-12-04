# Roadmap index

**Updated:** 2026-12-05.

The specs under `docs/superpowers/specs/` carry the approved scope and the
owner decisions; the README milestone log records what was built and proven.
This file indexes both. It is not a second source of truth.

## Landed

| Item | Spec | Evidence |
|---|---|---|
| Inline TUI rows with Arabic keep their borders | `specs/2026-11-19-inline-tui-fields-design.md` | README "Inline TUI borders next to Arabic" |
| Phase 2 a11y: vim count prefixes | `specs/2026-11-28-phase-2-accessibility.md` | PR #128 |
| Phase 2 a11y: magnifier caret boxes | `specs/2026-11-28-phase-2-accessibility.md` | PR #129 |
| Phase 2: output triggers (PR 1) | `specs/2026-11-28-phase-2-output-triggers.md` | PR #130 |
| Phase 2: snippets (PR 2) | `specs/2026-11-28-phase-2-snippets.md` | PR #131 |
| Phase C C1: keyboard tab reorder | `specs/2026-11-28-phase-c-tab-ux.md` | PR #121 |
| Phase 3: SSH identity picker | `specs/2026-11-28-phase-3-ssh-identity.md` | branch `feat/phase-3-ssh-identity`; pending merge |
| Phase 3 follow-ups + power features (M41) | — | README M41; branch `feat/phase-3-ssh-identity`; pending merge |

## Approved / open

| Item | Spec | Next increment |
|---|---|---|
| Phase A: terminal polish | `specs/2026-11-28-phase-a-terminal-polish-design.md` | A1 ConPTY image delivery + repaint harness; A2 RTL image anchor |
| Phase B: agent TUI compatibility | `specs/2026-11-28-phase-b-agent-tui-compat.md` | Codex / OpenCode / Pi / oh-my-pi matrix |
| Phase C: tab and pane UX | `specs/2026-11-28-phase-c-tab-ux.md` | C2 mouse drag-to-reorder; pane swap and detach |
| Phase 2 a11y: SetTextSelection | `specs/2026-11-28-phase-2-accessibility.md` | deferred until a live NVDA session is available |
| Phase 2: fish / nushell integration | `specs/2026-11-28-phase-2-fish-nu-integration.md` | approved Option A; fish first, then nu |
| Phase 2: mux disk scrollback | `specs/2026-11-28-phase-2-mux-disk-scrollback.md` | reconnect restore + bounded disk history |
| Phase 3: SSH follow-ups | `specs/2026-11-28-phase-3-ssh-identity.md` | known-hosts UI (forwards, SFTP, reconnect built — M41, pending merge) |
| GUI live smoke harness | `specs/2026-11-27-gui-live-smoke-harness-design.md`, `plans/2026-11-27-gui-live-smoke-harness.md` | driver + scenarios in progress; README step pending |

## Reference

- `specs/2026-11-27-audit-id-refactor-map.md` — BAYAN-xxx to refactor map,
  evidence for ordering structural work.
- `plans/2026-11-19-inline-tui-fields.md` — landed plan for the inline TUI fix.
- `perf/README.md`, `tools/perf-gate/` — CI perf gate and hosted baselines.

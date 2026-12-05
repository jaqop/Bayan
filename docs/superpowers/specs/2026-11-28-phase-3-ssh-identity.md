# Phase 3 — SSH identity-file picker (PR 1 of SSH ergonomics)

**Date:** 2026-11-28 · **Status:** implemented 2026-12-03 on `feat/phase-3-ssh-identity`; pending merge. Approved scope (owner: "identity-file picker first").
**Follow-ups:** port-forwarding UI, known-hosts UI.

## Goal

Let the user choose an SSH identity file (`ssh -i <key>`) for a connection from a
palette picker listing the keys in `~/.ssh`, instead of relying only on the agent
/ default keys.

## Design

- **Identity type** (`ssh.rs`): `IdentityChoice::Default | File(PathBuf)` is the
  stored choice. `path()` returns the `-i` path only for `File`, and
  `missing_identity(choice, is_file)` reports a selected key that has gone away.
  `SshTarget.identity: Option<PathBuf>`; `SshError::BadIdentity` keeps an unsafe
  path distinct from a bad host.
- **Key discovery** (`ssh.rs`): `identity_files_from(names)` picks private keys —
  a file whose `<name>.pub` sibling is present (a key pair). Pure and testable;
  `identity_files(dir)` reads `~/.ssh`, joins the directory to each
  `IdentityItem.path: PathBuf`, and delegates. `~/.ssh` comes from
  `USERPROFILE`/`HOME` like `read_user_config`.
- **Argv** (`ssh.rs`): `build_ssh_args` emits `-i <path>` before `-p`/`--`. The
  path is the *value* of `-i`, so ssh consumes it as a filename — a leading `-`
  cannot become an option. Validation: non-empty, no control characters or
  quote. Spaces are allowed: both spawn paths use the **argv directly** (local
  `Some(&argv)`, mux `SpawnSpec.args`), so `CreateProcess` handles them;
  `command_line` is display-only for SSH.
- **`command_line`** quotes any argument containing a space/tab so the displayed
  line is faithful. A quote is rejected by validation instead of escaped.
- **`prepare_launch`** takes `Option<&Path>` and threads it into the target.
- **Picker** (`main.rs`): `App.ssh_identity: ssh::IdentityChoice`; a palette row
  "SSH identity…" (`PaletteRow::OpenSshIdentity`) opens a sub-menu listing the
  keys plus a "Default (agent / config)" row that clears the selection
  (`PaletteRow::SshIdentity(ssh::IdentityChoice)`). The active row is marked
  «الحالية»; with no key pairs the Default row still appears with a "no key
  pairs in ~/.ssh" hint, so a stale choice can always be cleared.
  `open_ssh_host` refuses a missing selected key with a card before launching,
  then passes `self.ssh_identity.path()` into `prepare_launch`. The selection
  persists until changed.
- **Palette state** (`main.rs`): `PaletteMode` replaces the `shells_menu`,
  `ssh_menu`, `identity_menu`, `detached_menu`, `snippet_menu` flags, the
  `rename` target, and the `menu` anchor. One `open_palette_rows` constructor
  sets the mode, one `palette_rows` match picks the row source, and
  `filter_palette_rows` is the shared substring filter. Search remains
  `PaletteMode::Search`.

## Security

- The identity is passed as `-i <path>`; ssh reads it as a filename, so it cannot
  inject an ssh option. The destination still sits behind `--`.
- The picker only offers real files discovered in the user's `~/.ssh`; the path
  is validated (non-empty, no control chars or quote) before it enters the argv.
- A selected key that no longer exists is refused with a card before `ssh.exe`
  starts, rather than handing the client a stale `-i` path.
- `ssh.exe` resolution is unchanged (System32 only, no PATH).
- No key material is read or stored — only the path is passed to the client.

## Verification

- `identity_files_from` picks key pairs, ignores `.pub`/`known_hosts`/`config`;
  `identity_files` joins the directory and skips unpaired keys.
- `IdentityChoice` keeps a path only for `File`; `missing_identity` reports only
  a missing `File`, not the Default.
- `build_ssh_args` with an identity emits `-i <path>` before `--`; rejects an
  empty/control-char/quote identity as `BadIdentity`; a leading `-` path is
  still the `-i` value.
- `command_line` quotes a spaced path; plain args unchanged.
- `prepare_launch` threads the identity into argv and command_line.
- Picker rows: default then each key, the active key marked, an empty list keeps
  the Default row and explains why, the label names the chosen key, and a missing
  key opens a card before any launch.
- Full suite + clippy + fmt green.
- Result (2026-12-03): 1001 passed, 10 ignored; clippy `-D warnings` and
  `fmt --check` clean.

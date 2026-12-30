//! Shell-integration intelligence: who a pane is talking to and which
//! commands it has run.
//!
//! The reader thread records a [`CommandRecord`] on every trusted OSC 133 D.
//! The UI reads the bounded log back under one lock and offers the newest
//! unique commands in the palette. Nothing here spawns, probes or writes:
//! the data is plain and the tests cover it without a terminal.

use std::collections::VecDeque;

/// Longest command kept from one prompt. A wrapped paste is a command line,
/// not a document; anything past this is a screen artefact, not history.
pub const MAX_COMMAND_CHARS: usize = 4096;

/// How many finished commands one pane keeps. Older entries fall off; the
/// log is a convenience, not an audit trail.
pub const HISTORY_CAP: usize = 256;

/// The user and host a pane is connected to. `None` means the shell did not
/// say; a local pane fills both from the process environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub user: Option<String>,
    pub host: Option<String>,
}

impl Identity {
    /// This machine's identity, as the process sees it. Missing variables are
    /// left empty rather than guessed.
    pub fn local() -> Self {
        Self {
            user: non_empty(
                std::env::var("USERNAME")
                    .ok()
                    .or_else(|| std::env::var("USER").ok()),
            ),
            host: non_empty(
                std::env::var("COMPUTERNAME")
                    .ok()
                    .or_else(|| std::env::var("HOSTNAME").ok()),
            ),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.user.is_none() && self.host.is_none()
    }

    /// `user@host`, `host`, `user`, or empty. Chrome text is sanitised by the
    /// caller; this is the raw label.
    pub fn label(&self) -> String {
        match (&self.user, &self.host) {
            (Some(user), Some(host)) => format!("{user}@{host}"),
            (Some(user), None) => user.clone(),
            (None, Some(host)) => host.clone(),
            (None, None) => String::new(),
        }
    }

    /// The destination of an `ssh` command line, when the line is one. A
    /// shell-launched `ssh user@host -p 2222` is tracked too; the parser
    /// stops at the destination, so a remote command's own `ssh` text is not
    /// mistaken for the destination.
    pub fn from_ssh_command(line: &str) -> Self {
        let Some((user, host)) = ssh_destination(line) else {
            return Self::default();
        };
        Self {
            user,
            host: Some(host),
        }
    }
}

/// Parse an `ssh` command line and return its `(user, host)` destination.
///
/// The command is screen text, not a shell parse: quotes are honoured enough
/// to keep a quoted program path together, options that take a value skip it,
/// and `--` ends option parsing. No value is trusted beyond being a label.
pub fn ssh_destination(line: &str) -> Option<(Option<String>, String)> {
    let words = split_words(line);
    // Only the command being launched is tracked. Finding `ssh` later in
    // `echo ssh user@host` would invent a connection that never happened.
    if !words.first().is_some_and(|word| is_ssh_program(word)) {
        return None;
    }
    let mut user: Option<String> = None;
    let mut wants_user = false;
    let mut wants_value = false;
    let mut after_dashes = false;
    for word in words.iter().skip(1) {
        if wants_value {
            if wants_user {
                user = non_empty(Some(word.clone()));
            }
            wants_value = false;
            wants_user = false;
            continue;
        }
        if !after_dashes && word == "--" {
            after_dashes = true;
            continue;
        }
        if !after_dashes && word.starts_with('-') && word.len() > 1 {
            // `-vp 2222`: switches without a value can share the dash
            let bundled = word[1..].find(|c| !"46AaCfGgKkMNnqsTtVvXxYy".contains(c));
            let Some(at) = bundled.map(|at| at + 1) else {
                continue;
            };
            let flag = word[at..].chars().next().unwrap_or('-');
            if matches!(
                flag,
                'p' | 'i'
                    | 'l'
                    | 'o'
                    | 'F'
                    | 'J'
                    | 'L'
                    | 'R'
                    | 'D'
                    | 'W'
                    | 'b'
                    | 'c'
                    | 'E'
                    | 'e'
                    | 'I'
                    | 'm'
                    | 'O'
                    | 'Q'
                    | 'S'
                    | 'w'
            ) {
                // `-p2222` carries its value; a bare `-p` takes the next
                // word. `-l` is the one value that is part of identity.
                if word.len() == at + 1 {
                    wants_value = true;
                    wants_user = flag == 'l';
                } else if flag == 'l' {
                    user = non_empty(Some(word[at + 1..].to_string()));
                }
                continue;
            }
            // Unknown flags (`-4`, `-v`) carry no destination.
            continue;
        }
        // The destination is `[user@]host`. A remote command follows it and
        // is deliberately not inspected.
        if let Some((u, h)) = word.split_once('@') {
            user = non_empty(Some(u.to_string()));
            return non_empty(Some(h.to_string())).map(|h| (user, h));
        }
        return non_empty(Some(word.clone())).map(|h| (user, h));
    }
    None
}

fn is_ssh_program(word: &str) -> bool {
    let name = word
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(word)
        .trim_matches('"')
        .to_ascii_lowercase();
    name == "ssh" || name == "ssh.exe"
}

/// Whitespace split that keeps a quoted path together. A backslash does not
/// escape (Windows paths use it); only double quotes group.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c if !c.is_control() => current.push(c),
            _ => {}
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}

/// One command that reached a trusted OSC 133 D. `identity` is the SSH
/// destination the command itself opens, so a history row can say which host
/// it belongs to; a local command leaves it empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRecord {
    pub command: String,
    pub cwd: Option<String>,
    pub exit: Option<i32>,
    pub identity: Identity,
}

/// A bounded, newest-last command log.
#[derive(Debug, Default)]
pub struct CommandHistory {
    records: VecDeque<CommandRecord>,
}

impl CommandHistory {
    /// Record `command` if it is readable after trimming. Control characters
    /// are removed: a command is one line, and a stray BEL/ESC from a screen
    /// capture must not reach a palette label or a later paste.
    pub fn push(&mut self, command: &str, cwd: Option<&str>, exit: Option<i32>) {
        let command: String = command
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_COMMAND_CHARS)
            .collect();
        if command.is_empty() {
            return;
        }
        let identity = Identity::from_ssh_command(&command);
        self.records.push_back(CommandRecord {
            command,
            cwd: cwd.map(str::to_string),
            exit,
            identity,
        });
        while self.records.len() > HISTORY_CAP {
            self.records.pop_front();
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Newest first, without repeating the same command on the same host.
    /// The same command run against two hosts stays two rows: that is what
    /// makes this per-host history rather than one global list. `limit`
    /// bounds the rows one pane contributes to the palette.
    pub fn unique_recent(&self, limit: usize) -> Vec<&CommandRecord> {
        let mut out: Vec<&CommandRecord> = Vec::new();
        for record in self.records.iter().rev() {
            if out
                .iter()
                .any(|seen| seen.command == record.command && seen.identity == record.identity)
            {
                continue;
            }
            out.push(record);
            if out.len() >= limit {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_can_share_a_dash_with_one_that_takes_a_value() {
        for line in [
            "ssh -vp 2222 me@box",
            "ssh -vvp2222 me@box",
            "ssh -4A me@box",
        ] {
            let found = ssh_destination(line);
            assert_eq!(found, Some((Some("me".into()), "box".into())), "{line}");
        }
    }

    #[test]
    fn a_record_keeps_the_command_cwd_and_exit_but_not_controls() {
        let mut log = CommandHistory::default();
        log.push("  cargo test\u{7}  ", Some(r"C:\src"), Some(1));
        let rows = log.unique_recent(4);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].command, "cargo test");
        assert_eq!(rows[0].cwd.as_deref(), Some(r"C:\src"));
        assert_eq!(rows[0].exit, Some(1));
        assert!(rows[0].identity.is_empty());
    }

    #[test]
    fn empty_command_does_not_grow_the_log() {
        let mut log = CommandHistory::default();
        log.push("", None, Some(0));
        log.push("   ", None, Some(0));
        assert!(log.is_empty());
    }

    #[test]
    fn unique_recent_is_newest_first_and_deduplicated() {
        let mut log = CommandHistory::default();
        for cmd in ["git status", "cargo test", "git status", "ls"] {
            log.push(cmd, None, Some(0));
        }
        let rows: Vec<&str> = log
            .unique_recent(3)
            .iter()
            .map(|r| r.command.as_str())
            .collect();
        assert_eq!(rows, ["ls", "git status", "cargo test"]);
    }

    #[test]
    fn the_log_is_bounded_and_drops_the_oldest_entry() {
        let mut log = CommandHistory::default();
        for i in 0..super::HISTORY_CAP + 3 {
            log.push(&format!("cmd {i}"), None, Some(0));
        }
        assert_eq!(log.len(), super::HISTORY_CAP);
        let newest = log.unique_recent(1);
        assert_eq!(newest[0].command, format!("cmd {}", super::HISTORY_CAP + 2));
    }

    #[test]
    fn a_long_command_is_cut_at_the_cap() {
        let mut log = CommandHistory::default();
        let long = "x".repeat(super::MAX_COMMAND_CHARS + 50);
        log.push(&long, None, None);
        assert_eq!(
            log.unique_recent(1)[0].command.chars().count(),
            super::MAX_COMMAND_CHARS
        );
    }

    #[test]
    fn identity_labels_cover_every_combination() {
        let both = Identity {
            user: Some("ana".into()),
            host: Some("devbox".into()),
        };
        assert_eq!(both.label(), "ana@devbox");
        assert_eq!(
            Identity {
                user: Some("ana".into()),
                host: None
            }
            .label(),
            "ana"
        );
        assert_eq!(
            Identity {
                user: None,
                host: Some("devbox".into())
            }
            .label(),
            "devbox"
        );
        assert!(Identity::default().is_empty());
        assert_eq!(Identity::default().label(), "");
    }

    #[test]
    fn ssh_destinations_parse_user_host_and_skip_option_values() {
        assert_eq!(
            ssh_destination("ssh user@example.com"),
            Some((Some("user".into()), "example.com".into()))
        );
        assert_eq!(
            ssh_destination(r#""C:\Windows\System32\OpenSSH\ssh.exe" -p 2222 -i key user@host"#),
            Some((Some("user".into()), "host".into()))
        );
        assert_eq!(
            ssh_destination("ssh -l ana -o StrictHostKeyChecking=no devbox uptime"),
            Some((Some("ana".into()), "devbox".into()))
        );
        assert_eq!(ssh_destination("ssh -- jump"), Some((None, "jump".into())));
        assert_eq!(
            ssh_destination("ssh -p22 root@10.0.0.1"),
            Some((Some("root".into()), "10.0.0.1".into()))
        );
        assert_eq!(
            ssh_destination("ssh -p 2222 host"),
            Some((None, "host".into())),
            "a port is not a username"
        );
        assert_eq!(ssh_destination("cargo test"), None);
        assert_eq!(ssh_destination("echo ssh user@host"), None);
    }

    #[test]
    fn a_command_is_stamped_with_the_host_it_opens() {
        let mut log = CommandHistory::default();
        log.push("ssh ana@one", None, Some(0));
        log.push("ssh ana@one", None, Some(0));
        log.push("ssh ana@two", None, Some(0));
        let rows = log.unique_recent(4);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].identity.label(), "ana@two");
        assert_eq!(rows[1].identity.label(), "ana@one");
    }
}

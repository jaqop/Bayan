//! Custom profiles from `config.json`, merged with the detected shells.
//!
//! A `profiles` entry is a detected shell plus the launch details a shell
//! alone cannot express: a starting folder, extra environment, and a
//! colour/badge/icon. Resolution is pure data — nothing is spawned or
//! probed here — so validation and fallback are unit-testable. The detected
//! list always comes first, which keeps `-p PowerShell` meaning what it
//! meant before custom profiles existed.

use crate::config::{self, ProfileConfig};
use crate::shells::Shell;

/// Longest profile name, badge or icon. A picker row and a tab cannot read a
/// name of unbounded length, and these are not the place for a document.
const MAX_LABEL: usize = 64;

/// Merge `detected` with the valid entries of `custom`, in that order.
///
/// An entry is dropped when its name is empty, duplicates another profile
/// name (ASCII case-insensitive), matches a detected shell's name, or when
/// its command cannot be formed. The surviving list is what the picker, the
/// palette and `-p` all read.
pub fn merge(detected: &[Shell], custom: &[ProfileConfig]) -> Vec<Shell> {
    let mut merged = detected.to_vec();
    for profile in custom {
        if let Some(shell) = resolve(profile, &merged) {
            merged.push(shell);
        }
    }
    merged
}

/// Resolve one `profiles` entry against the profiles already in the list.
/// `None` means the entry is skipped; the rest of the config still loads.
pub fn resolve(profile: &ProfileConfig, existing: &[Shell]) -> Option<Shell> {
    let name = clean_label(&profile.name, MAX_LABEL)?;
    if !valid_name(&name) {
        return None;
    }
    // A name that collides with a detected shell, or with another profile's
    // command, would be resolved as that command instead of as this profile.
    if existing
        .iter()
        .any(|s| s.name.eq_ignore_ascii_case(&name) || s.command.eq_ignore_ascii_case(&name))
    {
        return None;
    }
    Some(Shell {
        name,
        command: command_line(profile)?,
        cwd: profile
            .cwd
            .as_deref()
            .and_then(|cwd| clean_label(cwd, 4096))
            // The same gate every other starting folder passes through. A
            // UNC, device or relative path is not a fallback to "run it
            // anyway": the profile simply inherits, as if it had no `cwd`.
            .and_then(|cwd| crate::term::accept_local_cwd(&cwd)),
        env: clean_env(&profile.env),
        // A malformed colour does not discard an otherwise usable profile.
        color: profile.color.as_deref().and_then(config::parse_hex),
        badge: profile.badge.as_deref().and_then(|b| clean_label(b, 16)),
        icon: profile.icon.as_deref().and_then(|i| clean_label(i, 8)),
        custom: true,
        pinned: profile.pinned,
        auto: profile.auto.clone(),
    })
}

/// The first custom profile whose `match` rules all hold for this new tab.
/// `cwd` is the folder the tab will start in; `host` and `user` come from an
/// SSH pane when the tab is opened from one. A profile with no rules never
/// matches, and a rule that needs a value the caller does not have fails.
pub fn auto_profile<'a>(
    profiles: &'a [Shell],
    cwd: Option<&str>,
    host: Option<&str>,
    user: Option<&str>,
) -> Option<&'a Shell> {
    profiles.iter().find(|shell| {
        shell.custom
            && shell
                .auto
                .as_ref()
                .is_some_and(|rule| rule_matches(rule, cwd, host, user))
    })
}

fn rule_matches(
    rule: &crate::config::ProfileMatch,
    cwd: Option<&str>,
    host: Option<&str>,
    user: Option<&str>,
) -> bool {
    if rule.is_empty() {
        return false;
    }
    // Every present list must match: `cwd` + `host` is an AND.
    if !rule.cwd.is_empty() {
        let Some(cwd) = cwd else {
            return false;
        };
        if !rule.cwd.iter().any(|prefix| path_prefix(prefix, cwd)) {
            return false;
        }
    }
    if !rule.host.is_empty() {
        let Some(host) = host else {
            return false;
        };
        if !rule.host.iter().any(|want| want.eq_ignore_ascii_case(host)) {
            return false;
        }
    }
    if !rule.user.is_empty() {
        let Some(user) = user else {
            return false;
        };
        if !rule.user.iter().any(|want| want.eq_ignore_ascii_case(user)) {
            return false;
        }
    }
    true
}

/// `prefix` is `cwd` or a parent of it on a component boundary. Windows
/// paths compare without case; a trailing separator is ignored, while a
/// drive root keeps its backslash.
fn path_prefix(prefix: &str, cwd: &str) -> bool {
    let prefix = normalize_path(prefix);
    let cwd = normalize_path(cwd);
    if cwd.eq_ignore_ascii_case(&prefix) {
        return true;
    }
    cwd.len() > prefix.len()
        // `C:\` is the one prefix that keeps its own
        && (prefix.ends_with('\\') || cwd.as_bytes()[prefix.len()] == b'\\')
        && cwd
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
}

fn normalize_path(path: &str) -> String {
    let mut path = path.trim().replace('/', "\\");
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    path
}

/// The command line a profile spawns. `command` is used as-is (it may already
/// carry arguments) and `args` is appended, each argument quoted when it
/// contains whitespace. With no `command`, the first `args` entry is the
/// program. `None` when there is no program, or an argument cannot survive
/// the round trip through `term::split_command` (a quote or a control byte).
fn command_line(profile: &ProfileConfig) -> Option<String> {
    let mut args = profile.args.iter();
    let program = match profile.command.as_deref().map(str::trim) {
        Some(command) if !command.is_empty() => {
            // The command is used as written, so it may quote a spaced path.
            // A control byte or an unmatched quote would split into a
            // different argv than the config shows, and that is refused.
            if command.chars().any(forbidden)
                || command.chars().filter(|c| *c == '"').count() % 2 != 0
            {
                return None;
            }
            command.to_string()
        }
        _ => quote_arg(args.next()?)?,
    };
    let mut line = program;
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg)?);
    }
    Some(line)
}

/// One argument the way `term::split_args_quoted` reads it back: whitespace
/// is protected by double quotes, and a literal quote cannot be escaped, so
/// it is refused rather than silently changing the argument vector.
fn quote_arg(arg: &str) -> Option<String> {
    if arg.chars().any(|c| c == '"' || forbidden(c)) {
        return None;
    }
    if arg.is_empty() {
        return Some("\"\"".to_string());
    }
    if arg.chars().any(char::is_whitespace) {
        Some(format!("\"{arg}\""))
    } else {
        Some(arg.to_string())
    }
}

/// Environment additions, in the config's sorted order. Windows names may
/// not contain `=`, and neither name nor value may carry a control byte.
/// `BAYAN_*` is reserved: the spawn's own integration variables are applied
/// after the inherited environment is stripped, and a profile must not be
/// able to replace the prompt nonce.
fn clean_env(env: &std::collections::BTreeMap<String, String>) -> Vec<(String, String)> {
    env.iter()
        .filter_map(|(key, value)| {
            let key = key.trim();
            if key.is_empty()
                || key.contains('=')
                || key.to_ascii_uppercase().starts_with("BAYAN_")
                || key.chars().any(forbidden)
                || value.chars().any(forbidden)
            {
                None
            } else {
                Some((key.to_string(), value.clone()))
            }
        })
        .collect()
}

/// A name that works as a `-p` token and a jump-list argument: no path, no
/// quote, not a flag.
fn valid_name(name: &str) -> bool {
    !name.starts_with('-') && !name.contains(['\\', '/', '"'])
}

/// Control and bidi-control characters are dropped everywhere a profile
/// label or value is used; they cannot be allowed to disguise what runs or
/// what the user reads.
fn forbidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn clean_label(raw: &str, max: usize) -> Option<String> {
    let kept: String = raw.chars().filter(|c| !forbidden(*c)).take(max).collect();
    let text = kept.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(name: &str, command: &str) -> Shell {
        Shell {
            name: name.to_string(),
            command: command.to_string(),
            ..Shell::default()
        }
    }

    fn profile(name: &str, command: &str) -> ProfileConfig {
        ProfileConfig {
            name: name.to_string(),
            command: Some(command.to_string()),
            ..ProfileConfig::default()
        }
    }

    #[test]
    fn a_drive_root_is_a_prefix_of_what_is_on_it() {
        assert!(path_prefix(r"D:\", r"D:\work"));
        assert!(path_prefix("d:/", r"D:\work\a"));
        assert!(!path_prefix(r"D:\", r"C:\work"));
        assert!(!path_prefix(r"D:\wo", r"D:\work"));
    }

    #[test]
    fn custom_profiles_are_merged_after_the_detected_shells() {
        let detected = vec![
            detected("PowerShell", "powershell.exe"),
            detected("Command Prompt", "cmd.exe"),
        ];
        let custom = vec![
            profile("Dev", "pwsh.exe"),
            profile("Ubuntu", "wsl.exe -d Ubuntu"),
        ];
        let merged = merge(&detected, &custom);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0].command, "powershell.exe");
        assert_eq!(merged[2].name, "Dev");
        assert!(merged[2].custom);
        assert!(!merged[0].custom);
        // `-p` resolves a custom name; a detected name still wins, and an
        // unknown name is still refused rather than falling back silently.
        assert_eq!(
            crate::shells::find_profile(&merged, "dev").map(|s| s.command.as_str()),
            Some("pwsh.exe")
        );
        assert_eq!(
            crate::shells::find_profile(&merged, "PowerShell").map(|s| s.command.as_str()),
            Some("powershell.exe")
        );
        assert!(crate::shells::find_profile(&merged, "nope").is_none());
        assert!(crate::shells::require_profile(&merged, "nope").is_err());
    }

    #[test]
    fn resolution_carries_cwd_env_command_and_appearance() {
        let mut p = profile("Dev", "pwsh.exe");
        p.args = vec!["-NoLogo".into(), "with space".into()];
        p.cwd = Some(r"C:\src".into());
        p.env.insert("RUST_LOG".into(), "debug".into());
        p.env.insert("EDITOR".into(), "code -g".into());
        p.color = Some("#2e7d32".into());
        p.badge = Some("DEV".into());
        p.icon = Some(">".into());
        let shell = resolve(&p, &[]).unwrap();
        assert_eq!(shell.command, r#"pwsh.exe -NoLogo "with space""#);
        assert_eq!(shell.cwd.as_deref(), Some(r"C:\src"));
        assert_eq!(
            shell.env,
            vec![
                ("EDITOR".to_string(), "code -g".to_string()),
                ("RUST_LOG".to_string(), "debug".to_string())
            ]
        );
        assert_eq!(shell.color, Some((0x2e, 0x7d, 0x32)));
        assert_eq!(shell.badge.as_deref(), Some("DEV"));
        assert_eq!(shell.icon.as_deref(), Some(">"));
        assert_eq!(shell.token(), "Dev");
        assert_eq!(shell.display_label(), "> Dev · DEV");
        assert!(shell.custom);

        // The command line round-trips through the spawn's own splitter.
        let (program, args) = crate::term::split_command(&shell.command);
        assert_eq!(program, "pwsh.exe");
        assert_eq!(args, ["-NoLogo", "with space"]);
    }

    #[test]
    fn a_pinned_profile_keeps_its_pin_through_resolution() {
        let mut p = profile("Repo", "pwsh.exe");
        p.pinned = true;
        p.color = Some("#123456".into());
        let shell = resolve(&p, &[]).unwrap();
        assert!(shell.pinned);
        assert_eq!(shell.name, "Repo");
        assert_eq!(shell.color, Some((0x12, 0x34, 0x56)));
        let unpinned = resolve(&profile("Other", "cmd.exe"), &[]).unwrap();
        assert!(!unpinned.pinned);
    }

    #[test]
    fn an_args_only_profile_takes_its_program_from_the_first_arg() {
        let p = ProfileConfig {
            name: "Dev".into(),
            args: vec![
                r"C:\Program Files\PowerShell\7\pwsh.exe".into(),
                "-NoLogo".into(),
            ],
            ..ProfileConfig::default()
        };
        let shell = resolve(&p, &[]).unwrap();
        let (program, args) = crate::term::split_command(&shell.command);
        assert_eq!(program, r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(args, ["-NoLogo"]);
    }

    #[test]
    fn invalid_profiles_are_skipped_without_touching_the_rest() {
        let detected = [detected("PowerShell", "powershell.exe")];
        let bad = vec![
            ProfileConfig::default(), // no name, no command
            profile("   ", "cmd.exe"),
            profile("No command", "   "),
            profile("   path\\name   ", "cmd.exe"),
            profile("-flag", "cmd.exe"),
            profile("PowerShell", "cmd.exe"), // duplicates a detected name
            profile("powershell.exe", "cmd.exe"), // would resolve as the command
            profile("Quoted", "cmd.exe \"unterminated"),
        ];
        assert!(merge(&detected, &bad).len() == 1);
        for p in &bad {
            assert!(resolve(p, &detected).is_none(), "{p:?} must be skipped");
        }

        // Duplicate custom names: the first wins, case-insensitively.
        let merged = merge(
            &[],
            &[profile("Dev", "cmd.exe"), profile("dev", "pwsh.exe")],
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].command, "cmd.exe");
    }

    #[test]
    fn an_unusable_starting_directory_falls_back_to_inheriting() {
        for cwd in ["relative\\src", r"\\server\share\src", r"\\?\C:\src", "   "] {
            let mut p = profile("Dev", "cmd.exe");
            p.cwd = Some(cwd.into());
            assert_eq!(
                resolve(&p, &[]).and_then(|s| s.cwd),
                None,
                "{cwd:?} must not become a spawn directory"
            );
        }
        let mut p = profile("Dev", "cmd.exe");
        p.cwd = Some("C:/src/".into());
        assert_eq!(
            resolve(&p, &[]).and_then(|s| s.cwd).as_deref(),
            Some(r"C:\src"),
            "a local folder is normalized the way the spawn gate normalizes it"
        );
    }

    #[test]
    fn environment_and_metadata_are_sanitized_but_the_profile_survives() {
        let mut p = profile("Dev", "cmd.exe");
        p.env.insert("GOOD".into(), "value".into());
        p.env.insert("BAD=NAME".into(), "value".into());
        p.env.insert("".into(), "value".into());
        p.env.insert("bayan_prompt_nonce".into(), "forged".into());
        p.env.insert("NEWLINE".into(), "a\nb".into());
        p.color = Some("red".into());
        p.badge = Some("  DEV  ".into());
        p.icon = Some("\u{7}".into());
        p.cwd = Some("   ".into());
        let shell = resolve(&p, &[]).unwrap();
        assert_eq!(shell.env, vec![("GOOD".to_string(), "value".to_string())]);
        assert_eq!(shell.color, None);
        assert_eq!(shell.badge.as_deref(), Some("DEV"));
        assert_eq!(shell.icon, None);
        assert_eq!(shell.cwd, None);
    }

    #[test]
    fn automatic_rules_match_folder_host_and_user_on_component_boundaries() {
        let mut repo = profile("Repo", "pwsh.exe");
        repo.auto = Some(crate::config::ProfileMatch {
            cwd: vec![r"C:\src\bayan".into()],
            ..Default::default()
        });
        let mut remote = profile("Remote", "ssh.exe");
        remote.auto = Some(crate::config::ProfileMatch {
            host: vec!["devbox".into()],
            user: vec!["ana".into()],
            ..Default::default()
        });
        let merged = merge(&[], &[repo, remote]);
        assert_eq!(
            auto_profile(&merged, Some(r"c:\SRC\bayan\src"), None, None).map(|s| s.name.as_str()),
            Some("Repo")
        );
        assert!(
            auto_profile(&merged, Some(r"C:\src\bayan-other"), None, None).is_none(),
            "a sibling name is not a prefix"
        );
        assert_eq!(
            auto_profile(&merged, None, Some("DEVBOX"), Some("ana")).map(|s| s.name.as_str()),
            Some("Remote")
        );
        assert!(
            auto_profile(&merged, None, Some("devbox"), None).is_none(),
            "every present rule must match"
        );
        assert!(auto_profile(&[], Some(r"C:\src"), None, None).is_none());
    }

    #[test]
    fn an_empty_rule_never_switches_a_new_tab() {
        let mut p = profile("Empty", "cmd.exe");
        p.auto = Some(crate::config::ProfileMatch::default());
        let merged = merge(&[], &[p]);
        assert!(auto_profile(&merged, Some(r"C:\src"), Some("host"), Some("user")).is_none());
    }
}

//! Bayan: which environment a new pane gets on Windows.
//!
//! The registry holds the variables as they are now, so a tab opened after an
//! installer ran finds the new program. Whoever started this process may have
//! changed some of them on purpose (a developer prompt, an activated virtual
//! environment), and a pane has to see that too.

use std::ffi::{OsStr, OsString};

/// A variable of the registry as a pane should get it, when this process holds
/// `inherited` and the registry held `at_start` when the first pane was made.
pub fn merged(
    key: &OsStr,
    inherited: Option<&OsStr>,
    at_start: Option<&OsStr>,
    now: &OsStr,
) -> OsString {
    let Some(inherited) = inherited else {
        return now.to_owned();
    };
    // PowerShell 7 puts its own modules in here, and Windows PowerShell breaks
    // on them: the registry's value is the one that fits every shell.
    if Some(inherited) == at_start || key == "psmodulepath" {
        return now.to_owned();
    }
    if key != "path" {
        return inherited.to_owned();
    }
    let (Some(ours), Some(new)) = (inherited.to_str(), now.to_str()) else {
        return inherited.to_owned();
    };
    let plain = |p: &str| p.trim_end_matches('\\').to_lowercase();
    let mut path = ours.trim_end_matches(';').to_owned();
    for dir in new.split(';').filter(|d| !d.is_empty()) {
        if !path.split(';').any(|p| plain(p) == plain(dir)) {
            path.push(';');
            path.push_str(dir);
        }
    }
    path.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(key: &str, ours: &str, start: &str, now: &str) -> String {
        let o = OsStr::new;
        merged(o(key), Some(o(ours)), Some(o(start)), o(now))
            .into_string()
            .unwrap()
    }

    #[test]
    fn an_untouched_variable_follows_the_registry() {
        assert_eq!(of("path", r"C:\a", r"C:\a", r"C:\a;C:\new"), r"C:\a;C:\new");
        assert_eq!(of("temp", "x", "x", "y"), "y");
        assert_eq!(merged(OsStr::new("v"), None, None, OsStr::new("n")), "n");
    }

    #[test]
    fn what_the_launcher_changed_stays() {
        // its folders first and in its order, then what the registry adds
        assert_eq!(
            of(
                "path",
                r"C:\venv;C:\A\;C:\b;",
                r"C:\a;C:\b",
                r"C:\a;C:\b;C:\new"
            ),
            r"C:\venv;C:\A\;C:\b;C:\new"
        );
        assert_eq!(of("temp", r"D:\t", r"C:\t", r"C:\t"), r"D:\t");
        assert_eq!(of("psmodulepath", "seven", "five", "five"), "five");
    }
}

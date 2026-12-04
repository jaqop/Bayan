//! Password-entry lock: a visible badge and a broadcast suspension while
//! a pane is answering a password prompt.
//!
//! Detection is output-only and heuristic: the cursor's own line asking
//! for a password or passphrase arms the lock; the next output re-decides
//! it (a refused password re-prompts and re-arms). Nothing typed is
//! stored, logged, or echoed by Bayan — the lock only changes routing
//! and chrome. Command history stays safe by construction: it records
//! nonce-trusted OSC 133 marks, which ssh/sudo prompts never carry.

/// Does this cursor line read as a password prompt? Prompts end in a
/// colon and name the secret they want; a line merely mentioning
/// "password" mid-sentence is output, not a prompt.
pub fn asks_password(line: &str) -> bool {
    let line = line.trim_end();
    if !line.ends_with(':') {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    lower.contains("password")
        || lower.contains("passphrase")
        || line.contains("كلمة المرور")
        || line.contains("كلمة السر")
        || line.contains("عبارة المرور")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_password_prompts_arm_the_lock() {
        for prompt in [
            "user@host's password: ",
            "Password:",
            "[sudo] password for admin: ",
            "Enter passphrase for key '/c/Users/a/.ssh/id_ed25519': ",
            "Enter PASSPHRASE for identity file: ",
            "كلمة المرور: ",
            "أدخل كلمة السر للمستخدم: ",
            "عبارة المرور: ",
        ] {
            assert!(asks_password(prompt), "{prompt:?}");
        }
    }

    #[test]
    fn ordinary_output_and_mid_line_mentions_do_not_arm_it() {
        for line in [
            "",
            "PS C:\\Users\\a> ",
            "grep -i password log.txt",
            "Reset your password: then sign in again",
            "password authentication disabled",
            "echo \"password:\"",
            "الرجاء إدخال كلمة المرور ثم الضغط على Enter",
        ] {
            assert!(!asks_password(line), "{line:?}");
        }
    }
}

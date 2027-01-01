use super::*;
use crate::shellint::{
    expand_env, is_powershell, nonce_capture_ps, powershell_setup, shell_family,
    shell_integration_ps, ShellFamily, NONCE_PS_EXPR,
};

#[test]
fn spawn_directory_falls_back_without_faking_a_shell_report() {
    let start = std::env::temp_dir()
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_string();
    let reported = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut meta = SessionMeta {
        initial_cwd: Some(start.clone()),
        ..SessionMeta::default()
    };
    assert!(meta.reported_cwd().is_none());
    assert_eq!(meta.spawn_cwd(), Some(start.clone()));
    meta.cwd = Some(reported.clone());
    assert_eq!(meta.spawn_cwd(), Some(reported));
    meta.cwd = Some(r"\\server\share".into());
    assert_eq!(meta.spawn_cwd(), Some(start));
    meta.initial_cwd = Some(r"\\server\share".into());
    assert!(meta.spawn_cwd().is_none());
}

#[cfg(windows)]
#[test]
fn elevated_environment_removes_startup_code_even_with_nonunicode_values() {
    use std::os::windows::ffi::OsStringExt;
    let mut cmd = CommandBuilder::new("bash.exe");
    cmd.env_clear();
    for name in [
        "PROMPT_COMMAND",
        "BASH_ENV",
        "ENV",
        "PS0",
        "PS1",
        "PS4",
        "SHELLOPTS",
        "BASHOPTS",
        "CDPATH",
        "GLOBIGNORE",
        "CYGWIN",
        "LD_PRELOAD",
        "__BAYAN_SI",
    ] {
        cmd.env(name, "untrusted");
    }
    cmd.env(
        "BASH_FUNC_dirname%%",
        std::ffi::OsString::from_wide(&[0xd800]),
    );
    cmd.env("BAYAN_PROMPT_NONCE", "inherited");
    cmd.env("SYSTEMROOT", r"C:\Windows");
    sanitize_elevated_environment(&mut cmd, true);
    for name in [
        "PROMPT_COMMAND",
        "BASH_ENV",
        "ENV",
        "PS0",
        "PS1",
        "PS4",
        "SHELLOPTS",
        "BASHOPTS",
        "CDPATH",
        "GLOBIGNORE",
        "CYGWIN",
        "LD_PRELOAD",
        "__BAYAN_SI",
        "BASH_FUNC_dirname%%",
        "BAYAN_PROMPT_NONCE",
    ] {
        assert!(cmd.get_env(name).is_none(), "{name} survived");
    }
    assert_eq!(
        cmd.get_env("SYSTEMROOT"),
        Some(std::ffi::OsStr::new(r"C:\Windows"))
    );
    assert_eq!(
        cmd.get_env("INPUTRC"),
        Some(std::ffi::OsStr::new("/dev/null"))
    );
    assert_eq!(
        cmd.get_env("HISTFILE"),
        Some(std::ffi::OsStr::new("/dev/null"))
    );
}

#[test]
fn normal_environment_keeps_user_prompt_and_functions_unchanged() {
    let mut cmd = CommandBuilder::new("bash.exe");
    cmd.env_clear();
    cmd.env("PROMPT_COMMAND", "user prompt");
    cmd.env("BASH_FUNC_fixture%%", "() { :; }");
    let before = cmd.clone();
    sanitize_elevated_environment(&mut cmd, false);
    assert_eq!(cmd, before);
}

#[test]
fn elevated_explicit_bash_keeps_command_bytes_but_suppresses_startup() {
    let args = vec![
        "-c".into(),
        "printf '%s' \"$1\"".into(),
        "--".into(),
        "عربي & literal".into(),
    ];
    let mut cmd = CommandBuilder::new("bash.exe");
    cmd.env_clear();
    cmd.env("BASH_ENV", "untrusted-file");
    // prepare adds the protected-startup flags before the command bytes;
    // raw argv keeps the command's own arguments verbatim.
    let argv: Vec<String> = std::iter::once("bash.exe".to_string())
        .chain(args.iter().cloned())
        .collect();
    let prepared = crate::shellint::prepare(
        "bash.exe",
        Some(&argv),
        crate::shellint::Policy {
            enabled: false,
            elevated: true,
            nonce: NONCE_OFF.into(),
        },
        &Default::default(),
    )
    .unwrap();
    let expected: Vec<String> = ["--noprofile", "--norc", "-p"]
        .into_iter()
        .map(String::from)
        .chain(args)
        .collect();
    assert_eq!(prepared.args, expected);
    // the inherited environment is filtered separately, before the
    // generated integration env is applied
    sanitize_elevated_environment(&mut cmd, true);
    assert!(cmd.get_env("BASH_ENV").is_none());
}

#[test]
fn an_elevated_powershell_setup_does_not_inject_oh_my_posh() {
    let theme = r"C:\Users\me\.poshthemes\evil.omp.json";
    let elevated = powershell_setup(true, true, Some(theme), true);
    assert!(
        !elevated.to_ascii_lowercase().contains("oh-my-posh"),
        "{elevated}"
    );
    assert!(!elevated.contains("Invoke-Expression"), "{elevated}");
    assert!(!elevated.contains("$PROFILE"), "{elevated}");
    assert!(
        elevated.contains("UTF8Encoding"),
        "UTF-8 still has to be set"
    );
    let ordinary = powershell_setup(false, true, Some(theme), true);
    assert!(ordinary.contains("oh-my-posh"));
    assert!(ordinary.contains("Invoke-Expression"));
    assert!(ordinary.contains("evil.omp.json"));
}

#[test]
fn a_panic_holding_the_term_lock_does_not_poison_it() {
    // Session::term is a FairMutex for this: a std Mutex would hand
    // every later lock a PoisonError, and the window would die with
    // the reader thread.
    let term = Arc::new(FairMutex::new(0u32));
    let held = Arc::clone(&term);
    let died = std::thread::spawn(move || {
        let mut t = held.lock();
        *t = 7;
        panic!("reader thread dies holding the lock");
    })
    .join();
    assert!(died.is_err());
    assert_eq!(*term.lock(), 7);
}

#[test]
fn paste_normalizes_newlines_and_blocks_injection() {
    assert_eq!(normalize_paste("a\r\nb\nc", false), "a\rb\rc");
    // bracketed: wrapped. The ESC is gone; the leftover "[201~" cannot
    // close the bracket the way the whole end-marker used to.
    assert_eq!(
        normalize_paste("safe\x1b[201~evil\n", true),
        "\x1b[200~safe[201~evil\r\x1b[201~"
    );
}

/// A single `.replace("\x1b[201~")` turns `\x1b[20\x1b[201~1~` back into
/// `\x1b[201~`. Every ESC has to go, and the card has to show the bytes.
#[test]
fn paste_strips_nested_bracket_end() {
    let out = normalize_paste("\x1b[20\x1b[201~1~", true);
    let body = out
        .strip_prefix("\x1b[200~")
        .and_then(|s| s.strip_suffix("\x1b[201~"))
        .expect("wrapped");
    assert_eq!(body, "[20[201~1~");
    assert!(!body.chars().any(|c| c == '\u{1b}'));
    // other C0 (BEL) and C1 (U+009B, the 8-bit CSI) do not survive; a tab does
    assert_eq!(normalize_paste("a\u{7}b\u{9b}c\t", false), "abc\t");
    assert_eq!(paste_preview("echo\r\x1b[2J", 48), "echo␍␛[2J");
    assert_eq!(
        needs_paste_guard("echo\r\x1b[2J").map(|g| g.risk),
        Some(PasteRisk::EnterAndControl)
    );
}

#[test]
fn a_bracketed_paste_does_not_count_as_submitting_a_command() {
    assert!(submits_a_command(b"ls\r"));
    assert!(submits_a_command(b"\r"));
    assert!(!submits_a_command(b"abc"));
    // the wrapped payload of normalize_paste(_, true) carries \r inside
    let wrapped = normalize_paste("a\nb\n", true);
    assert!(wrapped.contains('\r'));
    assert!(!submits_a_command(wrapped.as_bytes()));
    // an UNbracketed multi-line paste really does run lines: still a submit
    assert!(submits_a_command(
        normalize_paste("a\nb\n", false).as_bytes()
    ));
}

#[test]
fn paste_guard_triggers_on_danger_only() {
    assert_eq!(needs_paste_guard("ls -la"), None);
    assert_eq!(
        needs_paste_guard("line1\nline2").map(|g| (g.lines, g.chars)),
        Some((2, 11))
    );
    // a single trailing newline still counts as multi-line intent
    assert_eq!(needs_paste_guard("rm -rf x\n").map(|g| g.lines), Some(1));
    let huge = "x".repeat(3000);
    assert_eq!(needs_paste_guard(&huge).map(|g| g.lines), Some(1));
    assert_eq!(
        needs_paste_guard(&huge).map(|g| g.risk),
        Some(PasteRisk::TooLong)
    );
}

/// BAYAN-002: CR is Enter. A short CR-separated paste must ask, and so
/// must other controls. The size cap is in characters, not UTF-8 bytes.
#[test]
fn paste_guard_treats_cr_and_controls_as_dangerous() {
    assert_eq!(
        needs_paste_guard("echo hi\recho pwned\r").map(|g| (g.lines, g.chars)),
        Some((2, 19))
    );
    assert_eq!(
        needs_paste_guard("whoami\r").map(|g| (g.lines, g.chars)),
        Some((1, 7))
    );
    // under the old 2000-byte cap, and still a submit
    assert!(needs_paste_guard(&"whoami\r".repeat(200)).is_some());
    // CRLF is one break, not two
    assert_eq!(
        needs_paste_guard("a\r\nb").map(|g| (g.lines, g.chars)),
        Some((2, 4))
    );
    assert_eq!(
        needs_paste_guard("a\u{2028}b").map(|g| (g.lines, g.chars)),
        Some((2, 3))
    );
    assert_eq!(
        needs_paste_guard("a\u{2029}b").map(|g| (g.lines, g.chars)),
        Some((2, 3))
    );
    assert_eq!(
        needs_paste_guard("a\u{0085}b").map(|g| (g.lines, g.chars)),
        Some((2, 3))
    );
    assert!(needs_paste_guard("echo \u{1b}[2J").is_some());
    assert!(needs_paste_guard("del\u{7f}").is_some());
    // a tab is indentation, not a command
    assert_eq!(needs_paste_guard("col1\tcol2"), None);
    let arabic = "م".repeat(1500);
    assert_eq!(arabic.len(), 3000, "two bytes per letter");
    assert_eq!(needs_paste_guard(&arabic), None);
    assert_eq!(needs_paste_guard(&"x".repeat(2000)), None);
    assert!(needs_paste_guard(&"x".repeat(2001)).is_some());
}

/// The `TooLong` ceiling is configurable; breaks and controls confirm at
/// any length, and the default wrapper keeps the historical 2000.
#[test]
fn paste_guard_honors_a_configurable_length_limit() {
    assert_eq!(DEFAULT_PASTE_WARN_CHARS, 2000);
    // a lower limit confirms a shorter paste
    assert!(needs_paste_guard_with_limit(&"x".repeat(501), 500).is_some());
    assert_eq!(needs_paste_guard_with_limit(&"x".repeat(500), 500), None);
    assert_eq!(
        needs_paste_guard_with_limit(&"x".repeat(501), 500).map(|g| g.risk),
        Some(PasteRisk::TooLong)
    );
    // a higher limit lets a longer paste through
    assert_eq!(
        needs_paste_guard_with_limit(&"x".repeat(5000), 10_000),
        None
    );
    assert!(needs_paste_guard_with_limit(&"x".repeat(10_001), 10_000).is_some());
    // line breaks and controls still confirm well under the limit
    assert!(needs_paste_guard_with_limit("a\nb", 1_000_000).is_some());
    assert!(needs_paste_guard_with_limit("a\u{1b}b", 1_000_000).is_some());
    // the default wrapper is the historical limit
    assert_eq!(
        needs_paste_guard(&"x".repeat(2001)),
        needs_paste_guard_with_limit(&"x".repeat(2001), DEFAULT_PASTE_WARN_CHARS)
    );
}

/// Overrides and zero-width characters are not `is_control`. A confirmed
/// paste must not send them. LRM, RLM, and ALM are not in this set.
/// ZWJ and ZWNJ stay: shaping needs them.
#[test]
fn a_word_ends_at_the_punctuation_of_its_own_script() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    let size = TermSize { cols: 40, rows: 2 };
    for (line, col, word) in [
        ("你好，世界！", 0, "你好"),
        ("你好，世界！", 6, "世界"),
        ("هل وصلت؟ نعم، وصلت", 4, "وصلت"),
        ("שלום, עולם", 7, "עולם"),
        ("скажи «привет» мне", 8, "привет"),
        ("don’t stop", 1, "don’t"),
    ] {
        let mut t = Term::new(
            Config {
                semantic_escape_chars: word_breaks(),
                ..Config::default()
            },
            &size,
            VoidListener,
        );
        alacritty_terminal::vte::ansi::Processor::<
            alacritty_terminal::vte::ansi::StdSyncHandler,
        >::new()
        .advance(&mut t, line.as_bytes());
        let at = Point::new(Line(0), Column(col));
        t.selection = Some(Selection::new(SelectionType::Semantic, at, Side::Left));
        assert_eq!(t.selection_to_string().as_deref(), Some(word), "{line}");
    }
}

#[test]
fn paste_guard_flags_bidi_overrides_and_zero_width() {
    for (c, label) in [
        ('\u{200B}', "<ZWSP>"),
        ('\u{202A}', "<LRE>"),
        ('\u{202B}', "<RLE>"),
        ('\u{202C}', "<PDF>"),
        ('\u{202D}', "<LRO>"),
        ('\u{202E}', "<RLO>"),
        ('\u{2060}', "<WJ>"),
        ('\u{2066}', "<LRI>"),
        ('\u{2067}', "<RLI>"),
        ('\u{2068}', "<FSI>"),
        ('\u{2069}', "<PDI>"),
        ('\u{FEFF}', "<BOM>"),
    ] {
        let text = format!("ab{c}cd");
        assert_eq!(
            needs_paste_guard(&text).map(|g| g.risk),
            Some(PasteRisk::Control),
            "{label} must confirm"
        );
        assert_eq!(normalize_paste(&text, false), "abcd");
        assert_eq!(paste_preview(&text, 48), format!("ab{label}cd"));
    }
    assert_eq!(
        needs_paste_guard("a\u{200D}b\u{200C}c"),
        None,
        "ZWJ and ZWNJ stay"
    );
    assert_eq!(
        normalize_paste("a\u{200D}b\u{200C}c", false),
        "a\u{200D}b\u{200C}c"
    );
}

/// Arabic copied from the web is full of LRM, RLM, and ALM. Those marks
/// paste straight through. An override still stops for the card.
#[test]
fn arabic_with_lrm_and_rlm_pastes_without_a_card() {
    let text = "السلام\u{200E} عليكم\u{200F} و\u{061C}رحمة";
    assert_eq!(needs_paste_guard(text), None);
    assert_eq!(normalize_paste(text, false), text);
    for (c, label) in [
        ('\u{200E}', "<LRM>"),
        ('\u{200F}', "<RLM>"),
        ('\u{061C}', "<ALM>"),
    ] {
        let marked = format!("مرحبا{c}بك");
        assert_eq!(needs_paste_guard(&marked), None, "{label}");
        assert_eq!(normalize_paste(&marked, false), marked);
        // the card still draws the mark as text, so a mixed paste cannot
        // be reordered by a mark that did not itself open the card
        assert_eq!(paste_preview(&marked, 48), format!("مرحبا{label}بك"));
    }
    assert_eq!(
        needs_paste_guard("السلام\u{202E}عليكم").map(|g| g.risk),
        Some(PasteRisk::Control)
    );
    assert_eq!(normalize_paste("السلام\u{202E}عليكم", false), "السلامعليكم");
}

#[test]
fn dropped_paths_are_shell_ready() {
    use std::path::Path;
    // PowerShell literals, including a path with no spaces: an unquoted
    // `$` is not "safe enough".
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tools\app.exe"), "powershell.exe").as_deref(),
        Some(r"'C:\tools\app.exe' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\My Files\doc.txt"), "powershell.exe").as_deref(),
        Some(r"'C:\My Files\doc.txt' ")
    );
}

/// BAYAN-004: `$(…)`, `&`, and backticks must be literals, per shell.
#[test]
fn dropped_paths_are_quoted_for_the_running_shell() {
    use std::path::Path;
    // PowerShell expands `$(…)` and backticks inside double quotes, and
    // an unquoted path is worse. Single quotes, apostrophe doubled.
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "powershell.exe").as_deref(),
        Some(r"'C:\tmp\$(calc).txt' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\My Files\$(calc).txt"), "pwsh.exe -NoLogo").as_deref(),
        Some(r"'C:\My Files\$(calc).txt' ")
    );
    assert_eq!(
        dropped_path_arg(
            Path::new(r"C:\tmp\a`ncalc.txt"),
            "powershell.exe -NoProfile"
        )
        .as_deref(),
        Some(r"'C:\tmp\a`ncalc.txt' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\o'$(calc).txt"), "powershell.exe").as_deref(),
        Some(r"'C:\o''$(calc).txt' ")
    );
    // cmd: `&` is a separator until the path is quoted. `%` and `!` still
    // expand inside those quotes, so the drop is refused.
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\a&calc.exe"), "cmd.exe").as_deref(),
        Some("\"C:\\tmp\\a&calc.exe\" ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tools\app.exe"), "cmd.exe").as_deref(),
        Some(r#""C:\tools\app.exe" "#)
    );
    // `C:\` quoted naively is `"C:\"` — the backslash eats the quote.
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\"), "cmd.exe").as_deref(),
        Some(r#""C:\." "#)
    );
    assert_eq!(
        dropped_path_arg(
            Path::new(r"C:\tmp\a&calc.exe"),
            r"C:\Windows\System32\cmd.exe"
        )
        .as_deref(),
        Some(r#""C:\tmp\a&calc.exe" "#)
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\%COMSPEC%.txt"), "cmd.exe"),
        None
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\!PATH!.txt"), "cmd.exe"),
        None
    );
    // Git Bash and WSL are POSIX shells. `'\''` is the embedded apostrophe.
    let bash = r"C:\Program Files\Git\usr\bin\bash.exe --login -i";
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), bash).as_deref(),
        Some(r"'C:\tmp\$(calc).txt' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\o'brien.txt"), "wsl.exe -d Ubuntu").as_deref(),
        Some("'C:\\o'\\''brien.txt' ")
    );
    // an unknown program follows PowerShell quoting, not "no quotes"
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "elvish.exe").as_deref(),
        Some(r"'C:\tmp\$(calc).txt' ")
    );
    // CR/LF in a name would be Enter. Refuse for every shell.
    assert_eq!(
        dropped_path_arg(Path::new("C:\\tmp\\a\nb.txt"), "powershell.exe"),
        None
    );
    assert_eq!(
        dropped_path_arg(Path::new("C:\\tmp\\a\rb.txt"), "cmd.exe"),
        None
    );
    assert_eq!(
        dropped_path_arg(Path::new("C:\\tmp\\a\rb.txt"), "wsl.exe -d Ubuntu"),
        None
    );
}

/// PowerShell treats U+2018..=U+201B as `'`. Doubling them is the same
/// rule as the ASCII quote, including the unknown-shell fallback and the
/// oh-my-posh theme argument (both call `powershell_escape_single`).
#[test]
fn powershell_doubles_smart_single_quotes() {
    use std::path::Path;
    let name = "C:\\tmp\\a\u{2019};calc;\u{2019}.txt";
    let doubled = "'C:\\tmp\\a\u{2019}\u{2019};calc;\u{2019}\u{2019}.txt' ";
    assert_eq!(
        dropped_path_arg(Path::new(name), "powershell.exe").as_deref(),
        Some(doubled)
    );
    let mixed = format!(
        "C:\\tmp\\{}a{}b{}c{}.txt",
        '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'
    );
    for shell in ["powershell.exe", "pwsh.exe", "elvish.exe"] {
        let q = dropped_path_arg(Path::new(&mixed), shell).unwrap();
        for cp in ['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            assert_eq!(
                q.chars().filter(|c| *c == cp).count(),
                2,
                "{shell} left {cp:?} single in {q}"
            );
        }
    }
    // the theme path interpolates this into `--config '…'`
    assert_eq!(
        powershell_escape_single("D:\\themes\\o'night\u{2019}.omp.json"),
        "D:\\themes\\o''night\u{2019}\u{2019}.omp.json"
    );
}

/// `git-bash.exe` is bash. fish rejects `'\\''`. A full path to cmd.exe
/// is cmd, same as the bare name `shell_family` uses for the spawn branch.
#[test]
fn shell_family_quotes_git_bash_fish_and_cmd() {
    use std::path::Path;
    assert_eq!(
        shell_family(r"C:\Program Files\Git\git-bash.exe"),
        ShellFamily::Posix
    );
    assert_eq!(shell_family("notbash.exe"), ShellFamily::PowerShell);
    assert_eq!(
        shell_family(r"C:\Windows\System32\cmd.exe"),
        ShellFamily::Cmd
    );
    assert_eq!(shell_family("cmd.exe /K chcp 65001"), ShellFamily::Cmd);
    assert_eq!(shell_family("fish.exe"), ShellFamily::Fish);
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\o'brien.txt"), "git-bash.exe").as_deref(),
        Some("'C:\\o'\\''brien.txt' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\o'brien.txt"), "fish.exe").as_deref(),
        Some(r"'C:\\o\'brien.txt' ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\"), "fish.exe").as_deref(),
        Some(r"'C:\\' ")
    );
}

/// Fish collapses `\\` inside single quotes. Escaping the apostrophe
/// first makes `C:\d\';calc;#.txt` close the quote and run `calc`.
#[test]
fn fish_doubles_backslash_before_escaping_quote() {
    use std::path::Path;
    let attack = "C:\\d\\';calc;#.txt";
    let quoted = dropped_path_arg(Path::new(attack), "fish.exe").unwrap();
    assert_eq!(quoted, r"'C:\\d\\\';calc;#.txt' ");
    assert_eq!(fish_single_quote_value(&quoted), attack);
    // neighbours: apostrophe with no slash in front of it, a plain path,
    // and a drive root (the old `C:\.` rewrite is gone)
    for path in [r"C:\o'brien.txt", r"C:\tmp\file.txt", r"C:\"] {
        let q = dropped_path_arg(Path::new(path), "fish.exe").unwrap();
        assert_eq!(fish_single_quote_value(&q), path, "{q}");
    }
}

/// What fish single quotes mean: `\\` is one backslash, `\'` is one quote,
/// and a bare `'` would have closed the literal.
fn fish_single_quote_value(typed: &str) -> String {
    let s = typed.trim();
    assert!(s.starts_with('\'') && s.ends_with('\''), "{typed}");
    let body = &s[1..s.len() - 1];
    let mut out = String::new();
    let mut it = body.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            out.push(it.next().expect("dangling fish escape"));
        } else {
            assert_ne!(c, '\'', "quote closed early in {typed}");
            out.push(c);
        }
    }
    out
}

/// nushell raw strings, with enough `#` that a `'#` in the name cannot close it.
#[test]
fn nu_quotes_with_a_raw_string() {
    use std::path::Path;
    assert_eq!(shell_family("nu.exe"), ShellFamily::Nu);
    assert_eq!(shell_family(r"C:\Program Files\nu\nu.exe"), ShellFamily::Nu);
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\tmp\$(calc).txt"), "nu.exe").as_deref(),
        Some(r"r#'C:\tmp\$(calc).txt'# ")
    );
    let smart = "C:\\tmp\\a\u{2019};calc;\u{2019}.txt";
    assert_eq!(
        dropped_path_arg(Path::new(smart), "nu.exe").as_deref(),
        Some("r#'C:\\tmp\\a\u{2019};calc;\u{2019}.txt'# ")
    );
    // one hash would end the literal at `'#`
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\a'#calc.txt"), "nu.exe").as_deref(),
        Some(r"r##'C:\a'#calc.txt'## ")
    );
    assert_eq!(
        dropped_path_arg(Path::new(r"C:\o'brien.txt"), "nu.exe").as_deref(),
        Some(r"r#'C:\o'brien.txt'# ")
    );
}

/// Alt-screen and a shell that is not at its prompt must confirm. A drop
/// into a program that asked for bracketed paste is wrapped after quoting.
#[test]
fn drop_off_prompt_confirms_and_bracketed_wraps() {
    use std::path::Path;
    assert!(
        drop_needs_confirm(true, true, "safe", DEFAULT_PASTE_WARN_CHARS),
        "alt screen, even at a prompt mark"
    );
    assert!(
        drop_needs_confirm(false, false, "safe", DEFAULT_PASTE_WARN_CHARS),
        "no OSC 133 B"
    );
    assert!(
        !drop_needs_confirm(false, true, r"'C:\safe.txt' ", DEFAULT_PASTE_WARN_CHARS),
        "cooked prompt types immediately"
    );
    // RLO / ZWSP in the name would be stripped on the way to the shell
    // with no card. A prompt does not make that silent.
    let rlo = dropped_path_arg(Path::new("C:\\d\\a\u{202E}b.txt"), "powershell.exe").unwrap();
    assert!(
        drop_needs_confirm(false, true, &rlo, DEFAULT_PASTE_WARN_CHARS),
        "RLO at the prompt still confirms"
    );
    let zwsp = dropped_path_arg(Path::new("C:\\d\\a\u{200B}b.txt"), "cmd.exe").unwrap();
    assert!(drop_needs_confirm(
        false,
        true,
        &zwsp,
        DEFAULT_PASTE_WARN_CHARS
    ));
    let zwj = dropped_path_arg(Path::new("C:\\d\\a\u{200D}b.txt"), "powershell.exe").unwrap();
    assert!(
        !drop_needs_confirm(false, true, &zwj, DEFAULT_PASTE_WARN_CHARS),
        "ZWJ is part of the name"
    );
    // LRM / RLM / ALM do not confirm a paste. In a filename they still do.
    for mark in ['\u{200E}', '\u{200F}', '\u{061C}'] {
        let raw = format!("C:\\d\\a{mark}b.txt");
        let quoted = dropped_path_arg(Path::new(&raw), "powershell.exe").unwrap();
        assert!(
            drop_needs_confirm(false, true, &quoted, DEFAULT_PASTE_WARN_CHARS),
            "{mark:?} in a dropped name still confirms"
        );
    }
    let arg = dropped_path_arg(Path::new(r"C:\tmp\a&calc.exe"), "powershell.exe").unwrap();
    let wrapped = normalize_paste(&arg, true);
    assert!(wrapped.starts_with("\x1b[200~"), "{wrapped:?}");
    assert!(wrapped.ends_with("\x1b[201~"), "{wrapped:?}");
    assert!(wrapped.contains(r"'C:\tmp\a&calc.exe'"), "{wrapped:?}");
    assert_eq!(normalize_paste(&arg, false), arg);
}

#[test]
fn shell_choices_come_from_detection() {
    // The old contract was "the installed trio" and capped the list at 3.
    // Detection replaced it: Git Bash and every WSL distro now appear too,
    // so the cap is gone deliberately, not by accident.
    let c: Vec<String> = crate::shells::detect()
        .into_iter()
        .map(|s| s.command)
        .collect();
    assert_eq!(c[0], DEFAULT_SHELL, "PowerShell 5 leads (always present)");
    assert!(c.contains(&"cmd.exe".to_string()));
    let mut sorted = c.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        c.len(),
        "cycling must not repeat a shell: {c:?}"
    );
    // family detection drives the setup injection
    assert!(is_powershell("powershell.exe"));
    assert!(is_powershell(r"C:\Program Files\PowerShell\7\pwsh.exe"));
    assert!(!is_powershell("cmd.exe"));
    assert!(!is_powershell("nu.exe"));
    // the no-profile variant is still the PowerShell family: it must keep
    // UTF-8 setup and OSC 133 marks, or command lights die on that entry
    assert!(is_powershell("powershell.exe -NoProfile"));
}

#[test]
fn a_portable_profile_path_still_resolves() {
    // the regression this guards: making $PROFILE portable replaced an
    // absolute path with "$env:USERPROFILE\\..." — and the existence
    // check on that literal string always fails, silently dropping the
    // prompt theme with no error anywhere
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    assert!(!home.is_empty(), "test needs USERPROFILE");
    for form in [
        "$env:USERPROFILE\\.poshthemes\\kali.omp.json",
        "%USERPROFILE%\\.poshthemes\\kali.omp.json",
        "~\\.poshthemes\\kali.omp.json",
    ] {
        let out = expand_env(form);
        assert!(out.starts_with(&home), "{form} did not expand: {out}");
        assert!(
            !out.contains("$env:") && !out.contains('%'),
            "leftover: {out}"
        );
    }
    // an already-absolute path passes through untouched
    let abs = format!("{home}\\.poshthemes\\pure.omp.json");
    assert_eq!(expand_env(&abs), abs);
}

#[test]
fn the_launcher_directory_is_honoured_except_under_windows() {
    // a shortcut's "Start in" is the standard way to pick the open folder
    assert!(!is_under(r"C:\Users\Admin\Desktop", r"C:\Windows"));
    // ...but a process handed System32 must fall back, and Windows paths
    // are case-insensitive, so a plain starts_with would miss these
    assert!(is_under(r"C:\Windows\System32", r"C:\Windows"));
    assert!(is_under(r"c:\windows\system32", r"C:\Windows"));
    assert!(is_under(
        r"C:\WINDOWS\System32\WindowsPowerShell",
        r"c:\Windows"
    ));
    // the root itself counts as inside it
    assert!(is_under(r"C:\Windows", r"C:\Windows"));
    // a sibling that merely shares a prefix does NOT — the trap a naive
    // starts_with falls into
    assert!(!is_under(r"C:\WindowsApps\thing", r"C:\Windows"));
    // forward slashes normalise to the same answer
    assert!(is_under("C:/Windows/System32", r"C:\Windows"));
}

#[test]
fn command_lines_split_into_program_and_args() {
    // guards: CommandBuilder::new(whole_line) would try to spawn a program
    // literally named "powershell.exe -NoProfile"
    assert_eq!(split_command("cmd.exe"), ("cmd.exe".into(), vec![]));
    assert_eq!(
        split_command("powershell.exe -NoProfile"),
        ("powershell.exe".into(), vec!["-NoProfile".to_string()])
    );
    assert_eq!(
        split_command(r"C:\PROGRA~1\Git\usr\bin\bash.exe --login -i"),
        (
            r"C:\PROGRA~1\Git\usr\bin\bash.exe".into(),
            vec!["--login".to_string(), "-i".to_string()]
        )
    );
    assert_eq!(
        split_command("wsl.exe -d Ubuntu"),
        (
            "wsl.exe".into(),
            vec!["-d".to_string(), "Ubuntu".to_string()]
        )
    );
    // a program path WITH spaces must survive: splitting on the first
    // space would yield "C:\Program" and break is_powershell
    assert_eq!(
        split_command(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        (r"C:\Program Files\PowerShell\7\pwsh.exe".into(), vec![])
    );
    // BAYAN-016: ".exe" inside a directory name is not the boundary
    let none = |_: &str| false;
    assert_eq!(
        split_command_with(r"C:\tools\app.exe.d\run.exe -x", none),
        (r"C:\tools\app.exe.d\run.exe".into(), vec!["-x".to_string()])
    );
    // an argument ending in .exe stays an argument for a bare program…
    assert_eq!(
        split_command_with(r"pwsh.exe -File C:\x\setup.exe", none),
        (
            "pwsh.exe".into(),
            vec!["-File".to_string(), r"C:\x\setup.exe".to_string()]
        )
    );
    // …and for a path program that exists
    let only = |p: &str| p == r"C:\Program Files\A B\run.exe";
    assert_eq!(
        split_command_with(r"C:\Program Files\A B\run.exe C:\y\z.exe", only),
        (
            r"C:\Program Files\A B\run.exe".into(),
            vec![r"C:\y\z.exe".to_string()]
        )
    );
    // a spaced path whose first ".exe word" does not exist: the later
    // existing one is the program
    let later = |p: &str| p == r"C:\My.exe Tools\real.exe";
    assert_eq!(
        split_command_with(r"C:\My.exe Tools\real.exe --go", later),
        (r"C:\My.exe Tools\real.exe".into(), vec!["--go".to_string()])
    );
    // every detected shell splits to a real program
    for c in crate::shells::detect().into_iter().map(|s| s.command) {
        let (prog, _) = split_command(&c);
        assert!(
            prog.to_lowercase().ends_with(".exe"),
            "bad program in {c:?}"
        );
    }
}

#[test]
fn regex_escape_makes_literals() {
    assert_eq!(regex_escape("a.b*c"), r"a\.b\*c");
    assert_eq!(regex_escape("plain"), "plain");
    assert_eq!(regex_escape("x(1)[2]{3}"), r"x\(1\)\[2\]\{3\}");
}

#[test]
fn select_all_covers_the_whole_retained_buffer() {
    use alacritty_terminal::index::Point;
    let (mut t, mut p, _, _) = test_term();
    p.advance(
        &mut t,
        b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight",
    );
    assert!(t.grid().history_size() > 0, "the fixture must scroll");
    select_all_term(&mut t);
    let range = t.selection.as_ref().unwrap().to_range(&t).unwrap();
    assert_eq!(range.start, Point::new(t.topmost_line(), Column(0)));
    assert_eq!(range.end, Point::new(t.bottommost_line(), t.last_column()));
    let text = t.selection_to_string().unwrap();
    assert!(text.starts_with("one"), "history is included: {text:?}");
    assert!(
        text.contains("eight"),
        "the live screen is included: {text:?}"
    );
    assert!(!t.selection.as_ref().unwrap().is_empty());
}

/// A wheel scroll during a held drag must not lose the selection: the
/// anchor stays fixed in history, and the endpoint re-maps through the
/// NEW display offset when the drag extends in the scrolled viewport.
#[test]
fn wheel_scroll_keeps_the_selection_anchor_and_the_endpoint_follows() {
    use alacritty_terminal::index::{Line, Point, Side};
    use alacritty_terminal::selection::SelectionType;
    let (session, _) = Session::headless(TermSize { cols: 20, rows: 10 }, crate::test_proxy(), 0);
    // 30 lines into a 10-row grid: 20 lines of scrollback history.
    {
        let mut t = session.test_term();
        let mut processor: Processor = Processor::new();
        for i in 0..30 {
            processor.advance(&mut *t, format!("line {i}\r\n").as_bytes());
        }
    }
    assert_eq!(
        session.scroll_facts().offset,
        0,
        "the view starts at the bottom"
    );
    // Press at viewport row 5, column 3: anchor Line(5). A non-zero
    // column keeps the anchor's own line inside the range when the drag
    // reverses above it (a Left side at column 0 would exclude the cell).
    let anchor = session.start_selection(SelectionType::Simple, 5, 3, Side::Left);
    assert_eq!(anchor, Point::new(Line(5), Column(3)));
    // a few cells of drag so the selection is a real range, not a point
    session.extend_selection_drag(5, 6, Side::Left, None);
    // Wheel up three lines: the selection survives, the anchor unmoved.
    session.scroll_display_by(3);
    assert_eq!(session.scroll_facts().offset, 3);
    let sel = session
        .selection()
        .expect("the selection survives the scroll");
    {
        let t = session.test_term();
        let range = sel.to_range(&t).expect("a non-empty range");
        assert_eq!(range.start, anchor, "the anchor stays fixed in history");
    }
    // Drag-extend at viewport row 2 in the scrolled view: the endpoint
    // maps through the NEW offset to absolute Line(-1), a history line.
    session.extend_selection_drag(2, 0, Side::Left, None);
    let sel = session.selection().expect("the selection is still live");
    let t = session.test_term();
    let range = sel.to_range(&t).expect("a multi-line range");
    assert_eq!(range.start, Point::new(Line(-1), Column(0)));
    assert_eq!(range.end.line, Line(5));
    assert!(
        range.start.line < Line(0),
        "the endpoint reached into history: {range:?}"
    );
}

/// Scrolling back down during the same drag keeps working: the endpoint
/// follows the viewport back toward the live screen.
#[test]
fn scrolling_back_to_the_bottom_keeps_the_drag_alive() {
    use alacritty_terminal::index::{Line, Side};
    use alacritty_terminal::selection::SelectionType;
    let (session, _) = Session::headless(TermSize { cols: 20, rows: 10 }, crate::test_proxy(), 0);
    {
        let mut t = session.test_term();
        let mut processor: Processor = Processor::new();
        for i in 0..30 {
            processor.advance(&mut *t, format!("line {i}\r\n").as_bytes());
        }
    }
    let anchor = session.start_selection(SelectionType::Simple, 5, 3, Side::Left);
    session.extend_selection_drag(5, 6, Side::Left, None);
    session.scroll_display_by(3);
    assert_eq!(session.scroll_facts().offset, 3);
    session.extend_selection_drag(2, 0, Side::Left, None);
    // back to the bottom, then extend at viewport row 8
    session.scroll_display_by(-3);
    assert_eq!(session.scroll_facts().offset, 0, "back at the bottom");
    session.extend_selection_drag(8, 3, Side::Left, None);
    let sel = session.selection().expect("the selection is still live");
    let t = session.test_term();
    let range = sel.to_range(&t).expect("a multi-line range");
    assert_eq!(range.start, anchor);
    assert_eq!(range.end.line, Line(8));
}

use alacritty_terminal::event::VoidListener;

#[test]
fn find_locates_the_first_full_match() {
    let esc = |s: &str| s.replace('E', "\x1b").into_bytes();
    assert_eq!(find(&esc("abE]52;x"), &esc("E]52;")), Some(2));
    assert_eq!(
        find(&esc("EEE]5E]52;"), &esc("E]52;")),
        Some(5),
        "repeated first bytes"
    );
    assert_eq!(
        find(&esc("xE]52"), &esc("E]52;")),
        None,
        "cut short at the end"
    );
    assert_eq!(find(b"ab", b"abc"), None, "needle longer than the haystack");
    assert_eq!(
        find(&esc("E]52;"), &esc("E]52;")),
        Some(0),
        "the whole haystack"
    );
    assert_eq!(find(b"", b"a"), None);
    assert_eq!(find(b"abc", b""), None);
}

fn test_term() -> (Term<VoidListener>, Processor, SessionMeta, Vec<u8>) {
    let size = TermSize { cols: 40, rows: 6 };
    // An empty nonce trusts nothing. Tests that want a prompt mark
    // carry this value in the OSC 133 payload.
    let meta = SessionMeta {
        prompt_nonce: "n0nce".into(),
        ..SessionMeta::default()
    };
    (
        Term::new(Config::default(), &size, VoidListener),
        Processor::new(),
        meta,
        Vec::new(),
    )
}

const BSU: &[u8] = b"\x1b[?2026h";

fn first_row(t: &Term<VoidListener>) -> String {
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    (0..t.columns())
        .map(|c| row[Column(c)].c)
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[test]
fn a_sync_update_without_its_end_is_held_until_the_deadline() {
    let (mut t, mut p, mut meta, _) = test_term();
    p.advance(&mut t, BSU);
    p.advance(&mut t, b"held");
    let deadline = p.sync_timeout().sync_timeout().expect("BSU set a deadline");
    let early = deadline - std::time::Duration::from_millis(1);
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, early),
        Some(deadline)
    );
    assert_eq!(first_row(&t), "", "nothing is drawn before the deadline");
}

#[test]
fn a_sync_update_without_its_end_is_flushed_after_the_deadline() {
    let (mut t, mut p, mut meta, _) = test_term();
    p.advance(&mut t, BSU);
    p.advance(&mut t, b"frozen");
    let deadline = p.sync_timeout().sync_timeout().unwrap();
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    assert_eq!(first_row(&t), "frozen");
    // the parser is out of the update: later bytes draw at once
    p.advance(&mut t, b"!");
    assert_eq!(first_row(&t), "frozen!");
    assert_eq!(p.sync_timeout().sync_timeout(), None);
}

struct Watched {
    t: Arc<FairMutex<Term<VoidListener>>>,
    p: Arc<Mutex<Processor>>,
    tx: mpsc::Sender<Instant>,
    handle: std::thread::JoinHandle<()>,
    flushed: mpsc::Receiver<ChunkOutput>,
}

fn watched() -> Watched {
    let (t, p, meta, _) = test_term();
    let (t, p) = (Arc::new(FairMutex::new(t)), Arc::new(Mutex::new(p)));
    let meta = Arc::new(Mutex::new(meta));
    let (flushed_tx, flushed) = mpsc::channel();
    let (tx, handle) = spawn_sync_watchdog(
        Arc::clone(&t),
        Arc::clone(&meta),
        Arc::clone(&p),
        Arc::default(),
        move |out| {
            let _ = flushed_tx.send(out);
        },
    );
    Watched {
        t,
        p,
        tx,
        handle,
        flushed,
    }
}

impl Watched {
    /// The reader's side: feed under the locks, then report the deadline.
    fn feed(&self, b: &[u8]) -> Option<Instant> {
        let mut t = self.t.lock();
        let mut p = self.p.lock_or_recover();
        p.advance(&mut *t, b);
        let deadline = p.sync_timeout().sync_timeout();
        if let Some(d) = deadline {
            self.tx.send(d).unwrap();
        }
        deadline
    }

    fn row(&self) -> String {
        first_row(&self.t.lock())
    }

    fn wait_for(&self, text: &str) {
        let give_up = Instant::now() + std::time::Duration::from_secs(5);
        while self.row() != text {
            let left = give_up.saturating_duration_since(Instant::now());
            assert!(
                self.flushed.recv_timeout(left).is_ok(),
                "no flush drew {text:?}"
            );
        }
    }
}

#[test]
fn the_watchdog_flushes_a_stalled_update_with_no_further_output() {
    let w = watched();
    w.feed(b"\x1b[?2026hstalled");
    assert_eq!(w.row(), "");
    w.wait_for("stalled");
}

#[test]
fn the_watchdog_waits_for_a_deadline_a_second_begin_moved() {
    let w = watched();
    let first = w.feed(BSU).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    // a second BSU inside the update restarts its 150 ms
    let second = w.feed(b"\x1b[?2026hlate").unwrap();
    assert!(second > first);
    std::thread::sleep(
        first.saturating_duration_since(Instant::now()) + std::time::Duration::from_millis(20),
    );
    // read, then look at the clock: a read before the moved deadline
    // must still be empty, whatever the scheduler did
    let row = w.row();
    if Instant::now() < second {
        assert_eq!(row, "", "flushed at the first deadline");
    }
    w.wait_for("late");
}

#[test]
fn the_watchdog_ends_with_the_reader() {
    let Watched { tx, handle, .. } = watched();
    drop(tx);
    handle.join().expect("the watchdog exits cleanly");
}

fn screen_has(t: &Term<VoidListener>, needle: &str) -> bool {
    let mut text = String::new();
    for line in 0..t.screen_lines() {
        let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
        for col in 0..t.columns() {
            text.push(row[Column(col)].c);
        }
    }
    text.contains(needle)
}

fn grid_chars(t: &Term<VoidListener>) -> String {
    let mut text = String::new();
    for line in 0..t.screen_lines() {
        let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
        for col in 0..t.columns() {
            let cell = &row[Column(col)];
            let fg = &cell.fg;
            let ch = cell.c;
            text.push_str(&format!("{fg:?}:{ch}"));
        }
        text.push('\n');
    }
    let cur = t.grid().cursor.point;
    let line = cur.line.0;
    let col = cur.column.0;
    text.push_str(&format!("@{line}:{col}"));
    text
}

/// Ctrl+F: literal search from the bottom of the grid upward.
fn search_has(t: &mut Term<VoidListener>, query: &str) -> bool {
    use alacritty_terminal::index::{Direction, Line, Point, Side};
    use alacritty_terminal::term::search::RegexSearch;
    let Ok(mut rs) = RegexSearch::new(&regex_escape(query)) else {
        return false;
    };
    let origin = Point::new(
        Line(t.screen_lines() as i32 - 1),
        Column(t.columns().saturating_sub(1)),
    );
    t.search_next(&mut rs, origin, Direction::Left, Side::Right, None)
        .is_some()
}

#[test]
fn echoed_output_stays_held_until_esu_or_the_sync_timeout() {
    // The reader path, not a bare `advance`: keystroke echo that
    // arrives inside an open update stays off the grid until ESU.
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026h");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"typed");
    assert!(!screen_has(&t, "typed"));
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
    assert!(screen_has(&t, "typed"));
    assert!(p.sync_timeout().sync_timeout().is_none());

    // Same echo, ESU never arrives: the deadline flush shows it,
    // and no further byte is fed before that flush.
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hecho");
    assert!(!screen_has(&t, "echo"));
    let deadline = p.sync_timeout().sync_timeout().expect("open update");
    assert_eq!(
        expire_sync_update(
            &mut p,
            &mut t,
            &mut meta,
            deadline - std::time::Duration::from_millis(1),
        ),
        Some(deadline)
    );
    assert!(!screen_has(&t, "echo"));
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    assert!(screen_has(&t, "echo"));
}

#[test]
fn forced_flush_recomputes_scp_and_saved_cursor_on_the_right_row() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    // A save outside the update. Applying DECSC too early would leave
    // this point in place; applying SCP against this cursor (row 4,
    // column 4) would stamp row 5 instead of the held motion's row.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[5;5H\x1b7");
    assert_eq!(t.grid().saved_cursor.point.line.0, 4);
    assert_eq!(t.grid().saved_cursor.point.column.0, 4);
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?2026h\x1b[1;1H\x1b7\r\n\x1b[2 kMARK\x1b8",
    );
    assert_eq!(t.grid().saved_cursor.point.line.0, 4);
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Default
    );
    assert!(!screen_has(&t, "MARK"));
    let deadline = p.sync_timeout().sync_timeout().expect("open update");
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    assert_eq!(
        meta.bidi.direction_at(0),
        crate::bidi_ctl::ParagraphDir::Default
    );
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Rtl
    );
    let mark = &t.grid()[alacritty_terminal::index::Line(1)];
    assert_eq!(mark[Column(0)].c, 'M');
    assert_eq!(t.grid().cursor.point.line.0, 0);
    assert_eq!(t.grid().cursor.point.column.0, 0);
    assert_eq!(t.grid().saved_cursor.point.line.0, 0);
    assert_eq!(t.grid().saved_cursor.point.column.0, 0);
}

#[test]
fn a_finished_sync_pair_matches_the_bytes_without_the_bracket() {
    let paired = b"A\x1b[31m\x1b[?2026h\x1b[32mB\x1b[0mC\x1b[?2026lD";
    let plain = b"A\x1b[31m\x1b[32mB\x1b[0mCD";
    let (mut with, mut pw, mut mw, mut cw) = test_term();
    let (mut without, mut po, mut mo, mut co) = test_term();
    process_chunk(&mut pw, &mut with, &mut mw, &mut cw, paired);
    process_chunk(&mut po, &mut without, &mut mo, &mut co, plain);
    assert!(pw.sync_timeout().sync_timeout().is_none());
    assert!(mw.sync_bidi.is_empty());
    assert_eq!(grid_chars(&with), grid_chars(&without));
}

#[test]
fn scrollback_and_search_work_while_a_sync_is_open() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    for i in 0..12 {
        let line = format!("row{i} needle\r\n");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
    }
    assert!(t.grid().history_size() > 0);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hHIDDEN");
    assert!(p.sync_timeout().sync_timeout().is_some());
    assert!(!screen_has(&t, "HIDDEN"));
    assert!(search_has(&mut t, "needle"), "Ctrl+F still sees the grid");
    assert!(!search_has(&mut t, "HIDDEN"));
    let before = t.grid().display_offset();
    t.scroll_display(Scroll::Delta(2));
    assert!(t.grid().display_offset() > before);
    assert!(search_has(&mut t, "needle"));
    t.scroll_display(Scroll::Bottom);
    assert_eq!(t.grid().display_offset(), 0);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
    assert!(screen_has(&t, "HIDDEN"));
    assert!(search_has(&mut t, "HIDDEN"));
}

/// Counting evicted lines parks the view one line up while a read is
/// parsed. A read that opened the alternate screen left the primary one
/// parked: after `less` or `vim` the view stood still while output went on
/// below it, and every mark moved by the length of the scrollback.
#[test]
fn leaving_the_alternate_screen_follows_the_output_again() {
    for one_read in [false, true] {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut Term<VoidListener>, bytes: &[u8]| {
            process_chunk(&mut p, t, &mut meta, &mut carry, bytes);
            meta.evicted
        };
        for i in 0..12 {
            feed(&mut t, format!("row{i}\r\n").as_bytes());
        }
        let history = t.grid().history_size();
        assert!(history > 0);
        let evicted = if one_read {
            feed(&mut t, b"\x1b[?1049h\x1b[2JFULL\x1b[?1049l")
        } else {
            assert_eq!(feed(&mut t, b"\x1b[?1049h\x1b[2JFULL"), 0, "entering");
            feed(&mut t, b"\x1b[?1049l")
        };
        assert_eq!(evicted, 0, "nothing was dropped");
        assert_eq!(t.grid().history_size(), history);
        assert_eq!(t.grid().display_offset(), 0, "the view is at the bottom");
        feed(&mut t, b"after\r\nleaving");
        assert_eq!(t.grid().display_offset(), 0);
        assert!(screen_has(&t, "leaving"));
    }
}

/// A view the user scrolled up stays where it was across `less`.
#[test]
fn a_scrolled_view_survives_the_alternate_screen() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    for i in 0..20 {
        let line = format!("row{i}\r\n");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
    }
    t.scroll_display(Scroll::Delta(3));
    for bytes in [&b"\x1b[?1049hFULL"[..], b"more", b"\x1b[?1049l"] {
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
    }
    assert_eq!(t.grid().display_offset(), 3);
    assert_eq!(meta.evicted, 0);
}

/// Lines that leave a full scrollback count, also when the read that
/// pushes them out closes the alternate screen first.
#[test]
fn lines_dropped_in_the_read_that_leaves_the_alternate_screen_count() {
    let run = |alt: bool| {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        t.set_options(alacritty_terminal::term::Config {
            scrolling_history: 10,
            ..Default::default()
        });
        let mut feed = |bytes: &[u8]| process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
        feed("x\r\n".repeat(60).as_bytes());
        if alt {
            feed(b"\x1b[?1049h");
        }
        let mut last = if alt {
            b"\x1b[?1049l".to_vec()
        } else {
            Vec::new()
        };
        last.extend_from_slice(b"y\r\ny\r\ny\r\n");
        feed(&last);
        meta.evicted
    };
    assert!(run(false) > 0);
    assert_eq!(run(true), run(false));
}

fn screen_flat(t: &Term<VoidListener>) -> String {
    let mut text = String::new();
    for line in 0..t.screen_lines() {
        let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
        for col in 0..t.columns() {
            text.push(row[Column(col)].c);
        }
        text.push('\n');
    }
    text
}

#[test]
fn an_update_too_long_to_hold_leaves_the_mirror() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026h");
    let part = vec![b'A'; 1 << 16];
    let mut last = part.clone();
    last.extend_from_slice(b"\x1b[?2026hBBBBBBBBBB");
    for _ in 0..40 {
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, &last);
        assert_eq!(meta.sync_mirror.len(), p.sync_bytes_count());
    }
}

#[test]
fn esu_then_bsu_in_one_chunk_does_not_replay_the_old_frame() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    // Ten bytes, so a new ten-byte buffer does not change the count.
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?2026hAAAAAAAAAA",
    );
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?2026l\x1b[?2026hBBBBBBBBBB",
    );
    assert!(
        screen_flat(&t).contains("AAAAAAAAAA"),
        "closing the first frame paints it"
    );
    assert!(
        !screen_flat(&t).contains("BBBBBBBBBB"),
        "the new frame stays held"
    );
    assert!(
        !meta.sync_mirror.windows(10).any(|w| w == b"AAAAAAAAAA"),
        "the mirror dropped the old frame"
    );
    assert!(
        meta.sync_mirror.windows(10).any(|w| w == b"BBBBBBBBBB"),
        "the mirror kept the new frame"
    );
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
    let deadline = p.sync_timeout().sync_timeout().expect("second frame");
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    let flat = screen_flat(&t);
    assert_eq!(
        flat.matches("AAAAAAAAAA").count(),
        1,
        "the old frame was not replayed"
    );
    assert_eq!(
        flat.matches("BBBBBBBBBB").count(),
        1,
        "the new frame is intact"
    );
    assert!(flat.contains("AAAAAAAAAABBBBBBBBBB"));
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Rtl
    );
}

#[test]
fn esu_while_scp_is_deferred_does_not_draw_the_frame_twice() {
    // No CUP: a second draw continues after the first and the row
    // becomes ABAB. Home would paint the copy on top of the original.
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026hAB");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
    assert_eq!(meta.sync_bidi.len(), 1, "the mark waits for the flush");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2026l");
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    let text: String = (0..8).map(|c| row[Column(c)].c).collect();
    assert_eq!(text, "AB      ");
    assert_eq!(
        meta.bidi.direction_at(0),
        crate::bidi_ctl::ParagraphDir::Default
    );
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Rtl
    );
}

#[test]
fn forced_flush_keeps_an_arabic_line_with_its_scp_mark() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        "\x1b[?2026h\r\n\x1b[2 kمرحبا".as_bytes(),
    );
    let deadline = p.sync_timeout().sync_timeout().expect("open update");
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    let row = &t.grid()[alacritty_terminal::index::Line(1)];
    let text: String = (0..5).map(|c| row[Column(c)].c).collect();
    assert_eq!(text, "مرحبا");
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Rtl
    );
    assert_eq!(
        meta.bidi.direction_at(0),
        crate::bidi_ctl::ParagraphDir::Default
    );
}

#[test]
fn forced_flush_after_resize_stamps_scp_on_the_new_grid() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.running_cmd = "app".into();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?2026hHELLO\r\n",
    );
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[2 k");
    // Same order as Session::resize: reflow, then drop stamps that
    // named the old rows. The flush recomputes the mark.
    t.resize(TermSize { cols: 20, rows: 10 });
    meta.bidi_mut().on_resize();
    let deadline = p.sync_timeout().sync_timeout().expect("open update");
    assert_eq!(
        expire_sync_update(&mut p, &mut t, &mut meta, deadline),
        None
    );
    let flat = screen_flat(&t);
    assert_eq!(flat.matches("HELLO").count(), 1);
    assert_eq!(
        meta.bidi.direction_at(1),
        crate::bidi_ctl::ParagraphDir::Rtl
    );
}

#[test]
fn ris_is_flagged_even_when_focus_mode_comes_back() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    // RIS, then 1004 in the same read. The final mode has focus
    // reporting; the router still has to forget the previous CSI I.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1bc\x1b[?1004h");
    assert!(meta.saw_ris);
    assert!(t.mode().contains(TermMode::FOCUS_IN_OUT));
}

/// The scanners step over inert sequences together (`esc::next_live`).
/// Each must still answer as if it had looked at every position.
#[test]
fn scanners_that_skip_inert_sequences_miss_nothing() {
    let pieces: &[&[u8]] = &[
        b"text ",
        "عربي ".as_bytes(),
        b"\x1b[31m",
        b"\x1b[38;5;196m",
        b"\x1b[5;10H",
        b"\x1b[>4;1m",
        b"\x1bc",
        b"\x1b\x00c",
        b"\x1b[?1049h",
        b"\x1b[?47;1l",
        b"\x1b[2J",
        b"\x1b[K",
        b"\x1b[?u",
        b"\x1b[>1u",
        b"\x1b[?\x00u",
        b"\x1b]0;t\x07",
        b"\x1b",
        b"[",
        b"3",
        b"\x18",
        b"h",
    ];
    let mut rng = 0xB1A5_u64;
    let mut next = move |n: usize| {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((rng >> 33) as usize) % n
    };
    let (mut ris, mut alt, mut kitty) = (0, 0, 0);
    for _ in 0..3000 {
        let data: Vec<u8> = (0..1 + next(8))
            .flat_map(|_| pieces[next(pieces.len())].iter().copied())
            .collect();
        let every = || 0..data.len();
        let want = every().any(|i| ris_at(&data, i).is_some());
        assert_eq!(contains_ris(&data), want, "RIS in {data:?}");
        ris += usize::from(want);

        let want = every().any(|i| {
            data[i..].starts_with(b"\x1b[") && matches!(scan_csi_alt(&data, i), Some((_, true)))
        });
        assert_eq!(
            contains_alt_screen_csi(&data),
            want,
            "alt screen in {data:?}"
        );
        alt += usize::from(want);

        let want = every().find(|&i| kitty_seq_at(&data, i).is_some());
        assert_eq!(
            next_kitty_seq(&data, 0),
            want.unwrap_or(data.len()),
            "kitty in {data:?}"
        );
        kitty += usize::from(want.is_some());
    }
    assert!(
        ris > 100 && alt > 100 && kitty > 100,
        "the streams must contain the sequences: {ris} {alt} {kitty}"
    );
}

#[test]
fn carry_holds_back_split_sequences() {
    // split CSI
    assert_eq!(incomplete_tail_start(b"abc\x1b[1;5"), 3);
    // complete CSI: nothing carried
    let csi = b"abc\x1b[1;5C";
    assert_eq!(incomplete_tail_start(csi), csi.len());
    // unterminated OSC: carried from its opener
    assert_eq!(incomplete_tail_start(b"xy\x1b]133;"), 2);
    // OSC ending in a bare ESC (split ESC-\ terminator): from the opener
    assert_eq!(incomplete_tail_start(b"xy\x1b]9;9;C:\\U\x1b"), 2);
    // BEL-terminated OSC is complete
    let done = b"xy\x1b]133;A\x07z";
    assert_eq!(incomplete_tail_start(done), done.len());
    // plain text carries nothing
    assert_eq!(incomplete_tail_start(b"hello"), 5);
}

#[test]
fn osc133_split_across_reads_still_marks_the_prompt() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"PS> \x1b]133;");
    assert!(!meta.at_prompt, "marker not complete yet");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"B;n0nce\x07");
    assert!(meta.at_prompt);
    assert_eq!(meta.prompt_col, Some(4)); // input begins after "PS> "
}

#[test]
fn osc133_with_no_payload_does_not_panic() {
    // The terminator right after `133;` left the exit-code slice
    // starting one past its end, and any program could kill the
    // pane's reader thread with these bytes.
    for seq in [
        &b"\x1b]133;\x07"[..],
        b"\x1b]133;\x1b\\",
        b"x\x1b]133;\x07y",
    ] {
        let marks = find_osc133(seq, "");
        assert_eq!(marks.len(), 1, "{seq:?}");
        let (s, e, _, exit, _) = marks[0];
        assert!(s < e && e <= seq.len(), "{seq:?}");
        assert_eq!(exit, None, "{seq:?}");
    }
    // the full path a PTY read takes, with output after the mark
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]133;\x07ok");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]133;\x1b\\ok");
    // a normal D mark still reads its exit code
    let marks = find_osc133(b"\x1b]133;D;3\x07", "");
    assert_eq!(marks[0].3, Some(3));
}

#[test]
fn osc133_ended_by_a_bare_esc_does_not_swallow_output() {
    // vte ends an OSC at any ESC. A mark left open that way must not
    // stretch to a later BEL and hide the text in between.
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A\x1b[31mX\x07",
    );
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    assert_eq!(row[Column(0)].c, 'X');
}

#[test]
fn command_capture_reads_the_typed_line() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"> \x1b]133;B;n0nce\x07",
    );
    // the shell echoes what the user typed
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"claude --continue");
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.running_cmd, "claude --continue");
    assert!(!meta.at_prompt);
    // OSC 133 D (command finished) clears it
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;D;0;n0nce\x07",
    );
    assert!(meta.running_cmd.is_empty());
    let history = meta.commands.unique_recent(1);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].command, "claude --continue");
    assert_eq!(history[0].exit, Some(0));
}

/// The suggestions keep what cmd or a proven prompt was given, and not
/// what is entered while a program runs in cmd, whatever marks it prints.
#[test]
fn suggestions_keep_only_what_the_shell_was_given() {
    const CMD: &str = "\x1b]133;A\x1b\\C:\\>\x1b]133;B;cwd=C:\\\x1b\\";
    const BARE: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";
    const PROVEN: &str = "\x1b]133;A;n0nce\x07PS> \x1b]133;B;n0nce\x07";
    for (prompt, busy, kept) in [
        (CMD, false, true),
        (CMD, true, false),
        (BARE, false, false),
        (BARE, true, false),
        (PROVEN, false, true),
        (PROVEN, true, true),
    ] {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let bytes = format!("{prompt}git status");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes.as_bytes());
        let (term, meta) = (FairMutex::new(t), Mutex::new(meta));
        capture_command(&term, &meta, || busy, false);
        let meta = meta.lock_or_recover();
        let typed: Vec<_> = meta.submitted.iter().map(|e| e.typed.as_str()).collect();
        let expected: &[&str] = if kept { &["git status"] } else { &[] };
        assert_eq!(typed, expected, "{prompt:?} busy: {busy}");
        // the rest of what Enter does is as before
        assert_eq!(meta.closing_ends(), "git status");
    }
}

#[test]
fn command_capture_keeps_wrapped_claude_commands() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"PS C:\\a-very-long-directory> \x1b]133;B;n0nce\x07",
    );
    let command = format!("claude --safe-mode {}", "x".repeat(90));
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, command.as_bytes());
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.running_cmd, command);
    assert!(crate::bidi::cmd_is_claude(&meta.running_cmd));
}

#[test]
fn interactive_claude_cleans_shell_prefix_once_after_new_header() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"Claude Code vOLD\r\n> \x1b]133;B;n0nce\x07claude",
    );
    capture_command_core(&t, &mut meta);
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\r\n\x1b[?2004hloading",
    );
    assert!(!ev.clean_claude, "an old header must not trigger cleanup");
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\r\nClaude Co");
    assert!(!ev.clean_claude);
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"de v2.1.311");
    assert!(ev.clean_claude);
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\r\nClaude Code v2.1.311",
    );
    assert!(!ev.clean_claude, "cleanup must never loop on redraw");

    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"> \x1b]133;B;n0nce\x07claude --print hello",
    );
    capture_command_core(&t, &mut meta);
    assert!(meta.clean_claude_after.is_none());
}

#[test]
fn resumed_claude_cleans_shell_prefix_without_a_startup_header() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"PS> \x1b]133;B;n0nce\x07claude --resume test-session",
    );
    capture_command_core(&t, &mut meta);
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        "\r\n\x1b[?2004hResumed conversation\r\n──────────\r\n>\u{a0}".as_bytes(),
    );
    assert!(
        ev.clean_claude,
        "a resumed input frame must not require a version banner"
    );
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b" redraw");
    assert!(!ev.clean_claude, "redraw is requested only once");
}

/// cmd's marks have no nonce, and Claude's Arabic was drawn reversed
/// there. The command behind them decides the drawing and nothing else.
#[test]
fn claude_is_recognised_at_a_cmd_prompt_without_trusting_it() {
    const PROMPT: &[u8] = b"\r\n\x1b]133;A\x1b\\C:\\>\x1b]133;B\x1b\\";
    let run = |typed: &[u8]| {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, PROMPT);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, typed);
        capture_command_core(&t, &mut meta);
        (t, p, meta, carry)
    };
    for other in [
        &b"wsl"[..],
        b"ssh box",
        b"vim claude.py",
        b"git log claude",
        b"",
    ] {
        assert!(!run(other).2.claude_running(), "{other:?}");
    }
    let (mut t, mut p, mut meta, mut carry) = run(b"claude --continue");
    assert!(meta.claude_running());
    assert_eq!(meta.claude_from_abs, Some(2), "the row below the prompt");
    assert!(meta.running_cmd.is_empty() && !meta.at_prompt && !meta.cmd_pending);
    assert!(
        meta.clean_claude_after.is_none(),
        "no key is sent on a hint"
    );
    // Enter inside Claude changes nothing; the next prompt ends it
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\r\nvim");
    capture_command_core(&t, &mut meta);
    assert!(meta.claude_running());
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, PROMPT);
    assert!(!meta.claude_running());
    assert_eq!(meta.claude_from_abs, None);
}

/// Closing a cmd pane with a program in it asks first: cmd's marks prove
/// nothing, but they do say that a command was typed and is not back.
#[test]
fn closing_asks_about_a_command_typed_at_a_cmd_prompt() {
    const PROMPT: &[u8] = b"\r\n\x1b]133;A\x1b\\C:\\>\x1b]133;B\x1b\\";
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
        process_chunk(&mut p, t, meta, &mut carry, b);
    };
    feed(&mut t, &mut meta, PROMPT);
    assert_eq!(meta.closing_ends(), "", "an idle prompt");
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.closing_ends(), "", "Enter on an empty line");
    for typed in ["claude --continue", "npm run dev"] {
        feed(&mut t, &mut meta, PROMPT);
        feed(&mut t, &mut meta, typed.as_bytes());
        assert_eq!(meta.closing_ends(), "", "typed, not entered");
        capture_command_core(&t, &mut meta);
        // Enter inside the program changes nothing
        feed(&mut t, &mut meta, b"\r\nanswer");
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.closing_ends(), typed);
        assert!(meta.running_cmd.is_empty(), "and nothing is trusted");
        feed(&mut t, &mut meta, PROMPT);
        assert_eq!(meta.closing_ends(), "", "the prompt is back");
    }
    // a proven command wins over a hint
    meta.unproven_cmd = "hint".into();
    meta.running_cmd = "proven".into();
    assert_eq!(meta.closing_ends(), "proven");
}

/// Claude's Arabic rows stay readable after it leaves: they turn logical
/// when the prompt comes back, and nothing the shell wrote is touched.
#[test]
fn claudes_rows_turn_logical_when_the_prompt_returns() {
    let text = |t: &Term<_>, line: i32| -> String {
        let row = &t.grid()[alacritty_terminal::index::Line(line)];
        let s: String = (0..t.columns()).map(|c| row[Column(c)].c).collect();
        s.trim_end().to_string()
    };
    let claude = "\r\n● test ملاعلاب ابحرم\r\nplain\r\n".as_bytes();
    // (prompt before, prompt after): cmd's marks carry no nonce
    let cmd = &b"\x1b]133;A\x07C:\\>\x1b]133;B\x07"[..];
    let ps = &b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07> \x1b]133;B;n0nce\x07"[..];
    for prompt in [cmd, ps] {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, b);
        };
        // the shell's own logical Arabic, above Claude
        feed(&mut t, &mut meta, "مرحبا\r\n".as_bytes());
        feed(&mut t, &mut meta, prompt);
        feed(&mut t, &mut meta, b"claude");
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, claude);
        assert!(meta.claude_running());
        assert_eq!(text(&t, 2), "● test ملاعلاب ابحرم");
        feed(&mut t, &mut meta, prompt);
        assert!(!meta.claude_running());
        assert_eq!(text(&t, 0), "مرحبا");
        assert_eq!(text(&t, 2), "● مرحبا بالعالم test");
        // once: a later prompt does not turn it back
        feed(&mut t, &mut meta, b"\r\n");
        feed(&mut t, &mut meta, prompt);
        assert_eq!(text(&t, 2), "● مرحبا بالعالم test");
    }
    // a mark without the nonce does not end a claude of our own prompt
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
        process_chunk(&mut p, t, meta, &mut carry, b);
    };
    feed(&mut t, &mut meta, ps);
    feed(&mut t, &mut meta, b"claude");
    capture_command_core(&t, &mut meta);
    feed(&mut t, &mut meta, claude);
    feed(&mut t, &mut meta, b"\x1b]133;A\x07");
    assert!(meta.claude_running());
    assert_eq!(text(&t, 1), "● test ملاعلاب ابحرم");
}

#[test]
fn rows_shown_as_they_are_stay_as_they_are() {
    use crate::bidi_ctl::BidiReorder::{AltOff, Full, Off};
    assert!(restores_on_its_own(0, None));
    assert!(restores_on_its_own(0, Some(AltOff)));
    assert!(!restores_on_its_own(0, Some(Off)));
    assert!(!restores_on_its_own(FOLLOW_NO_BIDI, None));
    assert!(restores_on_its_own(FOLLOW_NO_BIDI, Some(Full)));
    assert!(!restores_on_its_own(FOLLOW_MANUAL, Some(Full)));
    // the log follows what the window shows, the manual switch included
    let mut meta = SessionMeta {
        claude_from_abs: Some(7),
        ..SessionMeta::default()
    };
    let all = FOLLOW_MANUAL | FOLLOW_ALL;
    assert_eq!(logged_claude_from(0, &meta), Some(7));
    assert_eq!(logged_claude_from(FOLLOW_NO_BIDI, &meta), None);
    assert_eq!(logged_claude_from(FOLLOW_MANUAL, &meta), None);
    assert_eq!(logged_claude_from(all, &meta), Some(0));
    assert_eq!(logged_claude_from(all | FOLLOW_NO_BIDI, &meta), None);
    meta.bidi_reorder = Some(Off);
    assert_eq!(logged_claude_from(all, &meta), None);
}

/// While a command of our own prompt runs, a mark in its output is not
/// a prompt, so what is typed to it cannot turn the drawing around.
#[test]
fn a_forged_mark_under_a_running_command_is_no_prompt() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut feed = |t: &mut _, meta: &mut _, b: &[u8]| {
        process_chunk(&mut p, t, meta, &mut carry, b);
    };
    feed(&mut t, &mut meta, b"> \x1b]133;B;n0nce\x07vim notes");
    capture_command_core(&t, &mut meta);
    feed(&mut t, &mut meta, b"\r\n\x1b]133;B\x07claude");
    capture_command_core(&t, &mut meta);
    assert!(!meta.claude_running());
    assert_eq!(meta.running_cmd, "vim notes");
}

/// The whole Claude-mode enabling chain, GUI-free: prompt mark, typed
/// command captured off the screen, alternate screen entered — the two
/// conditions claude_active() checks are both true.
#[test]
fn claude_pipeline_end_to_end() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"> \x1b]133;B;n0nce\x07",
    );
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"claude");
    capture_command_core(&t, &mut meta);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    assert!(crate::bidi::cmd_is_claude(&meta.running_cmd));
    // leaving the TUI: alt screen off, D mark clears the command
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?1049l\x1b]133;D;0;n0nce\x07",
    );
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(meta.running_cmd.is_empty());
}

/// The eviction counter (EasyTer's dropped counter, alacritty edition):
/// flood far past a tiny scrollback cap and verify marks stay anchored.
/// A program that scrolls only the rows under its header, while the user
/// reads the scrollback, puts nothing into the history. Counting that as
/// evicted lines moved every mark, image and Claude row away from its
/// text.
#[test]
fn scrolling_under_a_fixed_header_evicts_nothing() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
        process_chunk(&mut p, t, meta, &mut carry, bytes);
    };
    feed(&mut t, &mut meta, &b"line\r\n".repeat(20));
    t.scroll_display(Scroll::Delta(3));
    let history = t.grid().history_size();
    feed(
        &mut t,
        &mut meta,
        b"\x1b[2;6r\x1b[6;1Ha\r\nb\r\nc\r\nd\x1b[r",
    );
    assert_eq!(t.grid().history_size(), history);
    assert_eq!(t.grid().display_offset(), 3, "the reader's place is kept");
    assert_eq!(meta.evicted, 0);
}

/// The kept command, from the bytes a shell sends: `ps` with the nonce,
/// cmd without. Six rows, so most of the output is in the scrollback.
#[test]
fn a_long_output_keeps_its_command_in_sight() {
    for nonce in [";n0nce", ""] {
        let (mut t, mut p, mut meta, mut carry) = test_term();
        let prompt = format!("\x1b]133;D;1{nonce}\x07\x1b]133;A{nonce}\x07> \x1b]133;B{nonce}\x07");
        let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
            process_chunk(&mut p, t, meta, &mut carry, bytes);
        };
        feed(&mut t, &mut meta, prompt.as_bytes());
        feed(&mut t, &mut meta, b"cargo build");
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, b"\r\n");
        // rows 1 to 20 are the output, 21 the next prompt
        feed(&mut t, &mut meta, &b"out\r\n".repeat(20));
        feed(&mut t, &mut meta, prompt.as_bytes());

        let at = |top, oldest| sticky_command(&meta.marks, top, oldest);
        let kept = at(5, 0).expect("the command is above the view");
        assert_eq!((kept.abs, &*kept.cmd), (0, "cargo build"));
        assert_eq!(kept.exit, if nonce.is_empty() { None } else { Some(1) });
        assert_eq!(at(1, 0).map(|s| s.abs), Some(0), "its first output row");
        assert_eq!(at(0, 0), None, "its own row is in view");
        assert_eq!(at(5, 5), None, "nothing to scroll up to");
        let open = meta.unproven_prompt.map(|(abs, _)| abs);
        assert_eq!(last_output_range(&meta.marks, open), Some((1, 21)));

        // an empty Enter does not hide the command before it
        capture_command_core(&t, &mut meta);
        feed(&mut t, &mut meta, b"\r\n");
        feed(&mut t, &mut meta, prompt.as_bytes());
        let open = meta.unproven_prompt.map(|(abs, _)| abs);
        assert_eq!(last_output_range(&meta.marks, open), Some((1, 21)));
    }
}

/// cmd's prompt says where it stands, and Enter ends that: what an ssh
/// or a WSL started there prints next is not cmd's prompt.
#[test]
fn a_cmd_prompt_reports_its_folder_until_enter() {
    use crate::awake::Work;
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut feed = |t: &mut Term<VoidListener>, meta: &mut SessionMeta, bytes: &[u8]| {
        process_chunk(&mut p, t, meta, &mut carry, bytes);
    };
    // cmd_setup, as cmd prints it
    let prompt = b"\x1b]133;A\x1b\\\x1b]9;9;C:\\repo\x1b\\C:\\repo>\x1b]133;B;cwd=C:\\repo\x1b\\";
    assert_eq!(meta.work(), Work::Unknown);
    feed(&mut t, &mut meta, prompt);
    assert_eq!(meta.work(), Work::Idle);
    assert_eq!(meta.prompt_cwd, Some((1, "C:\\repo".to_string())));
    assert_eq!(meta.cwd.as_deref(), Some("C:\\repo"));
    assert_eq!(meta.unproven_prompt, Some((0, 8)));
    feed(&mut t, &mut meta, b"ssh host");
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.prompt_cwd, None);
    assert_eq!(meta.cmd_runs, "ssh host");
    // a Windows machine's PowerShell reports a folder too: its own
    feed(
        &mut t,
        &mut meta,
        b"\r\n\x1b]133;A\x07\x1b]9;9;C:\\repo\x07PS> \x1b]133;B\x07",
    );
    assert!(meta.unproven_prompt.is_some() && meta.prompt_cwd.is_none());
    assert_eq!(meta.closing_ends(), "", "the other prompt ended it");
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.cmd_runs, "ssh host", "still in the ssh");
    assert_eq!(meta.work(), Work::Command, "whatever marks it prints");
    feed(&mut t, &mut meta, prompt);
    assert_eq!(meta.prompt_cwd.as_ref().map(|(n, _)| *n), Some(2));
    assert_eq!(meta.cmd_runs, "");
    assert_eq!(meta.work(), Work::Idle);
    // a folder Bayan does not take is still at cmd's own prompt
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.work(), Work::Command, "no text could be read");
    let comma = b"\r\n\x1b]133;A\x1b\\C:\\a,b>\x1b]133;B;cwd=C:\\a,b\x1b\\";
    feed(&mut t, &mut meta, comma);
    assert_eq!(meta.prompt_cwd, None);
    assert_eq!(meta.work(), Work::Idle);
    feed(&mut t, &mut meta, b"build");
    capture_command_core(&t, &mut meta);
    assert_eq!(meta.work(), Work::Command);
    // Enter while it runs: the next command is typed already
    capture_command_core(&t, &mut meta);
    feed(&mut t, &mut meta, prompt);
    assert_eq!(meta.work(), Work::Command, "until somebody looks");
    meta.queued = false;
    assert_eq!(meta.work(), Work::Idle);
    assert!(several_lines(b"a\rb\r") && !several_lines(b"a\r"));
}

/// Typed ahead at a shell nobody can ask about: two looks, a second
/// apart, and it counts as idle.
#[cfg(windows)]
#[test]
fn a_command_typed_ahead_counts_until_two_looks_find_nothing() {
    use crate::awake::Work;
    let size = TermSize { cols: 40, rows: 6 };
    let (mut session, _written) = Session::headless(size, crate::test_proxy(), 993);
    let t0 = std::time::Instant::now();
    {
        let mut meta = session.test_meta();
        meta.unproven_prompt = Some((0, 4));
        meta.queued = true;
    }
    assert_eq!(session.look_ahead(t0), Some(t0 + LOOK_EVERY));
    assert_eq!(
        session.look_ahead(t0 + LOOK_EVERY / 2),
        Some(t0 + LOOK_EVERY)
    );
    assert_eq!(session.work(), Work::Command);
    assert_eq!(session.look_ahead(t0 + LOOK_EVERY), None);
    assert_eq!(session.work(), Work::Idle);
    // an old prompt of a rejoined session says nothing, a new one does
    session.rejoined();
    session.at_old_prompt();
    assert_eq!(session.work(), Work::Unknown);
    session.test_meta().prompts_drawn += 1;
    assert_eq!(session.work(), Work::Idle);
}

#[test]
fn claude_is_never_kept_over_its_own_screen() {
    let mark = |cmd: &str| CmdMark {
        abs: 0,
        exit: None,
        out: Some(1),
        cmd: cmd.into(),
    };
    assert!(sticky_command(&[mark("vim claude.py")], 9, 0).is_some());
    assert_eq!(sticky_command(&[mark("claude")], 9, 0), None);
    assert_eq!(sticky_command(&[mark("")], 9, 0), None);
}

#[test]
fn marks_survive_scrollback_eviction() {
    let size = TermSize { cols: 20, rows: 4 };
    let config = Config {
        scrolling_history: 8,
        ..Config::default()
    };
    let mut t = Term::new(config, &size, VoidListener);
    let mut p: Processor = Processor::new();
    let mut meta = SessionMeta {
        prompt_nonce: "n0nce".into(),
        ..SessionMeta::default()
    };
    let mut carry = Vec::new();
    // 30 lines through a 4-row screen: 27 scroll into an 8-line history
    for i in 0..30 {
        let line = format!("L{i}\r\n");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
    }
    assert_eq!(t.grid().history_size(), 8, "history is at its cap");
    assert_eq!(meta.evicted, 19, "27 scrolled - 8 kept = 19 evicted");
    // a new prompt mark lands exactly on the cursor row in grid space
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07",
    );
    let m = meta.marks.last().unwrap();
    let grid_line = (m.abs - meta.evicted) as i64 - t.grid().history_size() as i64;
    assert_eq!(grid_line, t.grid().cursor.point.line.0 as i64);
    // the display offset was left untouched by the parking trick
    assert_eq!(t.grid().display_offset(), 0);
}

/// "Clear scrollback" from the window: the saved lines go, the screen
/// stays, and a mark made before the clear still names its own row.
#[test]
fn clearing_the_scrollback_keeps_the_screen_and_the_marks() {
    use alacritty_terminal::index::{Line, Point};
    let size = TermSize { cols: 20, rows: 4 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    let mut meta = SessionMeta {
        prompt_nonce: "n0nce".into(),
        ..SessionMeta::default()
    };
    let mut carry = Vec::new();
    for i in 0..10 {
        let line = format!("L{i}\r\n");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
    }
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07prompt",
    );
    let history = t.grid().history_size();
    assert!(history > 0, "the test needs saved lines");
    let screen = |t: &Term<VoidListener>| {
        t.bounds_to_string(
            Point::new(Line(0), Column(0)),
            Point::new(Line(3), Column(19)),
        )
    };
    let before = screen(&t);
    let cursor = t.grid().cursor.point;
    t.scroll_display(Scroll::Delta(3));

    feed_local(&mut p, &mut t, &mut meta, CLEAR_SCROLLBACK);

    assert_eq!(t.grid().history_size(), 0);
    assert_eq!(
        t.grid().display_offset(),
        0,
        "nothing left to be scrolled into"
    );
    assert_eq!(screen(&t), before, "the screen is untouched");
    assert_eq!(t.grid().cursor.point, cursor);
    assert_eq!(
        meta.evicted, history as u64,
        "the cleared lines count as evicted"
    );
    let m = meta.marks.last().unwrap();
    let grid_line = (m.abs - meta.evicted) as i64 - t.grid().history_size() as i64;
    assert_eq!(
        grid_line, cursor.line.0 as i64,
        "the prompt mark kept its row"
    );
}

/// "Reset terminal modes": what a crashed TUI leaves on goes off, and
/// nothing ConPTY keeps its own copy of (text, colors, cursor) moves.
#[test]
fn the_mode_reset_turns_leftover_modes_off_and_leaves_the_screen() {
    use alacritty_terminal::index::{Line, Point};
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[31mred text\x1b[?25l\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?1h\x1b=\x1b[?2004h\x1b[20h",
    );
    let left_on = TermMode::MOUSE_MOTION
        | TermMode::SGR_MOUSE
        | TermMode::FOCUS_IN_OUT
        | TermMode::APP_CURSOR
        | TermMode::APP_KEYPAD
        | TermMode::BRACKETED_PASTE
        | TermMode::LINE_FEED_NEW_LINE;
    assert!(t.mode().contains(left_on));
    assert!(!t.mode().contains(TermMode::SHOW_CURSOR));
    let cursor = t.grid().cursor.point;
    let fg = t.grid().cursor.template.fg;

    feed_local(&mut p, &mut t, &mut meta, MODE_RESET);

    assert!(!t.mode().intersects(left_on | TermMode::MOUSE_MODE));
    assert!(t.mode().contains(TermMode::SHOW_CURSOR));
    assert_eq!(t.grid().cursor.point, cursor, "the cursor did not move");
    assert_eq!(
        t.grid().cursor.template.fg,
        fg,
        "the color is ConPTY's to reset"
    );
    let row = t.bounds_to_string(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(7)),
    );
    assert_eq!(row, "red text");
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
}

#[test]
fn osc52_and_cwd_scan_with_split_payloads() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]52;c;aGVsbG8=");
    assert!(ev.clipboard.is_none(), "unterminated: carried");
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x07tail");
    assert_eq!(ev.clipboard.as_deref(), Some("hello"));

    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]9;9;\"C:\\Users\\Admin\\Bayan\\\"\x07",
    );
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\Users\Admin\Bayan"));
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\Users\Admin\Bayan"));
}

/// BAYAN-001: no BEL/ST means no clipboard write, a query is never a
/// payload, and the decoded text is capped. Opt-in is a separate gate.
#[test]
fn osc52_requires_a_terminator_and_never_reads() {
    assert_eq!(scan_osc52(b"\x1b]52;c;aGVsbG8="), None, "unterminated");
    // the ESC of a following CSI is not a terminator either
    assert_eq!(scan_osc52(b"\x1b]52;c;aGVsbG8=\x1b[0m"), None);
    assert_eq!(
        scan_osc52(b"\x1b]52;c;aGVsbG8=\x07").as_deref(),
        Some("hello")
    );
    assert_eq!(
        scan_osc52(b"\x1b]52;c;aGVsbG8=\x1b\\").as_deref(),
        Some("hello")
    );
    // query forms. None of these may decode, and none is a reply.
    assert_eq!(scan_osc52(b"\x1b]52;c;?\x07"), None);
    assert_eq!(scan_osc52(b"\x1b]52;c;?\x1b\\"), None);
    assert_eq!(scan_osc52(b"\x1b]52;?\x07"), None);
    assert_eq!(scan_osc52(b"\x1b]52;c;\x07"), None, "empty write");
    // a later open sequence must not hide an earlier finished one
    assert_eq!(
        scan_osc52(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;IQ==").as_deref(),
        Some("hello")
    );
    assert_eq!(
        scan_osc52(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;IQ==\x07").as_deref(),
        Some("!")
    );
    // past the cap, even with a real BEL
    let mut big = b"\x1b]52;c;".to_vec();
    big.extend(
        base64::engine::general_purpose::STANDARD
            .encode(vec![b'A'; OSC52_MAX_BYTES + 1])
            .as_bytes(),
    );
    big.push(0x07);
    assert_eq!(scan_osc52(&big), None);
    let mut at_cap = b"\x1b]52;c;".to_vec();
    at_cap.extend(
        base64::engine::general_purpose::STANDARD
            .encode(vec![b'B'; OSC52_MAX_BYTES])
            .as_bytes(),
    );
    at_cap.push(0x07);
    assert_eq!(scan_osc52(&at_cap).map(|s| s.len()), Some(OSC52_MAX_BYTES));
    // longer than the carry window, still unterminated: not a write
    let mut carried = b"\x1b]52;c;".to_vec();
    carried.extend(std::iter::repeat_n(b'A', 5000));
    assert_eq!(scan_osc52(&carried), None);

    assert!(!allow_osc52_write(false, true, true), "default is off");
    assert!(!allow_osc52_write(false, false, true));
    assert!(
        !allow_osc52_write(true, false, true),
        "unfocused opt-in still does not write"
    );
    assert!(allow_osc52_write(true, true, true));
}

/// A background tab or an unfocused split must not set the clipboard,
/// even when copy is enabled and the window itself is focused.
#[test]
fn osc52_write_only_from_the_focused_pane() {
    assert!(!allow_osc52_write(true, true, false));
    assert!(!allow_osc52_write(true, false, false));
    assert!(allow_osc52_write(true, true, true));
}

/// The 64 KiB constant is a decode backstop. One scan sees ~48 KiB, or
/// ~51 KiB when the opener is still in the 4 KiB carry.
#[test]
fn osc52_visible_cap_is_the_scan_buffer() {
    assert_eq!(osc52_transport_room(PTY_READ), 49_146);
    assert_eq!(osc52_transport_room(PTY_READ + MAX_CARRY), 52_218);
    assert!(OSC52_MAX_BYTES > osc52_transport_room(PTY_READ + MAX_CARRY));
    assert_eq!(PTY_READ, 64 * 1024);
}

/// BAYAN-003: UNC and device paths are not directories we will probe.
#[cfg(windows)]
#[test]
fn output_pause_toggles_and_kill_releases_the_reader() {
    let (mut session, _written) =
        Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 991);
    assert!(!session.output_paused());
    assert!(session.toggle_output_paused());
    assert!(session.output_paused());
    assert!(!session.toggle_output_paused());
    session.set_output_paused(true);
    session.kill();
    assert!(
        !session.output_paused(),
        "a closing pane must let its reader thread finish"
    );
}

#[cfg(windows)]
#[test]
fn the_last_output_is_read_as_lines_with_their_rows() {
    let size = TermSize { cols: 10, rows: 4 };
    let (mut session, _written) = Session::headless(size, crate::test_proxy(), 994);
    assert!(session.last_output(9).is_empty(), "no command yet");
    session.feed_local(b"$ x\r\none\r\nabcdefghi jkl\r\n\r\nlast\r\n\r\n$ ");
    {
        let mut meta = session.test_meta();
        let mark = |abs, out| CmdMark {
            abs,
            exit: None,
            out,
            cmd: "".into(),
        };
        meta.marks = [mark(0, Some(1)), mark(7, None)].into();
    }
    let row = |abs, text: &str| (abs, text.to_string());
    let lines = [
        row(1, "one"),
        row(2, "abcdefghi jkl"),
        row(4, ""),
        row(5, "last"),
    ];
    assert_eq!(session.last_output(9), lines);
    assert_eq!(session.last_output(2), lines[2..], "the newest are kept");
    let whole = session.last_output(3);
    assert_eq!(whole, lines[1..], "and none is cut where it wrapped");
    // a full-screen program covers the output
    session.feed_local(b"\x1b[?1049h");
    assert!(session.last_output(9).is_empty());
    assert!(!session.select_last_output());
    session.feed_local(b"\x1b[?1049l");
    assert_eq!(session.last_output(9), lines);
    // the rows moved, and the marks went with them
    session.resize(TermSize { cols: 20, rows: 4 });
    let wide = [
        row(1, "one"),
        row(2, "abcdefghi jkl"),
        row(3, ""),
        row(4, "last"),
    ];
    assert_eq!(session.last_output(9), wide);
    session.resize(TermSize { cols: 5, rows: 6 });
    let text = |lines: &[(u64, String)]| lines.iter().map(|l| l.1.clone()).collect::<Vec<_>>();
    assert_eq!(text(&session.last_output(9)), text(&lines));
    session.resize(TermSize { cols: 10, rows: 4 });
    assert_eq!(session.last_output(9), lines, "and back");
}

/// cmd reports no end of a command, but its next prompt is one.
#[test]
fn a_long_command_at_cmd_is_told_once() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let prompt = b"\x1b]133;A\x07C:\\>\x1b]133;B;cwd=C:\\\x07";
    let long = std::time::Instant::now().checked_sub(NOTIFY_AFTER);
    meta.unproven_started = Some(std::time::Instant::now());
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
    assert_eq!(ev.finished, None, "a short one is not");
    meta.unproven_started = Some(long.expect("the machine is up that long"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
    assert_eq!(ev.finished, Some(CmdOutcome::Unknown));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, prompt);
    assert_eq!(ev.finished, None, "nor again without an Enter");
}

/// The prompt that follows `ssh` is the server's while ssh still runs.
#[cfg(windows)]
#[test]
fn a_login_typed_at_cmd_has_no_end_to_tell() {
    for (typed, told) in [("ssh.exe me@host", false), ("ping host", true)] {
        let size = TermSize { cols: 40, rows: 5 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 995);
        session.feed_local(format!("C:\\>{typed}").as_bytes());
        session.test_meta().unproven_prompt = Some((0, 4));
        let t = session.term.lock();
        let mut meta = session.meta.lock_or_recover();
        capture_command_core(&t, &mut meta);
        assert_eq!(meta.unproven_cmd, typed);
        assert_eq!(meta.unproven_started.is_some(), told, "{typed}");
    }
}

/// A narrow pane wraps cmd's prompt, whose mark is at its end: none of
/// the prompt is output, and its line starts where the text does.
#[cfg(windows)]
#[test]
fn a_wrapped_prompt_is_not_part_of_the_output() {
    let size = TermSize { cols: 12, rows: 9 };
    let (mut session, _written) = Session::headless(size, crate::test_proxy(), 996);
    session.feed_local(b"C:\\long\\folder>echo hi");
    session.test_meta().unproven_prompt = Some((1, 3));
    {
        let t = session.term.lock();
        capture_command_core(&t, &mut session.meta.lock_or_recover());
    }
    session.feed_local(b"\r\nhi\r\n\r\nC:\\long\\folder>");
    session.test_meta().unproven_prompt = Some((5, 3));
    assert_eq!(session.test_meta().marks[0].abs, 0);
    let lines: Vec<_> = session.last_output(9).into_iter().map(|l| l.1).collect();
    assert_eq!(lines, ["hi"]);
}

/// What an agent is told its command printed, in the shapes shells give it.
#[cfg(windows)]
#[test]
fn an_agent_reads_what_its_command_printed() {
    let prompt = |session: &mut Session| {
        session.feed_local(b"C:\\>");
        let at = {
            let (t, m) = (session.term.lock(), session.meta.lock_or_recover());
            crate::bidi_ctl::cursor_abs(&t, m.evicted)
        };
        session.test_meta().unproven_prompt = Some(at);
    };
    let start = |cols| {
        let size = TermSize { cols, rows: 8 };
        let (mut session, _written) = Session::headless(size, crate::test_proxy(), 994);
        session.feed_local(b"old\r\n");
        prompt(&mut session);
        session
    };
    let mut s = start(40);
    s.agent_types("echo hi");
    s.feed_local(b"echo hi\r\nhi\r\n");
    assert_eq!(s.agent_output(9), "hi", "while it runs");
    s.feed_local(b"\r\n");
    prompt(&mut s);
    assert_eq!(s.agent_output(9), "hi");
    // the next one prints nothing: not the text of the one before
    s.agent_types("cd .");
    s.feed_local(b"cd .\r\n\r\n");
    prompt(&mut s);
    assert_eq!(s.agent_output(9), "");

    // more than the screen holds, and no more than asked
    s.agent_types("many");
    let many: String = (0..30).map(|i| format!("line {i}\r\n")).collect();
    s.feed_local(format!("many\r\n{many}\r\n").as_bytes());
    prompt(&mut s);
    assert_eq!(s.agent_output(2), "line 28\nline 29");
    assert!(s.agent_output(99).starts_with("line 0\nline 1\n"));
    s.resize(TermSize { cols: 20, rows: 8 });
    assert!(s.agent_output(99).starts_with("line 0\nline 1\n"));

    // a command and a line longer than the pane is wide
    let mut s = start(12);
    s.agent_types("echo a long long line");
    s.feed_local(b"echo a long long line\r\na long long line\r\n");
    prompt(&mut s);
    assert_eq!(s.agent_output(9), "a long long line");

    // a prompt of two lines, still on its way when the command was typed
    let mut s = start(40);
    s.agent_types("echo one");
    s.feed_local(b"\r\nme@pc /c\r\n$ echo one\r\none\r\n");
    prompt(&mut s);
    assert_eq!(s.agent_output(9), "one");

    // the screen cleared from under it
    let mut s = start(40);
    s.feed_local(b"\r\n\r\n");
    s.agent_types("cls & echo on");
    s.feed_local(b"cls & echo on\r\n\x1b[H\x1b[Jon\r\n");
    prompt(&mut s);
    assert_eq!(s.agent_output(9), "on");
}

/// The branch and the Tab at cmd's prompt read the line from the mark, so
/// it has to be on the prompt after any new width.
#[test]
fn an_open_prompt_is_found_after_a_new_width() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let mut text = String::new();
    for i in 0..9 {
        text += &format!("{i} {}\r\n", "word ".repeat(i * 3));
    }
    text += "\x1b]133;A\x07C:\\repo>\x1b]133;B;cwd=C:\\repo\x07git sta";
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, text.as_bytes());
    let typed = |t: &Term<VoidListener>, m: &SessionMeta| {
        let (row, col) = m.unproven_prompt.unwrap();
        typed_command(t, m.evicted, Some(row), col)
    };
    for cols in [30, 12, 7, 90, 50] {
        let places = crate::row_places::Places::before(&mut meta, t.primary_grid(), true);
        t.resize(TermSize { cols, rows: 6 });
        places.after(&mut meta, t.primary_grid());
        assert_eq!(typed(&t, &meta).as_deref(), Some("git sta"), "{cols}");
    }
    assert!(meta.prompt_cwd.is_some());
    let row = crate::bidi_ctl::cursor_abs(&t, meta.evicted).0;
    assert!(
        meta.line_times.get(row).is_some(),
        "the last line has a time"
    );
}

/// The branch was drawn on the row where cmd's prompt had been before a
/// split wrapped the lines above it.
#[cfg(windows)]
#[test]
fn a_narrower_pane_finds_its_prompt_again() {
    let size = TermSize { cols: 40, rows: 8 };
    let (mut session, _written) = Session::headless(size, crate::test_proxy(), 994);
    let long = "a".repeat(35);
    session.feed_local(format!("{long}\r\n{long}\r\nC:\\>").as_bytes());
    session.test_meta().unproven_prompt = Some((2, 4));
    for (cols, rows, at) in [(20, 8, 4), (20, 3, 4), (40, 8, 2)] {
        session.resize(TermSize { cols, rows });
        assert_eq!(session.test_meta().unproven_prompt, Some((at, 4)));
    }
}

#[cfg(windows)]
#[test]
fn a_line_of_output_is_read_as_a_selection_copies_it() {
    let size = TermSize { cols: 10, rows: 6 };
    let (mut session, _written) = Session::headless(size, crate::test_proxy(), 995);
    let text = "$ x\r\n\u{645}\u{64f}\u{62d}\r\na\tb\r\nabcdefgh \u{4f60}\u{597d}\r\n$ ";
    session.feed_local(text.as_bytes());
    let mark = |abs, out| CmdMark {
        abs,
        exit: None,
        out,
        cmd: "".into(),
    };
    session.test_meta().marks = [mark(0, Some(1)), mark(5, None)].into();
    let lines: Vec<String> = session.last_output(9).into_iter().map(|l| l.1).collect();
    let expected = ["\u{645}\u{64f}\u{62d}", "a\tb", "abcdefgh \u{4f60}\u{597d}"];
    assert_eq!(lines, expected);
}

#[cfg(windows)]
#[test]
fn global_search_peek_reads_a_hit_without_scrolling() {
    let (mut session, _written) =
        Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 992);
    session.feed_local(b"alpha\r\nbeta 123\r\n");
    let (_, preview) = session.search_peek("beta", false).unwrap();
    assert_eq!(preview, "beta 123");
    let (_, regex) = session.search_peek(r"b.ta\s+[0-9]+", true).unwrap();
    assert_eq!(regex, "beta 123");
    assert!(session.search_peek("missing", false).is_none());
}

#[cfg(windows)]
#[test]
fn timestamped_history_export_marks_each_new_line() {
    let (session, _written) =
        Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 993);
    let mut parser = Processor::new();
    let mut carry = Vec::new();
    {
        let mut term = session.test_term();
        let mut meta = session.test_meta();
        process_chunk(
            &mut parser,
            &mut term,
            &mut meta,
            &mut carry,
            b"alpha\r\nbeta\r\n",
        );
        assert!(meta.line_times.len() > 0);
    }
    let plain = session.history_text(false);
    assert!(plain.contains("alpha"));
    assert!(!plain.starts_with('['));
    let timed = session.history_text_with_times(false);
    let lines: Vec<&str> = timed.lines().collect();
    assert!(lines.iter().any(|line| line.contains("] alpha")));
    assert!(lines.iter().any(|line| line.contains("] beta")));
    assert!(lines.iter().any(|line| {
        line.strip_prefix('[')
            .and_then(|rest| rest.split(']').next())
            .is_some_and(|stamp| stamp.contains('.'))
    }));
}

#[test]
fn prompt_arrow_keys_move_left_right_and_nowhere() {
    assert!(prompt_arrow_keys(4, 4).is_empty());
    assert_eq!(prompt_arrow_keys(4, 2), b"\x1b[D\x1b[D".to_vec());
    assert_eq!(prompt_arrow_keys(2, 5), b"\x1b[C\x1b[C\x1b[C".to_vec());
    assert_eq!(prompt_arrow_keys(0, 5000).len(), 4096 * 3);
}

#[cfg(windows)]
#[test]
fn prompt_click_targets_only_the_live_prompt_row() {
    let (mut session, _written) =
        Session::headless(TermSize { cols: 80, rows: 24 }, crate::test_proxy(), 995);
    session.feed_local(b"PS> ");
    assert!(
        session.prompt_click_target(0, 2).is_none(),
        "not at a prompt"
    );
    session.test_meta().at_prompt = true;
    assert_eq!(
        session.prompt_click_target(0, 2),
        Some(b"\x1b[D\x1b[D".to_vec())
    );
    assert_eq!(session.prompt_click_target(0, 4), Some(Vec::new()));
    assert!(session.prompt_click_target(1, 2).is_none());
}

#[test]
fn the_frame_carries_the_running_commands_start_time() {
    let started = std::time::Instant::now();
    let mut meta = SessionMeta {
        cmd_started: Some(started),
        ..SessionMeta::default()
    };
    let mut frame = crate::pane_frame::PaneFrame::new();
    fill_meta(&mut meta, &mut frame, None);
    assert_eq!(frame.cmd_started, Some(started));
    meta.cmd_started = None;
    fill_meta(&mut meta, &mut frame, None);
    assert_eq!(frame.cmd_started, None);
}

#[test]
fn local_cwd_rejects_unc_and_device_paths() {
    for bad in [
        r"\\evil.example\share\secret",
        r"\\evil.example\share",
        r"//evil.example/share",
        r"\\?\UNC\evil\share",
        r"\\?\unc\evil\share",
        r"\\.\UNC\evil\share",
        r"\\?\C:\Windows",
        r"\\.\C:\Windows",
        r"\\.\pipe\bayan",
        r"\\.\COM1",
        r"\??\UNC\evil\share",
        r"\??\C:\Windows",
        r"//?/UNC/evil/share",
        r"C:relative",
        "",
        "   ",
        "C:\\has\r\nline",
        r"C:\CON",
        r"C:\con.txt",
        r"C:\foo\NUL",
        r"C:\PRN.",
        r"C:\AUX ",
        r"C:\COM1",
        r"C:\foo\COM1.dat",
        r"C:\LPT9",
        r"C:\lpt1.txt",
        r"C:\foo:bar",
        r"C:\foo::$DATA",
        "C:\\a\u{202e}b",
        "C:\\a\u{200e}",
        "C:\\a\u{202b}b",
    ] {
        assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
    }
    assert_eq!(accept_local_cwd(r"C:\COM10").as_deref(), Some(r"C:\COM10"));
    assert_eq!(
        accept_local_cwd(r"C:\config").as_deref(),
        Some(r"C:\config")
    );
    assert_eq!(
        accept_local_cwd(r"C:\Users\Admin\Bayan\").as_deref(),
        Some(r"C:\Users\Admin\Bayan")
    );
    assert_eq!(
        accept_local_cwd("C:/Users/Admin").as_deref(),
        Some(r"C:\Users\Admin")
    );
    assert_eq!(accept_local_cwd(r"D:\").as_deref(), Some(r"D:\"));
    let long = format!(r"C:\{}", "a".repeat(5000));
    assert_eq!(accept_local_cwd(&long), None);

    let osc = |p: &str| {
        let mut v = b"\x1b]9;9;".to_vec();
        v.extend_from_slice(p.as_bytes());
        v.push(0x07);
        v
    };
    assert_eq!(scan_cwd(&osc(r"\\evil.example\share\secret")), None);
    assert_eq!(scan_cwd(&osc(r#""\\evil.example\share""#)), None);
    assert_eq!(scan_cwd(&osc(r"\\?\UNC\evil\share")), None);
    assert_eq!(
        scan_cwd(&osc(r"C:\Users\Admin\Bayan\")).as_deref(),
        Some(r"C:\Users\Admin\Bayan")
    );
    assert_eq!(scan_cwd(&osc(r"C:\CON")), None, "DOS device via 9;9");
    assert_eq!(scan_cwd(&osc(r"C:\foo::$DATA")), None, "ADS via 9;9");
    assert_eq!(scan_cwd(&osc("C:\\a\u{202e}b")), None, "bidi via 9;9");

    // a good report survives a later UNC one: nothing to probe, nothing to store
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc(r"C:\work"));
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc(r"\\evil\share"));
    assert!(ev.cwd.is_none());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));
}

/// OSC 7 and OSC 9;9 from a running command, or from the alt screen, do
/// not replace the cwd. The prompt wrapper's report follows OSC 133 D
/// in the same read and is still trusted.
#[test]
fn cwd_reports_only_at_the_prompt() {
    let osc9 = |p: &str| {
        let mut v = b"\x1b]9;9;".to_vec();
        v.extend_from_slice(p.as_bytes());
        v.push(0x07);
        v
    };
    let osc7 = |url: &str| {
        let mut v = b"\x1b]7;".to_vec();
        v.extend_from_slice(url.as_bytes());
        v.push(0x07);
        v
    };

    let (mut t, mut p, mut meta, mut carry) = test_term();
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\work"));
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));

    meta.running_cmd = "cat".into();
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\evil"));
    assert!(ev.cwd.is_none());
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &osc7("file:///C:/evil"),
    );
    assert!(ev.cwd.is_none());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

    // Prompt order: D, A, 9;9, 7. The command was running at the first
    // byte. The report after D is the one that sticks, and 7 wins over 9;9.
    let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
    prompt.extend(osc9(r"C:\from9"));
    prompt.extend(osc7("file:///C:/from7"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &prompt);
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\from7"));
    assert!(meta.running_cmd.is_empty());

    // A report that sits before D in the same slice is not stored when
    // nothing trusted follows it.
    meta.running_cmd = "cat".into();
    let mut early = osc9(r"C:\early");
    early.extend_from_slice(b"\x1b]133;D;0\x07");
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &early);
    assert!(ev.cwd.is_none());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\from7"));

    // Alt screen rejects both reports. Leaving it in the same slice
    // trusts a report that comes after the leave.
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &osc7("file:///C:/alt"),
    );
    assert!(ev.cwd.is_none());
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &osc9(r"C:\alt"));
    assert!(ev.cwd.is_none());
    assert!(meta.cwd.is_none());

    let mut leave = b"\x1b[?1049l".to_vec();
    leave.extend(osc7("file:///D:/after"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &leave);
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert_eq!(ev.cwd.as_deref(), Some(r"D:\after"));
}

/// Comma, quote, a `\\` anywhere, an ADS colon, and `..` that escapes
/// the drive are not a cwd and not an `explorer /select` argument.
#[test]
fn local_cwd_uses_the_link_forbidden_set() {
    // NEW-06: what a link refuses, a cwd refuses too
    for c in [
        '\u{200B}',
        '\u{2028}',
        '\u{FEFF}',
        '\u{E0041}',
        '\u{202E}',
        '\u{7}',
    ] {
        let p = format!(r"C:\work{c}dir");
        assert!(crate::link::is_forbidden(c));
        assert_eq!(accept_local_cwd(&p), None, "{c:?}");
    }
    assert_eq!(
        accept_local_cwd(r"C:\work\مشروع").as_deref(),
        Some(r"C:\work\مشروع")
    );
    // a Persian name spelled with ZWNJ is a real folder, not a spoof
    let fa = "C:\\work\\می\u{200C}خواهم";
    assert_eq!(accept_local_cwd(fa).as_deref(), Some(fa));
}

#[test]
fn launcher_dir_goes_through_the_cwd_gate() {
    // NEW-03
    let yes = |_: &str| true;
    let win = r"C:\Windows";
    assert_eq!(
        launcher_dir_from(r"C:\Users\a\proj", win, Some(r"C:\Apps\Bayan"), yes).as_deref(),
        Some(r"C:\Users\a\proj")
    );
    // UNC, device and verbatim forms never get as far as the probe
    let never = |_: &str| -> bool { panic!("probed a refused path") };
    for bad in [
        r"\\server\share",
        r"\\?\C:\Users",
        r"\\.\pipe\x",
        r"\??\C:\x",
    ] {
        assert_eq!(launcher_dir_from(bad, win, None, never), None, "{bad}");
    }
    // the Windows directory, in any spelling
    assert_eq!(
        launcher_dir_from(r"c:\windows\system32", win, None, yes),
        None
    );
    assert!(is_under(r"\\?\C:\Windows\System32", win));
    // Bayan's own folder (Explorer's default cwd) falls through to home
    assert_eq!(
        launcher_dir_from(
            r"C:\Users\a\Downloads",
            win,
            Some(r"c:\users\a\downloads\"),
            yes
        ),
        None
    );
    // a remote drive / reparse point / missing dir: the probe says no
    assert_eq!(launcher_dir_from(r"Z:\x", win, None, |_| false), None);
}

#[test]
fn prompt_nonce_never_falls_back_to_something_guessable() {
    // NEW-05
    assert_eq!(nonce_hex(None), NONCE_OFF);
    assert_eq!(nonce_hex(Some([0xab; 16])), "ab".repeat(16));
    // NONCE_OFF trusts nothing: no ;-split field can equal it, and it
    // is not the empty "trust everything" test nonce
    assert!(!NONCE_OFF.is_empty());
    for payload in [
        "A".to_string(),
        format!("A;{NONCE_OFF}"),
        "A;integration-off".into(),
        format!("D;0;{NONCE_OFF}"),
        format!("B{NONCE_OFF}"),
    ] {
        assert!(!osc133_trusted(payload.as_bytes(), NONCE_OFF), "{payload}");
    }
    assert!(osc133_trusted(b"A;n0nce", "n0nce"));
    assert!(osc133_trusted(b"B;n0nce", "n0nce"));
    // an empty nonce used to trust every mark. It trusts none.
    assert!(!osc133_trusted(b"A", ""));
    assert!(!osc133_trusted(b"B;x", ""));
    assert!(!osc133_trusted(b"D;0", ""));
    assert!(!osc133_trusted(b"A;n0nce", ""));
}

#[test]
fn an_empty_nonce_does_not_authorize_a_directory_change() {
    let size = TermSize { cols: 40, rows: 4 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p = Processor::new();
    let mut meta = SessionMeta::default();
    assert!(meta.prompt_nonce.is_empty());
    meta.running_cmd = "cat".into();
    let mut carry = Vec::new();
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]7;file:///C:/evil\x07",
    );
    assert!(ev.cwd.is_none());
    assert_eq!(meta.running_cmd, "cat");
    assert!(meta.marks.is_empty());
}

/// ABIMISMATCH-001: `RtlGenRandom` returns a one-byte BOOLEAN. With the
/// binding typed to match, a real call still yields a 32-hex nonce.
#[test]
fn prompt_nonce_comes_from_the_os_rng() {
    let a = fresh_prompt_nonce();
    assert_eq!(a.len(), 32, "{a}");
    assert!(a.bytes().all(|b| b.is_ascii_hexdigit()), "{a}");
    assert_ne!(a, fresh_prompt_nonce());
}

/// The window proxy's batching, over a test sink instead of winit: what
/// gets past `absorb` is what the proxy would post right away.
struct BatchListener(Arc<Mutex<EventBatch>>, Arc<Mutex<Vec<String>>>);

impl EventListener for BatchListener {
    fn send_event(&self, event: Event) {
        if let Some(event) = self.0.lock_or_recover().absorb(event) {
            self.1.lock_or_recover().push(format!("{event:?}"));
        }
    }

    fn reply(&self, text: String) -> Option<String> {
        match self.0.lock_or_recover().absorb(Event::PtyWrite(text)) {
            Some(Event::PtyWrite(text)) => Some(text),
            _ => None,
        }
    }
}

type BatchTerm = (
    Term<BatchListener>,
    Arc<Mutex<EventBatch>>,
    Arc<Mutex<Vec<String>>>,
);

fn batch_term() -> BatchTerm {
    let batch = Arc::new(Mutex::new(EventBatch::default()));
    let posted = Arc::new(Mutex::new(Vec::new()));
    let size = TermSize { cols: 40, rows: 6 };
    let listener = BatchListener(Arc::clone(&batch), Arc::clone(&posted));
    (Term::new(Config::default(), &size, listener), batch, posted)
}

fn run_batched(t: &mut Term<BatchListener>, batch: &Mutex<EventBatch>, data: &[u8]) -> ChunkOutput {
    let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
    batch.lock_or_recover().begin();
    let ev = process_chunk(&mut p, t, &mut meta, &mut carry, data);
    batch
        .lock_or_recover()
        .finish(ev.clean_claude, ev.status_queries, ev.pty_replies)
}

/// Primary DA lists Sixel (parameter 4, not the VT420 level 64) only
/// when the ConPTY host actually passes DCS through. A cursor report
/// is not rewritten.
#[test]
fn da1_advertises_sixel_only_when_passthrough_is_active() {
    let off = da1_reply(false);
    let on = da1_reply(true);
    assert_eq!(off, "\u{1b}[?6c");
    assert!(!da1_advertises_sixel(off), "{off:?}");
    assert!(da1_advertises_sixel(on), "{on:?}");
    assert!(on.starts_with("\u{1b}[?64;"), "{on:?}");
    assert!(on.contains(";4c"), "{on:?}");
    // The level itself contains the digit 4. That is not the attribute.
    assert!(!da1_advertises_sixel("\u{1b}[?64c"));
    assert!(da1_advertises_sixel("\u{1b}[?64;1;4;6c"));
    assert_eq!(map_pty_reply("\u{1b}[?6c".into(), false), "\u{1b}[?6c");
    assert_eq!(map_pty_reply("\u{1b}[?6c".into(), true), on);
    assert_eq!(
        map_pty_reply("\u{1b}[1;1R".into(), true),
        "\u{1b}[1;1R",
        "a cursor report is not a DA"
    );
}

/// RESEXHAUST-001: one read of BEL bytes and terminal queries used to
/// post one window event per byte or query, onto an unbounded queue.
/// The reader now hands over at most one bell and one capped reply write.
#[test]
fn a_flood_of_bells_and_queries_is_one_bell_and_one_capped_write() {
    let (mut t, batch, posted) = batch_term();
    let one = run_batched(&mut t, &batch, b"\x1b[c");
    assert!(!one.bell);
    assert!(!one.replies.is_empty(), "alacritty answers DA");

    let mut flood = Vec::new();
    for _ in 0..20_000 {
        flood.extend_from_slice(b"\x07\x1b[c");
    }
    let out = run_batched(&mut t, &batch, &flood);
    assert!(out.bell);
    assert!(out.replies.len() <= MAX_CHUNK_REPLY_BYTES);
    assert!(out.replies.len() > MAX_CHUNK_REPLY_BYTES - one.replies.len());
    // whole replies only, never a cut one
    assert_eq!(out.replies.len() % one.replies.len(), 0);
    assert_eq!(out.replies.replace(&one.replies, ""), "");
    assert!(
        posted.lock_or_recover().is_empty(),
        "nothing bypassed the batch"
    );
}

/// A program sends the OSC 7501 query and then DA1, and reads the answers
/// in order: DA1 on its own means the terminal has no program status.
#[test]
fn a_status_query_is_answered_before_the_device_attributes() {
    let (mut t, batch, _) = batch_term();
    let out = run_batched(&mut t, &batch, b"\x1b]7501;?\x1b\\\x1b[c");
    let rest = out.replies.strip_prefix(crate::status::QUERY_REPLY);
    assert!(rest.is_some_and(|r| r.ends_with('c')), "{:?}", out.replies);
}

/// The report reaches the window once, also when it was cut by a read.
#[test]
fn a_status_report_survives_a_split_read() {
    let (mut t, _, _) = batch_term();
    let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
    let mut feed = |b: &[u8]| process_chunk(&mut p, &mut t, &mut meta, &mut carry, b).status;
    assert_eq!(feed(b"out\x1b]7501;state=blo"), None);
    let status = feed(b"cked:app=claude\x1b\\more").flatten().unwrap();
    assert_eq!(status.state, crate::status::State::Blocked);
    assert_eq!(status.text, "claude");
    assert_eq!(feed(b"plain text"), None);
    assert_eq!(feed(b"\x1b]133;A\x07$ "), Some(None), "the program is gone");
}

/// A program asks what it wants to know and then DA1, which every terminal
/// answers: DA1 first means "not supported". Kitty's graphics and keyboard
/// documents both say to ask this way.
#[test]
fn answers_come_back_in_the_order_of_the_questions() {
    for question in [
        "\x1b[?u",
        "\x1b[>q",
        "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
    ] {
        let (mut t, batch, _) = batch_term();
        let out = run_batched(&mut t, &batch, format!("{question}\x1b[c").as_bytes());
        assert!(out.replies.ends_with("\x1b[?6c"), "{:?}", out.replies);
        assert!(out.replies.len() > 5, "{question:?} was answered");
    }
}

/// A read that ends inside a letter used to swallow the next one when a
/// third began before the fourth byte.
#[test]
fn a_read_that_ends_inside_a_letter_loses_nothing() {
    let text = "سلا ما é d ❤ 你a好";
    for cut in 0..=text.len() {
        let size = TermSize { cols: 40, rows: 6 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
        let (first, second) = text.as_bytes().split_at(cut);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, first);
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, second);
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        let seen: String = (0..text.chars().count() + 2)
            .map(|x| &row[Column(x)])
            .filter(|c| {
                !c.flags
                    .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER)
            })
            .map(|c| c.c)
            .collect();
        assert_eq!(seen, text, "cut at byte {cut}");
    }
}

#[test]
fn bayans_own_replies_share_the_cap_and_keep_their_order() {
    let (mut t, batch, _) = batch_term();
    // kitty protocol off: `process_chunk` answers `CSI ? u` itself
    let mut flood = b"\x1b[c".to_vec();
    for _ in 0..20_000 {
        flood.extend_from_slice(b"\x1b[?u");
    }
    let out = run_batched(&mut t, &batch, &flood);
    assert!(out.replies.len() <= MAX_CHUNK_REPLY_BYTES);
    let kitty = out
        .replies
        .find("\x1b[?0u")
        .expect("a kitty reply got through");
    assert!(
        out.replies[..kitty].ends_with('c'),
        "alacritty's DA reply comes first"
    );

    // Claude mode's Ctrl+L rides in the same write, ahead of Bayan's replies
    batch.lock_or_recover().begin();
    let out = batch
        .lock_or_recover()
        .finish(true, 0, vec!["\x1b[?0u".into()]);
    assert_eq!(out.replies, "\x0c\x1b[?0u");
}

#[test]
fn outside_a_read_events_pass_straight_through() {
    let mut batch = EventBatch::default();
    assert!(matches!(batch.absorb(Event::Bell), Some(Event::Bell)));
    assert!(matches!(
        batch.absorb(Event::PtyWrite("x".into())),
        Some(Event::PtyWrite(s)) if s == "x"
    ));
    batch.begin();
    assert!(batch.absorb(Event::Bell).is_none());
    assert!(matches!(batch.absorb(Event::Wakeup), Some(Event::Wakeup)));
    let out = batch.finish(false, 0, Vec::new());
    assert!(out.bell);
    // finish ends the read: the next bell is immediate again
    assert!(matches!(batch.absorb(Event::Bell), Some(Event::Bell)));
}

#[test]
fn a_write_error_is_reported_once_until_the_window_shows_it() {
    let pending = std::sync::atomic::AtomicBool::new(false);
    assert!(first_report(&pending));
    assert!(!first_report(&pending));
    assert!(!first_report(&pending));
    pending.store(false, std::sync::atomic::Ordering::Release);
    assert!(first_report(&pending));
}

#[test]
fn a_missing_exit_code_is_not_reported_as_success() {
    // BAYAN-013
    assert_eq!(CmdOutcome::from_exit(Some(0)), CmdOutcome::Ok);
    assert_eq!(CmdOutcome::from_exit(Some(2)), CmdOutcome::Failed);
    assert_eq!(CmdOutcome::from_exit(None), CmdOutcome::Unknown);
    assert_ne!(CmdOutcome::Unknown.title(), CmdOutcome::Ok.title());
}

#[test]
fn a_poisoned_lock_is_recovered_not_fatal() {
    // BAYAN-015
    let m = Arc::new(Mutex::new(5));
    let m2 = Arc::clone(&m);
    let _ = std::thread::spawn(move || {
        let _g = m2.lock_or_recover();
        panic!("reader thread dies holding the lock");
    })
    .join();
    assert!(m.is_poisoned());
    assert_eq!(*m.lock_or_recover(), 5);
}

#[test]
fn local_cwd_rejects_select_injection_and_ads() {
    for bad in [
        r"C:\x,/root,\\evil\share",
        r"C:\foo\\bar",
        "C:/foo//bar",
        "C:\\foo\"bar",
        r"C:\..\..\evil",
        r"C:\a.txt:evil.exe",
        r"C:\evil.exe::$DATA",
        r"C:\work\..\..\..\Windows",
    ] {
        assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
    }
    assert_eq!(accept_local_cwd(r"C:\a\..\b").as_deref(), Some(r"C:\b"));
    assert_eq!(accept_local_cwd(r"C:\a\.\b").as_deref(), Some(r"C:\a\b"));
    assert_eq!(accept_local_cwd(r"  C:\src  ").as_deref(), Some(r"C:\src"));
    assert_eq!(
        accept_local_cwd(r"C:\work\src\..\lib.rs").as_deref(),
        Some(r"C:\work\lib.rs")
    );
}

/// COM0/LPT0, superscript digits, the `$` devices, and a space before the
/// extension. `COM10` stays a normal directory. A device component is
/// rejected even when `..` would have popped it.
#[test]
fn local_cwd_rejects_spaced_superscript_and_dollar_devices() {
    let superscripts = [
        '\u{2070}', '\u{00B9}', '\u{00B2}', '\u{00B3}', '\u{2074}', '\u{2075}', '\u{2076}',
        '\u{2077}', '\u{2078}', '\u{2079}',
    ];
    for (i, digit) in superscripts.iter().enumerate() {
        let com = format!("C:\\COM{digit}");
        let lpt = format!("C:\\lpt{digit}.txt");
        assert_eq!(accept_local_cwd(&com), None, "COM superscript {i} in {com}");
        assert_eq!(accept_local_cwd(&lpt), None, "LPT superscript {i} in {lpt}");
    }
    for bad in [
        r"C:\COM0",
        r"C:\LPT0",
        r"C:\com0.txt",
        r"C:\CON .txt",
        r"C:\con .TXT",
        r"C:\CONIN$",
        r"C:\CONOUT$",
        r"C:\CLOCK$",
        r"C:\foo\CONIN$.txt",
        r"C:\CON\..\Users",
    ] {
        assert_eq!(accept_local_cwd(bad), None, "accepted {bad:?}");
    }
    assert_eq!(accept_local_cwd(r"C:\COM10").as_deref(), Some(r"C:\COM10"));
    assert_eq!(accept_local_cwd(r"C:\LPT10").as_deref(), Some(r"C:\LPT10"));
}

#[test]
fn progress_reports_parse_every_state_and_the_last_one_wins() {
    assert_eq!(
        parse_progress(b"1;42"),
        Some(Some(Progress {
            state: ProgressState::Normal,
            percent: 42
        }))
    );
    assert_eq!(
        parse_progress(b"2;7"),
        Some(Some(Progress {
            state: ProgressState::Error,
            percent: 7
        }))
    );
    assert_eq!(
        parse_progress(b"3"),
        Some(Some(Progress {
            state: ProgressState::Indeterminate,
            percent: 0
        }))
    );
    assert_eq!(
        parse_progress(b"4;50"),
        Some(Some(Progress {
            state: ProgressState::Paused,
            percent: 50
        }))
    );
    assert_eq!(parse_progress(b"0"), Some(None), "state 0 clears");
    assert_eq!(
        parse_progress(b"1;250").unwrap().unwrap().percent,
        100,
        "clamped"
    );
    assert_eq!(parse_progress(b"9;1"), None, "unknown state ignored");
    assert_eq!(parse_progress(b"x"), None);
    // a burst collapses to its final value, through the real chunk path
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]9;4;1;10\x07work\x1b]9;4;1;90\x07",
    );
    assert_eq!(ev.progress.unwrap().unwrap().percent, 90);
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;4;0;0\x07");
    assert_eq!(ev.progress, Some(None));
    // the cwd report shares the OSC 9 prefix and must not be mistaken
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;9;C:\\x\x07");
    assert_eq!(ev.progress, None);
    assert_eq!(ev.notify, None);
}

/// A program killed mid-report never sends its own 9;4;0, so the bar
/// would sit on the tab for the rest of the session. Coming back to a
/// prompt means nothing is running, which is the same information.
#[test]
fn a_returning_prompt_clears_a_stale_progress_bar() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b]9;4;1;40\x07");
    assert_eq!(ev.progress.unwrap().unwrap().percent, 40);
    // Ctrl+C: the shell prints a fresh prompt, the program said nothing
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07PS> ",
    );
    assert_eq!(ev.progress, Some(None), "a returning prompt must clear it");
    // a finished command does the same
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;D;0;n0nce\x07",
    );
    assert_eq!(ev.progress, Some(None));
    // but a report in the SAME chunk is live, not stale: it wins
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07\x1b]9;4;1;70\x07",
    );
    assert_eq!(ev.progress.unwrap().unwrap().percent, 70);
    // and an ordinary chunk still reports nothing either way
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"just output\r\n");
    assert_eq!(ev.progress, None);
}

#[test]
fn notification_sequences_in_three_dialects() {
    // iTerm2 / ConEmu message form: no program title
    assert_eq!(
        scan_notify(b"\x1b]9;Build done\x07"),
        Some((String::new(), "Build done".into()))
    );
    // ConEmu subcommands are not messages
    assert_eq!(scan_notify(b"\x1b]9;4;1;50\x07"), None);
    assert_eq!(scan_notify(b"\x1b]9;9;C:\\Users\x07"), None);
    // rxvt-unicode form (Ghostty/WezTerm), ESC-backslash terminated
    assert_eq!(
        scan_notify(b"\x1b]777;notify;Claude;needs your approval\x1b\\"),
        Some(("Claude".into(), "needs your approval".into()))
    );
    // kitty form: title chunk and body chunk
    assert_eq!(
        scan_notify(b"\x1b]99;i=1:p=title;Tests\x07"),
        Some(("Tests".into(), String::new()))
    );
    assert_eq!(
        scan_notify(b"\x1b]99;i=1:d=1;all green\x07"),
        Some((String::new(), "all green".into()))
    );
    // several in one read: the LAST one is what the user sees
    assert_eq!(
        scan_notify(b"\x1b]9;first\x07 x \x1b]777;notify;T;second\x07"),
        Some(("T".into(), "second".into()))
    );
    assert_eq!(scan_notify(b"plain text"), None);
}

#[test]
fn notification_requires_a_terminator() {
    // NEW-01: an unterminated request is not a notification, in any dialect
    assert_eq!(scan_notify(b"\x1b]9;Build done"), None);
    assert_eq!(scan_notify(b"\x1b]777;notify;T;body"), None);
    assert_eq!(scan_notify(b"\x1b]99;i=1:p=title;Tests"), None);
    // an ESC that is not ST does not terminate it either
    assert_eq!(scan_notify(b"\x1b]9;Build done\x1b[0m"), None);
    // a terminated request after an unterminated one still counts
    assert_eq!(
        scan_notify(b"\x1b]9;half \x1b]9;whole\x07"),
        Some((String::new(), "whole".into()))
    );
}

#[test]
fn notification_text_is_sanitized_and_capped() {
    // controls, bidi overrides and zero-width characters are gone
    assert_eq!(
        scan_notify("\x1b]777;notify;Win\u{202E}dows\u{200B};a\tb\u{2028}c\x07".as_bytes()),
        Some(("Win dows".into(), "a b c".into()))
    );
    // long text is cut, with an ellipsis, at the caps
    let long = "x".repeat(1000);
    let seq = format!("\x1b]777;notify;{long};{long}\x07");
    let (t, b) = scan_notify(seq.as_bytes()).unwrap();
    assert_eq!(t.chars().count(), NOTIFY_TITLE_MAX);
    assert_eq!(b.chars().count(), NOTIFY_BODY_MAX);
    assert!(t.ends_with('…') && b.ends_with('…'));
    // R-06: invisible fillers and variation selectors are gone too
    assert_eq!(
        scan_notify("\x1b]9;a\u{3164}b\u{FE0F}c\u{E0100}d\x07".as_bytes()),
        Some((String::new(), "a b c d".into()))
    );
    // whitespace-only after cleaning: nothing to show
    assert_eq!(scan_notify("\x1b]9;\u{200B}\u{200B}\x07".as_bytes()), None);
}

#[test]
fn posh_config_parses_common_profile_lines() {
    assert_eq!(
        parse_posh_config(
            r#"oh-my-posh init pwsh --config "C:\Users\Admin\.poshthemes\night-owl.omp.json" | Invoke-Expression"#
        ),
        Some(r"C:\Users\Admin\.poshthemes\night-owl.omp.json".to_string())
    );
    assert_eq!(
        parse_posh_config("oh-my-posh init powershell --config 'D:\\t\\x.omp.json' | iex"),
        Some(r"D:\t\x.omp.json".to_string())
    );
    assert_eq!(
        parse_posh_config("oh-my-posh init pwsh --config C:\\plain\\path.omp.json | iex"),
        Some(r"C:\plain\path.omp.json".to_string())
    );
    // commented-out lines and unrelated profiles yield nothing
    assert_eq!(
        parse_posh_config("# oh-my-posh init pwsh --config x.json\nSet-Alias g git"),
        None
    );
}

struct PtyLog(Arc<Mutex<Vec<String>>>);

impl EventListener for PtyLog {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0.lock_or_recover().push(text);
        }
    }
}

/// EventProxy's colour path with a fixed table instead of the global.
struct ColorLog(Option<QueryColors>, Arc<Mutex<Vec<String>>>);

impl EventListener for ColorLog {
    fn send_event(&self, event: Event) {
        if let Some(Event::PtyWrite(text)) = answer_color_query(event, self.0.as_ref()) {
            self.1.lock_or_recover().push(text);
        }
    }
}

fn color_replies(table: Option<QueryColors>, input: &[u8]) -> Vec<String> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let size = TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(Config::default(), &size, ColorLog(table, Arc::clone(&log)));
    let mut p: Processor = Processor::new();
    p.advance(&mut t, input);
    let out = log.lock_or_recover().clone();
    out
}

fn sample_colors() -> QueryColors {
    let mut c = [(0xaa, 0xbb, 0xcc); 259];
    c[1] = (0xcf, 0x22, 0x2e);
    c[256] = (0xe6, 0xed, 0xf3);
    c[257] = (0x0d, 0x11, 0x17);
    c
}

#[test]
fn color_queries_are_answered_with_the_painted_colours() {
    let got = color_replies(
        Some(sample_colors()),
        b"\x1b]11;?\x07\x1b]10;?\x1b\\\x1b]4;1;?\x07\x1b]12;?\x07",
    );
    assert_eq!(
        got,
        [
            "\x1b]11;rgb:0d0d/1111/1717\x07",
            "\x1b]10;rgb:e6e6/eded/f3f3\x1b\\",
            "\x1b]4;1;rgb:cfcf/2222/2e2e\x07",
            "\x1b]12;rgb:aaaa/bbbb/cccc\x07",
        ]
    );
}

#[test]
fn without_a_colour_table_a_query_gets_no_reply() {
    // before the first renderer: silence (programs time out), never a
    // made-up colour
    assert!(color_replies(None, b"\x1b]11;?\x07").is_empty());
    // a set is not a query
    assert!(color_replies(Some(sample_colors()), b"\x1b]11;#ffffff\x07").is_empty());
}

#[test]
fn a_program_hears_whether_the_colours_are_dark_or_light() {
    let mut table: QueryColors = [(0, 0, 0); 259];
    table[256] = (230, 230, 230);
    assert_eq!(color_replies(Some(table), b"\x1b[?996n"), ["\x1b[?997;1n"]);
    (table[256], table[257]) = ((20, 20, 20), (250, 250, 245));
    assert_eq!(color_replies(Some(table), b"\x1b[?996n"), ["\x1b[?997;2n"]);
    assert!(color_replies(None, b"\x1b[?996n").is_empty());
}

/// The reply is read when the query arrives, not when the listener was
/// built. That is the theme switch: `set_query_colors` replaces the
/// table, and the next OSC 11 hears the new background.
#[test]
fn a_theme_change_is_the_next_colour_reply() {
    let table = Arc::new(Mutex::new(sample_colors()));
    struct Live(Arc<Mutex<QueryColors>>, Arc<Mutex<Vec<String>>>);
    impl EventListener for Live {
        fn send_event(&self, event: Event) {
            let colors = *self.0.lock_or_recover();
            if let Some(Event::PtyWrite(text)) = answer_color_query(event, Some(&colors)) {
                self.1.lock_or_recover().push(text);
            }
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let size = TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(
        Config::default(),
        &size,
        Live(Arc::clone(&table), Arc::clone(&log)),
    );
    let mut p: Processor = Processor::new();
    p.advance(&mut t, b"\x1b]11;?\x07");
    assert_eq!(
        log.lock_or_recover().as_slice(),
        ["\x1b]11;rgb:0d0d/1111/1717\x07"]
    );
    let dracula = crate::render::theme_by_name("Dracula").unwrap();
    assert_ne!(dracula.bg, (0x0d, 0x11, 0x17));
    table.lock_or_recover()[257] = dracula.bg;
    p.advance(&mut t, b"\x1b]11;?\x07");
    let (r, g, b) = dracula.bg;
    assert_eq!(
        log.lock_or_recover().as_slice(),
        [
            "\x1b]11;rgb:0d0d/1111/1717\x07",
            format!("\x1b]11;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x07").as_str(),
        ]
    );
}

/// What EventProxy posts for one event, without the winit proxy.
struct HostProbe {
    pane: u64,
    writes: Arc<Mutex<Vec<String>>>,
    loads: Arc<Mutex<Vec<alacritty_terminal::term::ClipboardType>>>,
}

impl EventListener for HostProbe {
    fn send_event(&self, event: Event) {
        let Some(event) = prepare_event(self.pane, event) else {
            return;
        };
        match event {
            Event::PtyWrite(text) => self.writes.lock_or_recover().push(text),
            Event::ClipboardLoad(kind, _) => self.loads.lock_or_recover().push(kind),
            _ => {}
        }
    }
}

fn host_feed(
    pane: u64,
    config: Config,
    input: &[u8],
) -> (Vec<String>, Vec<alacritty_terminal::term::ClipboardType>) {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let loads = Arc::new(Mutex::new(Vec::new()));
    let size = TermSize { cols: 80, rows: 24 };
    let mut t = Term::new(
        config,
        &size,
        HostProbe {
            pane,
            writes: Arc::clone(&writes),
            loads: Arc::clone(&loads),
        },
    );
    let mut p: Processor = Processor::new();
    p.advance(&mut t, input);
    let writes = writes.lock_or_recover().clone();
    let loads = loads.lock_or_recover().clone();
    (writes, loads)
}

/// `CSI 14 t` is the text area in pixels, from the cell size and the
/// pane's grid. No metrics yet means no reply.
#[test]
fn text_area_size_comes_from_the_cell_grid() {
    let pane = u64::MAX;
    clear_text_area_grid(pane);
    let (writes, _) = host_feed(pane, Config::default(), b"\x1b[14t");
    assert!(writes.is_empty(), "no cell size yet: {writes:?}");

    // 9.2px → 9, 18.6px → 19. 24×19 by 80×9.
    set_text_area_cell(9.2, 18.6);
    set_text_area_grid(pane, 80, 24);
    let (writes, _) = host_feed(pane, Config::default(), b"\x1b[14t");
    assert_eq!(writes, ["\x1b[4;456;720t"]);
    clear_text_area_grid(pane);
}

/// Default config writes nothing for an OSC 52 read. When the emulator
/// does deliver `ClipboardLoad`, it is forwarded and still not answered
/// — not even with an empty OSC 52. The read flag does not change that
/// until the clipboard is actually read.
#[test]
fn osc52_query_writes_nothing_and_the_load_is_forwarded() {
    use alacritty_terminal::term::ClipboardType;
    assert!(!crate::config::UserConfig::default().osc52_read_enabled());

    let (writes, loads) = host_feed(1, Config::default(), b"\x1b]52;c;?\x07");
    assert!(
        writes.is_empty(),
        "default config must not PtyWrite an OSC 52 reply: {writes:?}"
    );
    assert!(loads.is_empty(), "OnlyCopy never emits the load");

    // The live pane asks alacritty to deliver the load (OnlyPaste) and
    // then refuses the reply.
    let cfg = Config {
        osc52: Osc52::OnlyPaste,
        ..Config::default()
    };
    let (writes, loads) = host_feed(1, cfg, b"\x1b]52;c;?\x07");
    assert!(writes.is_empty(), "{writes:?}");
    assert_eq!(loads, vec![ClipboardType::Clipboard]);
}

#[test]
fn new_pty_advertises_a_standard_terminfo_entry_and_truecolor() {
    let mut cmd = CommandBuilder::new("ssh.exe");
    cmd.env("TERM", "unknown-parent-terminal");
    terminal_environment(&mut cmd);
    assert_eq!(
        cmd.get_env("TERM"),
        Some(std::ffi::OsStr::new("xterm-256color"))
    );
    assert_eq!(
        cmd.get_env("COLORTERM"),
        Some(std::ffi::OsStr::new("truecolor"))
    );
    assert_eq!(
        cmd.get_env("TERM_PROGRAM"),
        Some(std::ffi::OsStr::new("Bayan"))
    );
}

#[test]
fn clipboard_read_needs_focused_explicit_permission_and_is_size_bounded() {
    for enabled in [false, true] {
        for window in [false, true] {
            for pane in [false, true] {
                assert_eq!(
                    allow_osc52_read(enabled, window, pane),
                    enabled && window && pane
                );
            }
        }
    }
    assert_eq!(
        approved_clipboard_reply("مرحبا"),
        Some("\x1b]52;c;2YXYsdit2KjYpw==\x07".into())
    );
    assert!(approved_clipboard_reply(&"x".repeat(OSC52_MAX_BYTES + 1)).is_none());
    assert!(approved_clipboard_reply(&"x".repeat(OSC52_MAX_BYTES)).is_some());
    assert_eq!(approved_clipboard_reply(""), Some("\x1b]52;c;\x07".into()));
}

#[test]
fn clipboard_query_flood_is_rate_limited_even_across_batches() {
    use alacritty_terminal::term::ClipboardType;
    let query = || {
        Event::ClipboardLoad(
            ClipboardType::Clipboard,
            std::sync::Arc::new(|s| s.to_string()),
        )
    };
    let mut batch = EventBatch::default();
    assert!(batch.absorb(query()).is_some());
    batch.begin();
    for _ in 0..1000 {
        assert!(batch.absorb(query()).is_none());
    }
    batch.finish(false, 0, vec![]);
    assert!(batch.absorb(query()).is_none());
    batch.clipboard_read_after = Some(Instant::now());
    assert!(batch.absorb(query()).is_some());
}

struct KittyFixture {
    term: Term<PtyLog>,
    parser: Processor,
    meta: SessionMeta,
    carry: Vec<u8>,
    log: Arc<Mutex<Vec<String>>>,
}

fn kitty_term(protocol: bool) -> KittyFixture {
    let log = Arc::new(Mutex::new(Vec::new()));
    let size = TermSize { cols: 40, rows: 6 };
    // Off means the parser never touches its keyboard stack. The probe
    // reply is synthesized by process_chunk, not by alacritty.
    let config = Config {
        kitty_keyboard: protocol,
        ..Config::default()
    };
    KittyFixture {
        term: Term::new(config, &size, PtyLog(Arc::clone(&log))),
        parser: Processor::new(),
        meta: SessionMeta {
            kitty_protocol: protocol,
            prompt_nonce: "n0nce".into(),
            ..SessionMeta::default()
        },
        carry: Vec::new(),
        log,
    }
}

fn take_writes(log: &Mutex<Vec<String>>) -> Vec<String> {
    std::mem::take(&mut *log.lock_or_recover())
}

#[test]
fn kitty_push_pop_set_and_query() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    let kitty = TermMode::KITTY_KEYBOARD_PROTOCOL;

    // a probe before any push reports 0 and must not invent a stack level
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(kitty));

    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    let other_flags = kitty.difference(TermMode::DISAMBIGUATE_ESC_CODES);
    assert!(!t.mode().intersects(other_flags));

    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>31u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?31u".to_string()]);
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert!(t.mode().contains(TermMode::REPORT_ASSOCIATED_TEXT));

    // pop restores the pushed 1, not zero — and not a phantom from the probe
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);

    // CSI = updates flags in place: union alternate (4) onto 1, then
    // clear disambiguate (bit 1) with mode 3. The query must report the
    // mode bits, which stock 0.26 would not — it answers from the stack.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=4;2u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?5u".to_string()]);
    assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=1;3u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?4u".to_string()]);
    assert!(!t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));

    // clearing the last bit with CSI = must answer 0, not the stale push
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[=0u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(kitty));

    // rebuild a primary level, then check the alternate screen's own stack
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>4u");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h\x1b[?u");
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(kitty));
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[>8u\x1b[?1049l\x1b[?u",
    );
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
    assert_eq!(take_writes(&log), vec!["\x1b[?4u".to_string()]);
}

#[test]
fn kitty_protocol_off_ignores_push_and_answers_zero() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(false);
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[>31u\x1b[=1u\x1b[<u\x1b[?u",
    );
    // We answer. The parser's kitty_keyboard flag is false, so it does not.
    assert!(take_writes(&log).is_empty());
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    // a second probe is still zero — nothing stuck from the dropped push
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    assert!(take_writes(&log).is_empty());
}

/// XTVERSION is answered once, wherever the reads cut it; a cursor shape,
/// which ends in the same letter, is not a question. Mode 2027 (clusters
/// share cells) is on for good.
#[test]
fn a_program_is_told_which_terminal_this_is() {
    let name = format!("\x1bP>|Bayan {}\x1b\\", env!("CARGO_PKG_VERSION"));
    for (reads, answers) in [
        (&[&b"a\x1b[>qb"[..]][..], 1),
        (&[b"\x1b[>0q"], 1),
        (&[b"a\x1b[", b">", b"qb"], 1),
        (&[b"\x1b[2 q", b"\x1b[q\x1b[>1q"], 0),
    ] {
        let KittyFixture {
            term: mut t,
            parser: mut p,
            mut meta,
            mut carry,
            log,
        } = kitty_term(false);
        let mut replies = Vec::new();
        for read in reads {
            replies.extend(process_chunk(&mut p, &mut t, &mut meta, &mut carry, read).pty_replies);
        }
        assert_eq!(replies, vec![name.clone(); answers], "{reads:?}");
        process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?2027$p");
        assert_eq!(take_writes(&log), ["\x1b[?2027;3$y"]);
    }
}

/// The BiDi filter emits one `Bytes` item for the query and another for
/// the text after the stripped BDSM. `merge_chunk` has to keep both
/// replies, or the `CSI ?0u` answer never reaches the PTY.
#[test]
fn kitty_query_reply_survives_merged_chunks() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(false);
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u\x1b[8lNEXT");
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    assert!(take_writes(&log).is_empty());
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    assert_eq!(row[Column(0)].c, 'N');
    assert_eq!(row[Column(1)].c, 'E');
    assert_eq!(row[Column(2)].c, 'X');
    assert_eq!(row[Column(3)].c, 'T');

    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?u\x1b[8l\x1b[?u",
    );
    assert_eq!(
        ev.pty_replies,
        vec!["\x1b[?0u".to_string(), "\x1b[?0u".to_string()]
    );
}

/// A `133;D` that does not carry the session nonce must not authorize
/// the OSC 7 after it. The real prompt (D and A, both with the nonce)
/// still stores the directory. Idle OSC 7, the clink case, does too.
#[test]
fn spoofed_133_d_does_not_accept_osc7_without_the_nonce() {
    let osc7 = |url: &str| {
        let mut v = b"\x1b]7;".to_vec();
        v.extend_from_slice(url.as_bytes());
        v.push(0x07);
        v
    };
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.prompt_nonce = "n0nce".into();
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &osc7("file:///C:/work"),
    );
    assert_eq!(
        ev.cwd.as_deref(),
        Some(r"C:\work"),
        "idle OSC 7 needs no 133"
    );

    meta.running_cmd = "cat".into();
    meta.bidi_mut().mode = crate::bidi_ctl::BidiMode::Explicit;
    let mut spoof = b"\x1b]133;D;0\x07".to_vec();
    spoof.extend(osc7("file:///C:/evil"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &spoof);
    assert!(ev.cwd.is_none());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));
    assert_eq!(
        meta.running_cmd, "cat",
        "a spoofed D must not clear the command"
    );
    assert_eq!(
        meta.bidi.mode,
        crate::bidi_ctl::BidiMode::Implicit,
        "bidi still resets on any D"
    );

    let mut both = b"\x1b]133;D;0\x07\x1b]133;A\x07".to_vec();
    both.extend(osc7("file:///C:/evil"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &both);
    assert!(ev.cwd.is_none());
    assert_eq!(meta.running_cmd, "cat");

    // D with the nonce ends the command but does not arm the report.
    let mut only_d = b"\x1b]133;D;0;n0nce\x07".to_vec();
    only_d.extend(osc7("file:///C:/afterd"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &only_d);
    assert!(ev.cwd.is_none());
    assert!(meta.running_cmd.is_empty());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

    meta.running_cmd = "cat".into();
    let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
    prompt.extend(osc7("file:///C:/from7"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &prompt);
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
    assert!(meta.running_cmd.is_empty());
}

/// NEW-02: with a session nonce, only the wrapper's B (carrying it)
/// arms "at prompt"; a bare `133;B` from output clears it instead.
#[test]
fn osc133_b_needs_the_session_nonce() {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.prompt_nonce = "n0nce".into();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"PS> \x1b]133;B\x07");
    assert!(!meta.at_prompt, "a bare B must not arm at_prompt");
    assert_eq!(meta.prompt_col, None, "nor move the prompt column");
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\r\nPS> \x1b]133;B;n0nce\x07",
    );
    assert!(meta.at_prompt);
    assert_eq!(meta.prompt_col, Some(4));
    // a nested program prints a spoofed B: back to "not at prompt"
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;B;other\x07",
    );
    assert!(!meta.at_prompt);
    // the wrapper really does send B with the nonce
    // R-08: the live wrapper reads the nonce from a variable set from
    // the environment, never a literal on the command line
    let live = shell_integration_ps(NONCE_PS_EXPR);
    assert_eq!(live.matches(NONCE_PS_EXPR).count(), 3);
    assert!(
        live.contains("]133;B;$($global:__BY_N)$([char]7)"),
        "{live}"
    );
    let cap = nonce_capture_ps();
    assert!(
        cap.starts_with("$global:__BY_N=$env:BAYAN_PROMPT_NONCE;"),
        "{cap}"
    );
    assert!(cap.contains("Remove-Item Env:BAYAN_PROMPT_NONCE"), "{cap}");
    let ps = shell_integration_ps("n0nce");
    assert!(ps.contains("]133;B;n0nce$([char]7)"), "{ps}");
    assert_eq!(ps.matches("n0nce").count(), 3, "D, A and B each carry it");
}

struct MarkState {
    exits: Vec<Option<i32>>,
    at_prompt: bool,
    screen: String,
}

fn mark_state(bytes: &[u8]) -> MarkState {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.prompt_nonce = "n0nce".into();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, bytes);
    let mut screen = String::new();
    for line in 0..t.screen_lines() {
        let row = &t.grid()[alacritty_terminal::index::Line(line as i32)];
        for col in 0..t.columns() {
            screen.push(row[Column(col)].c);
        }
        screen.push('\n');
    }
    MarkState {
        exits: meta.marks.iter().map(|m| m.exit).collect(),
        at_prompt: meta.at_prompt,
        screen,
    }
}

/// nu (Option B) emits native OSC 133/633 marks: ST-terminated, with
/// property fields (`k=i;click_events=1`), and NO nonce. They must parse
/// as untrusted — like cmd — recording no command blocks or exit codes and
/// never arming at_prompt. The `P` property mark is inert. The OSC bytes
/// are not rendered as cells.
#[test]
fn nu_native_marks_are_untrusted_like_cmd() {
    let native = b"\x1b]133;A;k=i;click_events=1\x1b\\nu> \x1b]133;B\x1b\\\
                   \x1b]133;C\x1b\\echo hi\r\n\x1b]133;D;0\x1b\\\x1b]133;P;k=r\x1b\\";
    let s = mark_state(native);
    assert!(
        s.exits.is_empty(),
        "untrusted A/D record no blocks: {:?}",
        s.exits
    );
    assert!(!s.at_prompt, "untrusted B must not arm at_prompt");
    assert!(
        !s.screen.contains("k=i"),
        "OSC must not render: {:?}",
        s.screen
    );
    // The same frame WITH the nonce is trusted (parity check): block + exit.
    let trusted = b"\x1b]133;A;n0nce\x1b\\nu> \x1b]133;B;n0nce\x1b\\\
                    \x1b]133;C;n0nce\x1b\\echo hi\r\n\x1b]133;D;0;n0nce\x1b\\";
    let s = mark_state(trusted);
    assert_eq!(s.exits, vec![Some(0)]);
    assert!(s.at_prompt);
}

/// Bash and zsh print the same D/A/B frame as PowerShell, plus a C when
/// the command starts. C is not a prompt boundary, so the blocks and
/// the exit code match. The OSC bytes are not cells, including when the
/// prompt is Arabic.
#[test]
fn bash_and_zsh_marks_match_powershell_and_stay_off_the_screen() {
    let nonce = "n0nce";
    let prompt = "بيان $ ";
    let ps = format!(
        "\x1b]133;D;0;{nonce}\x07\x1b]133;A;{nonce}\x07{prompt}\x1b]133;B;{nonce}\x07out\r\n\x1b]133;D;4;{nonce}\x07\x1b]133;A;{nonce}\x07{prompt}\x1b]133;B;{nonce}\x07"
    );
    let mut bash = crate::shellint::trusted_prompt_frame(0, nonce, prompt);
    bash.extend(crate::shellint::command_started_mark(nonce));
    bash.extend(b"out\r\n");
    bash.extend(crate::shellint::trusted_prompt_frame(4, nonce, prompt));
    let ps_state = mark_state(ps.as_bytes());
    let bash_state = mark_state(&bash);
    assert_eq!(bash_state.exits, ps_state.exits);
    assert_eq!(bash_state.at_prompt, ps_state.at_prompt);
    assert_eq!(ps_state.exits, vec![Some(4), None]);
    assert!(ps_state.at_prompt);
    for screen in [&ps_state.screen, &bash_state.screen] {
        assert!(screen.contains("بيان"), "{screen:?}");
        assert!(!screen.contains("133"), "{screen:?}");
        assert!(!screen.contains('\u{1b}'), "{screen:?}");
    }
}

/// cmd emits A and B with ST, no D and no nonce, so they are exactly as
/// untrusted as bytes any program in the pane could print: A resets the
/// BiDi mode the last command left on, and nothing else. No block, no
/// "at a prompt", the running command stays, and an OSC 7 after them
/// is not accepted.
#[test]
fn cmd_marks_are_untrusted() {
    let mut bytes = crate::shellint::cmd_prompt_frame("> ");
    bytes.extend(b"dir\r\n");
    bytes.extend(crate::shellint::cmd_prompt_frame("> "));
    let state = mark_state(&bytes);
    assert!(!state.at_prompt);
    assert!(state.exits.is_empty(), "{:?}", state.exits);
    assert!(state.screen.contains('>'));
    assert!(!state.screen.contains("133"), "{:?}", state.screen);
    assert!(!state.screen.contains('\u{1b}'));

    let (mut t, mut p, mut meta, mut carry) = test_term();
    meta.prompt_nonce = "n0nce".into();
    meta.running_cmd = "evil".into();
    meta.bidi_mut().mode = crate::bidi_ctl::BidiMode::Explicit;
    let mut forged = crate::shellint::cmd_prompt_frame("> ");
    forged.extend(osc7_of("file:///C:/evil"));
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, &forged);
    assert!(ev.cwd.is_none());
    assert_eq!(meta.running_cmd, "evil");
    assert!(!meta.at_prompt);
    assert_eq!(meta.bidi.mode, crate::bidi_ctl::BidiMode::Implicit);
}

#[test]
fn the_powershell_wrapper_carries_marks_only_when_integration_is_on() {
    // The integration gate now lives inside shellint::prepare; the
    // wrapper's own contract is asserted as data, not by scanning spawn.
    assert!(!powershell_setup(false, true, None, false).contains("133;"));
    assert!(powershell_setup(false, true, None, true).contains("133;"));
}

fn osc7_of(url: &str) -> Vec<u8> {
    let mut v = b"\x1b]7;".to_vec();
    v.extend_from_slice(url.as_bytes());
    v.push(0x07);
    v
}

/// Prompt showing, nonce set, cwd already `C:\work` from an idle OSC 7.
fn prompt_ready() -> (Term<VoidListener>, Processor, SessionMeta, Vec<u8>) {
    let (mut t, mut p, mut meta, mut carry) = test_term();
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"PS> \x1b]133;B;n0nce\x07",
    );
    assert!(meta.at_prompt);
    assert_eq!(meta.prompt_col, Some(4));
    meta.prompt_nonce = "n0nce".into();
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &osc7_of("file:///C:/work"),
    );
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\work"));
    (t, p, meta, carry)
}

/// Enter already happened and `running_cmd` is empty. OSC 7 from the
/// command is refused until a trusted 133 A. A spoofed D does not clear
/// `cmd_pending`.
fn assert_pending_blocks_osc7(
    t: &mut Term<VoidListener>,
    p: &mut Processor,
    meta: &mut SessionMeta,
    carry: &mut Vec<u8>,
    expected_command: &str,
) {
    assert_eq!(
        meta.running_cmd, expected_command,
        "command capture must match this scenario"
    );
    assert!(
        meta.cmd_pending,
        "Enter at the prompt must arm the nonce gate"
    );
    let ev = process_chunk(p, t, meta, carry, &osc7_of("file:///C:/evil"));
    assert!(ev.cwd.is_none());
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

    let mut spoof = b"\x1b]133;D;0\x07".to_vec();
    spoof.extend(osc7_of("file:///C:/spoof"));
    let ev = process_chunk(p, t, meta, carry, &spoof);
    assert!(ev.cwd.is_none());
    assert!(
        meta.cmd_pending,
        "a spoofed D must not clear the pending command"
    );
    assert_eq!(meta.cwd.as_deref(), Some(r"C:\work"));

    let mut prompt = b"\x1b]133;D;0;n0nce\x07\x1b]133;A;n0nce\x07".to_vec();
    prompt.extend(osc7_of("file:///C:/from7"));
    let ev = process_chunk(p, t, meta, carry, &prompt);
    assert_eq!(ev.cwd.as_deref(), Some(r"C:\from7"));
    assert!(!meta.cmd_pending);
    assert!(meta.running_cmd.is_empty());
}

/// Paste and Enter arrive together. The shell has not echoed the paste,
/// so the cursor is still on the prompt column and `running_cmd` stays
/// empty.
#[test]
fn paste_and_enter_in_one_chunk_still_requires_the_osc7_nonce() {
    let (mut t, mut p, mut meta, mut carry) = prompt_ready();
    assert_eq!(t.grid().cursor.point.column.0, meta.prompt_col.unwrap());
    capture_command_core(&t, &mut meta);
    assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, "");
}

/// Home, then Enter. The cursor is at column 0, which is not past the
/// prompt, so the typed line is not read.
#[test]
fn home_then_enter_still_requires_the_osc7_nonce() {
    let (mut t, mut p, mut meta, mut carry) = prompt_ready();
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[H");
    assert_eq!(t.grid().cursor.point.column.0, 0);
    capture_command_core(&t, &mut meta);
    assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, "");
}

/// The command wrapped onto the next line. The cursor column is back
/// near 0, so it is not past the prompt column on the row above.
#[test]
fn wrapped_command_still_requires_the_osc7_nonce() {
    let (mut t, mut p, mut meta, mut carry) = prompt_ready();
    let pcol = meta.prompt_col.unwrap();
    let n = t.grid().columns() - pcol + 1;
    let line = "x".repeat(n);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, line.as_bytes());
    assert!(
        t.grid().cursor.point.line.0 > 0,
        "the command should occupy the next row, cursor {:?}",
        t.grid().cursor.point
    );
    assert!(
        t.grid().cursor.point.column.0 <= pcol,
        "cursor {:?} should sit at or before the prompt column",
        t.grid().cursor.point
    );
    capture_command_core(&t, &mut meta);
    assert_pending_blocks_osc7(&mut t, &mut p, &mut meta, &mut carry, &line);
}

#[test]
fn kitty_stack_cap_survives_five_thousand_pushes() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    let mut burst = Vec::with_capacity(5000 * 6);
    for _ in 0..5000 {
        burst.extend_from_slice(b"\x1b[>1u");
    }
    // Past the cap, a different flag must not land — those pushes are
    // dropped, not applied, and must not panic the parser.
    burst.extend_from_slice(b"\x1b[>31u");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, &burst);
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert!(!t.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC));
    assert_eq!(meta.kitty_depth, 16);

    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?uHi");
    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
    {
        let row = &t.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(0)].c, 'H');
        assert_eq!(row[Column(1)].c, 'i');
    }
    // still a terminal: a pop under the cap answers, and more text lands
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<16u\x1b[?u!");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    assert_eq!(row[Column(2)].c, '!');
}

#[test]
fn kitty_set_survives_alt_screen_without_a_query() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[=4;2u");
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
    // No query in between. Leaving the alt screen reloads the stack;
    // the set must already be on that stack or the flags revert to 1.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049h");
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049l\x1b[?u");
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert!(t.mode().contains(TermMode::REPORT_ALTERNATE_KEYS));
    assert_eq!(take_writes(&log), vec!["\x1b[?5u".to_string()]);
}

#[test]
fn osc133_prompt_resets_keyboard_mode() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>31uHi");
    assert!(t.mode().contains(TermMode::REPORT_ASSOCIATED_TEXT));
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07\x1b[?u",
    );
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    assert_eq!(meta.kitty_depth, 0);
    let row = &t.grid()[alacritty_terminal::index::Line(0)];
    assert_eq!(row[Column(0)].c, 'H', "reset must not wipe the prompt line");
    assert_eq!(row[Column(1)].c, 'i');
    assert!(!meta.marks.is_empty(), "the prompt mark is still recorded");
}

fn cell(t: &Term<PtyLog>, col: usize) -> char {
    t.grid()[alacritty_terminal::index::Line(0)][Column(col)].c
}

fn repeat(seq: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(seq.len() * n);
    for _ in 0..n {
        out.extend_from_slice(seq);
    }
    out
}

/// Forms vte still accepts as `CSI > u` that `kitty_seq_at` does not:
/// a C0 inside the parameter, a C0 before the intermediate, a `:`.
#[test]
fn kitty_bypass_pushes_do_not_panic_on_or_off() {
    let variants: &[&[u8]] = &[b"\x1b[>1\x00u", b"\x1b[\x0b>1u", b"\x1b[>1:1u"];
    for protocol in [false, true] {
        for seq in variants {
            let KittyFixture {
                term: mut t,
                parser: mut p,
                mut meta,
                mut carry,
                log,
            } = kitty_term(protocol);
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, &repeat(seq, 5000));
            // VT inside `ESC [ VT > 1 u` is a real linefeed, so the proof
            // that the terminal is still usable is the cursor cell, not row 0.
            let at = t.grid().cursor.point;
            process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Z");
            assert_eq!(
                t.grid()[at.line][at.column].c,
                'Z',
                "protocol={protocol} seq={seq:?}"
            );
            let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
            if protocol {
                assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
                assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
                assert!(ev.pty_replies.is_empty());
            } else {
                assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
                assert!(take_writes(&log).is_empty(), "parser must stay silent");
                assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
                assert_eq!(meta.kitty_depth, 0);
            }
        }
    }
}

#[test]
fn ris_zeroes_keyboard_depth_on_both_screens() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &repeat(b"\x1b[>1u", 16),
    );
    assert_eq!(meta.kitty_depth, 16);
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[?1049h\x1b[>4u",
    );
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    assert_eq!(meta.kitty_depth, 1);
    assert_eq!(meta.kitty_alt_depth, 16);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1bc");
    assert!(meta.saw_ris, "the focus-tracking flag is the RIS signal");
    assert_eq!(
        meta.kitty_depth, 0,
        "RIS clears the counter, not only the parser"
    );
    assert_eq!(meta.kitty_alt_depth, 0);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    // the cap is not stuck at 16: a push after RIS is accepted
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[?uZ");
    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
    assert_eq!(meta.kitty_depth, 1);
    assert_eq!(cell(&t, 0), 'Z');
}

#[test]
fn prompt_keeps_the_selection_and_only_resets_the_current_stack() {
    use alacritty_terminal::index::{Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log: _,
    } = kitty_term(true);
    let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
    // Empty stack: a prompt must not feed anything, so DECSC survives.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Hi\x1b7\x1b[2;4H");
    let saved = t.grid().saved_cursor.point;
    t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07",
    );
    assert!(t.selection.is_some(), "empty stack is a no-op");
    assert_eq!(t.grid().saved_cursor.point, saved);
    assert_eq!(cell(&t, 0), 'H');

    // A real level still must not visit the other screen.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
    assert_eq!(meta.kitty_depth, 1);
    t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07\x1b[?u",
    );
    assert!(
        t.selection.is_some(),
        "prompt reset must not clear the selection"
    );
    assert_eq!(
        t.grid().saved_cursor.point,
        saved,
        "DECSC must survive the prompt"
    );
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    assert_eq!(meta.kitty_depth, 0);
    assert_eq!(cell(&t, 0), 'H');
    assert_eq!(cell(&t, 1), 'i');
}

#[test]
fn alt_screen_reset_keeps_the_tui_and_the_other_stack() {
    use alacritty_terminal::index::{Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    // Primary keeps disambiguate. Alt has report-all and the word TUI.
    // Ctrl+Shift+K (and shell exit) call the same helper.
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b[>1u\x1b[?1049hTUI\x1b[>8u",
    );
    assert!(t.mode().contains(TermMode::ALT_SCREEN));
    assert!(t.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC));
    assert_eq!(meta.kitty_alt_depth, 1, "primary level is parked");
    let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
    t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    reset_keyboard_modes(&mut p, &mut t, &mut meta);
    assert!(
        t.mode().contains(TermMode::ALT_SCREEN),
        "reset must not leave the alt screen"
    );
    assert_eq!(cell(&t, 0), 'T');
    assert_eq!(cell(&t, 1), 'U');
    assert_eq!(cell(&t, 2), 'I');
    assert!(t.selection.is_some());
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    assert_eq!(meta.kitty_depth, 0);
    assert_eq!(meta.kitty_alt_depth, 1, "only the current screen's stack");
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?1049l\x1b[?u");
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
}

#[test]
fn reset_is_a_noop_when_the_protocol_is_off() {
    use alacritty_terminal::index::{Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(false);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"Hi\x1b7\x1b[2;4H");
    let saved = t.grid().saved_cursor.point;
    let cursor = t.grid().cursor.point;
    let point = Point::new(alacritty_terminal::index::Line(0), Column(0));
    t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &repeat(b"\x1b[>1\x00u", 5000),
    );
    reset_keyboard_modes(&mut p, &mut t, &mut meta);
    let ev = process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07\x1b[?u",
    );
    assert!(t.selection.is_some());
    assert_eq!(t.grid().saved_cursor.point, saved);
    assert_eq!(
        t.grid().cursor.point,
        cursor,
        "the prompt must not move the cursor"
    );
    assert_eq!(cell(&t, 0), 'H');
    assert!(!t.mode().contains(TermMode::ALT_SCREEN));
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    assert!(take_writes(&log).is_empty());
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
}

#[test]
fn reset_pops_zero_value_layers_by_depth() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    // Two counted levels. The top mode is 0, so no kitty bits are set.
    // A flags check would skip the reset and a later pop would reveal 1.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u\x1b[>0u");
    assert_eq!(meta.kitty_depth, 2);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    reset_keyboard_modes(&mut p, &mut t, &mut meta);
    assert_eq!(meta.kitty_depth, 0);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    // The extra pop must not uncover the buried 1.
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[<u\x1b[?u");
    assert_eq!(take_writes(&log), vec!["\x1b[?0u".to_string()]);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
}

#[test]
fn reset_ignores_flag_bits_when_the_counted_depth_is_zero() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(true);
    // A `:` sub-parameter is not counted, so kitty_depth stays 0 while
    // the real stack is 20 deep and disambiguate is on. Popping from
    // the flag bits would drain it. The depth is what we pop.
    process_chunk(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        &repeat(b"\x1b[>1:1u", 20),
    );
    assert_eq!(meta.kitty_depth, 0);
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    reset_keyboard_modes(&mut p, &mut t, &mut meta);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?u!");
    assert_eq!(take_writes(&log), vec!["\x1b[?1u".to_string()]);
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    assert_eq!(cell(&t, 0), '!');
}

#[test]
fn protocol_off_answers_a_query_with_a_c0_inside_the_csi() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log,
    } = kitty_term(false);
    // NUL does not end the CSI. vte would still execute the query.
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[?\x00u");
    assert!(take_writes(&log).is_empty(), "parser must stay silent");
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
    // C0 before the intermediate is the same sequence.
    let ev = process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[\x00?u");
    assert!(take_writes(&log).is_empty());
    assert_eq!(ev.pty_replies, vec!["\x1b[?0u".to_string()]);
}

#[test]
fn exit_reset_returns_the_live_parser_to_ground() {
    let KittyFixture {
        term: mut t,
        parser: mut p,
        mut meta,
        mut carry,
        log: _,
    } = kitty_term(true);
    process_chunk(&mut p, &mut t, &mut meta, &mut carry, b"\x1b[>1u");
    assert!(t.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    // A read that ended on ESC [ leaves the session parser in CSI.
    // Shell exit feeds the pop through that parser. A fresh one would
    // leave this machine inside the CSI, and 'Z' would not be text.
    p.advance(&mut t, b"\x1b[");
    reset_keyboard_modes(&mut p, &mut t, &mut meta);
    assert!(!t.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    p.advance(&mut t, b"Z");
    assert_eq!(cell(&t, 0), 'Z');
}

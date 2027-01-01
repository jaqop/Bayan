use super::*;

#[test]
fn tab_names_are_trimmed_capped_and_stripped_of_bidi_controls() {
    assert_eq!(clean_tab_name("  خادم الويب  "), Some("خادم الويب".into()));
    assert_eq!(clean_tab_name(""), None);
    assert_eq!(clean_tab_name("   "), None);
    // an override must not be able to reorder the tab bar around it
    assert_eq!(clean_tab_name("abc\u{202E}fed"), Some("abcfed".into()));
    assert_eq!(clean_tab_name("\u{2067}x\u{2069}"), Some("x".into()));
    assert_eq!(clean_tab_name("a\x1b[31mb\n"), Some("a[31mb".into()));
    let long = "ب".repeat(100);
    assert_eq!(clean_tab_name(&long).unwrap().chars().count(), TAB_NAME_MAX);
    // the digits stay digits: ١٧٥ is a name like any other
    assert_eq!(clean_tab_name("لوحة ١٧٥"), Some("لوحة ١٧٥".into()));
}

#[test]
fn the_label_marks_broadcast_and_zoom() {
    assert_eq!(tab_label("Bayan", false, false, 0), "Bayan");
    assert_eq!(tab_label("Bayan", true, false, 0), "» Bayan");
    assert_eq!(tab_label("Bayan", false, false, 2), "Bayan +2");
    assert_eq!(tab_label("Bayan", true, false, 1), "» Bayan +1");
    // the password lock leads: it changes where a secret may go
    assert_eq!(tab_label("Bayan", false, true, 0), "🔒 Bayan");
    assert_eq!(tab_label("Bayan", true, true, 0), "🔒 » Bayan");
    assert_eq!(tab_log_label("Bayan".into(), false), "Bayan");
    assert_eq!(tab_log_label("Bayan".into(), true), "● Bayan");
    assert_eq!(tab_awake_label("Bayan".into(), false), "Bayan");
    assert_eq!(tab_awake_label("Bayan".into(), true), "☕ Bayan");
    assert_eq!(tab_pause_label("Bayan".into(), false), "Bayan");
    assert_eq!(tab_pause_label("Bayan".into(), true), "⏸ Bayan");
}

#[test]
fn rename_rows_put_the_typed_name_first_and_always_offer_the_reset() {
    let rows = rename_rows(RenameTarget::Tab, " api ");
    assert_eq!(rows.len(), 2);
    assert!(rows[0].0 == PaletteRow::RenameTab(Some("api".into())));
    assert!(rows[1].0 == PaletteRow::RenameTab(None));
    // nothing typed: Enter restores the folder name
    let rows = rename_rows(RenameTarget::Tab, "");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0 == PaletteRow::RenameTab(None));
    // the same shape for a group, through the same sanitizer
    let rows = rename_rows(RenameTarget::Group, " back\u{202E}end ");
    assert!(rows[0].0 == PaletteRow::RenameGroup(Some("backend".into())));
    assert!(rows[1].0 == PaletteRow::RenameGroup(None));
}

#[test]
fn group_rows_offer_only_moves_that_change_something() {
    // one group: nothing to show or move into, only a new group
    let one = group_rows(&[(0, "مجموعة 1".into())], 0);
    assert_eq!(one.len(), 1);
    assert!(one[0].0 == PaletteRow::MoveToGroup(None));
    // three groups, the second on screen
    let g = [
        (0, "a".to_string()),
        (1, "b".to_string()),
        (2, "c".to_string()),
    ];
    let rows: Vec<PaletteRow> = group_rows(&g, 1).into_iter().map(|r| r.0).collect();
    assert!(
        rows == vec![
            PaletteRow::ShowGroup(0),
            PaletteRow::ShowGroup(2),
            PaletteRow::MoveToGroup(Some(0)),
            PaletteRow::MoveToGroup(Some(2)),
            PaletteRow::MoveToGroup(None),
            PaletteRow::OpenRenameGroup,
        ]
    );
}

#[test]
fn each_panes_shell_round_trips_and_only_detectable_ones_come_back() {
    let installed = vec![shells::Shell {
        name: "PowerShell 7".into(),
        command: "pwsh.exe -NoLogo".into(),
        ..shells::Shell::default()
    }];
    let def = "C:\\PROGRA~1\\Git\\bin\\bash.exe --login -i";
    // all default: the field stays out of the file
    assert!(saved_shells([def, def].into_iter(), def).is_empty());
    let shells = saved_shells(["cmd.exe", def, "pwsh.exe -NoLogo"].into_iter(), def);
    assert_eq!(
        shells,
        vec![
            Some("cmd.exe".into()),
            None,
            Some("pwsh.exe -NoLogo".into())
        ]
    );
    let st = SavedState {
        tabs: vec![SavedTab {
            color: None,
            cwds: vec![None, None, None],
            weights: Vec::new(),
            orientation: 0,
            focused: 0,
            layout: None,
            name: None,
            group: 0,
            shells,
        }],
        active: 0,
        groups: Vec::new(),
        window: None,
        window_id: None,
        others: Vec::new(),
    };
    let back = parse_state(&serde_json::to_string(&st).unwrap()).unwrap();
    let got: Vec<String> = back.tabs[0]
        .shells
        .iter()
        .cloned()
        .map(|s| restored_shell(s, def, &installed))
        .collect();
    assert_eq!(got, vec!["cmd.exe", def, "pwsh.exe -NoLogo"]);
    // a file from before the field restores every pane on the default
    let old = parse_state(r#"{"tabs":[{"cwds":[null]}],"active":0}"#).unwrap();
    assert!(old.tabs[0].shells.is_empty());
    // a planted or hand-edited command is not run: the default is
    assert_eq!(
        restored_shell(Some("calc.exe".into()), def, &installed),
        def
    );
    assert_eq!(
        restored_shell(Some("cmd.exe /c del x".into()), def, &installed),
        def
    );
    assert_eq!(restored_shell(None, def, &installed), def);
}

#[test]
fn removed_wsl_distribution_restores_the_default_shell() {
    assert_eq!(
        restored_shell(
            Some("wsl.exe -d Bayan-Removed-Distro".into()),
            "cmd.exe",
            &[]
        ),
        "cmd.exe"
    );
}

#[test]
fn groups_round_trip_and_files_without_them_are_one_group() {
    let tab = |group| SavedTab {
        color: None,
        cwds: vec![None],
        weights: Vec::new(),
        orientation: 0,
        focused: 0,
        layout: None,
        name: None,
        group,
        shells: Vec::new(),
    };
    let s = SavedState {
        tabs: vec![tab(0), tab(1), tab(0)],
        active: 1,
        groups: vec![None, Some("docs".into())],
        window: None,
        window_id: None,
        others: Vec::new(),
    };
    let json = serde_json::to_string(&s).unwrap();
    let back = parse_state(&json).unwrap();
    let saved: Vec<usize> = back.tabs.iter().map(|t| t.group).collect();
    assert_eq!(saved, vec![0, 1, 0]);
    assert_eq!(back.groups, vec![None, Some("docs".to_string())]);
    // the first group's tabs write no `group` key at all
    assert_eq!(json.matches("\"group\"").count(), 1);
    // a file from before groups: every tab in the one group
    let old = parse_state(r#"{"tabs":[{"cwds":[null]},{"cwds":[null]}],"active":0}"#).unwrap();
    assert!(old.groups.is_empty());
    assert!(old.tabs.iter().all(|t| t.group == 0));
}

#[test]
fn zoom_gives_the_focused_pane_everything_and_hides_the_rest() {
    let content = (10, 40, 1000, 600);
    let rects = zoom_rects(content, 3, 1);
    assert_eq!(
        rects.len(),
        3,
        "one rect per pane, so indices still line up"
    );
    assert_eq!(rects[1], content);
    assert!(!rect_visible(&rects[0]) && !rect_visible(&rects[2]));
    // a hidden rect is not a cell either
    assert_eq!(mouse::cell_at(15.0, 45.0, &[rects[0]], 8.0, 16.0), None);
    assert!(rect_visible(&content));
}

#[test]
fn broadcast_reaches_every_other_pane_only_when_on() {
    assert!(broadcast_targets(false, false, 3, 0).is_empty());
    assert_eq!(broadcast_targets(true, false, 3, 1), vec![0, 2]);
    assert!(broadcast_targets(true, false, 1, 0).is_empty());
    // a password lock on the focused pane suspends broadcast entirely
    assert!(broadcast_targets(true, true, 3, 1).is_empty());
}

#[test]
fn output_rows_map_to_grid_lines_and_drop_what_scrolled_away() {
    // 100 rows of history, nothing evicted: global row 100 is line 0
    assert_eq!(output_lines(100, 105, 0, 100, 30), Some((0, 4)));
    assert_eq!(output_lines(90, 95, 0, 100, 30), Some((-10, -6)));
    // 50 rows evicted past the cap: the same content moved up by 50
    assert_eq!(output_lines(150, 155, 50, 100, 30), Some((0, 4)));
    // still inside the scrollback: global row 10 is history line -30
    assert_eq!(output_lines(10, 60, 0, 40, 30), Some((-30, 19)));
    // 20 rows evicted: rows 0..20 are gone, so the block starts at the
    // top of what is left (line -40) instead of at line -50
    assert_eq!(output_lines(10, 80, 20, 40, 30), Some((-40, 19)));
    // wholly evicted, or empty
    assert_eq!(output_lines(0, 5, 20, 40, 30), None);
    assert_eq!(output_lines(7, 7, 0, 40, 30), None);
}

#[test]
fn last_output_is_between_the_enter_and_the_next_prompt() {
    use term::CmdMark;
    let m = |abs, out| CmdMark {
        abs,
        exit: Some(0),
        out,
        cmd: "x".into(),
    };
    // prompt at 10, Enter on 10 -> output 11..20, prompt at 20 (idle)
    assert_eq!(
        term::last_output_range(&[m(10, Some(11)), m(20, None)], None),
        Some((11, 20))
    );
    // an empty Enter at 20 printed nothing: the block before still counts
    let marks = [m(10, Some(11)), m(20, Some(21)), m(21, None)];
    assert_eq!(term::last_output_range(&marks, None), Some((11, 20)));
    // a wrapped command: Enter on the prompt's third row
    assert_eq!(
        term::last_output_range(&[m(5, Some(8)), m(12, None)], None),
        Some((8, 12))
    );
    // no submitted command, or only the current prompt
    assert_eq!(
        term::last_output_range(&[m(3, None), m(9, None)], None),
        None
    );
    assert_eq!(term::last_output_range(&[m(3, Some(4))], None), None);
    assert_eq!(term::last_output_range(&[], None), None);
    // cmd's open prompt has no mark: its row ends the last output
    assert_eq!(
        term::last_output_range(&[m(3, Some(4))], Some(9)),
        Some((4, 9))
    );
}

#[test]
fn the_arabic_font_cycler_rings_through_auto() {
    let c = vec!["Amiri".to_string(), "Cairo".to_string()];
    assert_eq!(step_arabic_font(&c, None, 1).as_deref(), Some("Amiri"));
    assert_eq!(
        step_arabic_font(&c, Some("Amiri"), 1).as_deref(),
        Some("Cairo")
    );
    assert_eq!(
        step_arabic_font(&c, Some("Cairo"), 1),
        None,
        "wraps to Auto"
    );
    assert_eq!(step_arabic_font(&c, None, -1).as_deref(), Some("Cairo"));
    assert_eq!(
        step_arabic_font(&c, Some("Gone"), 1).as_deref(),
        Some("Amiri")
    );
    assert_eq!(step_arabic_font(&[], None, 1), None, "nothing but Auto");
}

#[test]
fn english_menus_and_cards_read_in_english() {
    lang::set(lang::Lang::En);
    let labels: Vec<String> = context_menu_rows(true, 2, false, false, true)
        .into_iter()
        .map(|(_, l)| l)
        .collect();
    assert_eq!(&labels[..4], ["Copy", "Paste", "Search", "Select All"]);
    assert!(labels.iter().any(|l| l == "New tab with shell"));
    let rows = shell_menu_rows(&[], "cmd.exe");
    assert_eq!(rows[1].1, "Command Prompt · default");
    assert_eq!(broadcast_note(2).as_deref(), Some(" — goes to 3 panes"));
    assert_eq!(keybinds::Action::NextGroup.label(), "Next group");
    // nothing in the shortcuts registry is left in Arabic
    for a in keybinds::Action::ALL {
        assert!(
            !a.label()
                .chars()
                .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
            "{} has no English label",
            a.id()
        );
    }
    lang::set(lang::Lang::Ar);
    assert_eq!(keybinds::Action::NextGroup.label(), "المجموعة التالية");
}

#[test]
fn the_menu_opens_left_of_the_pointer_and_stays_inside_the_window() {
    let frame = (1000, 800);
    // room on the left and below: left of the pointer, top at the pointer
    assert_eq!(
        render::menu_origin((600.0, 300.0), (250, 400), frame),
        (350, 300)
    );
    // too close to the left edge: it opens to the right instead
    assert_eq!(
        render::menu_origin((100.0, 300.0), (250, 400), frame),
        (100, 300)
    );
    // too close to the bottom: it opens upward
    assert_eq!(
        render::menu_origin((600.0, 700.0), (250, 400), frame),
        (350, 300)
    );
    // bigger than the window: pinned to the top-left corner
    assert_eq!(
        render::menu_origin((10.0, 10.0), (1200, 900), frame),
        (0, 0)
    );
}

#[test]
fn menu_rows_follow_the_tab() {
    let labels = |rows: Vec<(PaletteRow, String)>| -> Vec<String> {
        rows.into_iter().map(|(_, l)| l).collect()
    };
    let one = labels(context_menu_rows(false, 1, false, false, true));
    assert_eq!(one[0], "لصق", "paste first when nothing is selected");
    assert_eq!(one[2], keybinds::Action::SelectAll.label());
    assert!(
        !one.iter().any(|l| l == "نسخ"),
        "copy stays off the menu until something is selected"
    );
    assert!(
        !one.iter().any(|l| l == keybinds::Action::CopyClean.label()),
        "clean copy stays off the menu until something is selected"
    );
    assert!(
        !one.iter().any(|l| l.contains("تكبير")),
        "no zoom with one pane"
    );
    assert!(one.iter().any(|l| l == "الإعدادات"));
    let sel = labels(context_menu_rows(true, 1, false, false, true));
    assert_eq!(
        &sel[..6],
        [
            "نسخ",
            keybinds::Action::Paste.label(),
            keybinds::Action::Search.label(),
            keybinds::Action::SelectAll.label(),
            "",
            keybinds::Action::CopyClean.label(),
        ]
    );
    let split = labels(context_menu_rows(false, 2, true, true, true));
    assert!(split.iter().any(|l| l == "إلغاء تكبير اللوحة"));
    assert!(split.iter().any(|l| l == "إيقاف الكتابة في كل اللوحات"));
    // every row is a keymap action, so the menu cannot drift from the
    // keys — except the rows that open a list: the menus inside this
    // one, and every command
    let rows = context_menu_rows(true, 3, false, false, true);
    assert!(rows.iter().all(|(r, _)| matches!(
        r,
        PaletteRow::Builtin(_)
            | PaletteRow::Sub(_)
            | PaletteRow::MoreCommands
            | PaletteRow::Separator
    )));
    assert_eq!(
        rows.iter()
            .filter(|(r, _)| matches!(r, PaletteRow::Sub(_)))
            .count(),
        3
    );
}

#[test]
fn the_command_list_has_titles_that_are_never_chosen() {
    lang::set(lang::Lang::En);
    let row = |a| (PaletteRow::Builtin(a), String::new());
    let rows = with_sections(vec![
        row(keybinds::Action::Copy),
        row(keybinds::Action::NewTab),
        (PaletteRow::Shell("cmd".into()), "cmd".into()),
        row(keybinds::Action::ClosePane),
    ]);
    let titles: Vec<_> = (rows.iter().enumerate())
        .filter(|(_, (r, _))| *r == PaletteRow::Separator)
        .map(|(i, (_, title))| (i, title.as_str()))
        .collect();
    assert_eq!(titles, [(0, "Tabs"), (3, "Commands"), (5, "Shell")]);
    // the order inside a part is kept
    assert!(rows[1] == row(keybinds::Action::NewTab));
    assert!(rows[2] == row(keybinds::Action::ClosePane));
    assert_eq!(chosen_row(&rows, 0), 1);
    assert_eq!(chosen_row(&rows, 2), 2);
    assert_eq!(chosen_row(&rows, MENU_NO_SEL), MENU_NO_SEL);
    lang::set(lang::Lang::Ar);
}

#[test]
fn the_palette_finds_a_command_by_its_shown_english_or_arabic_name() {
    lang::set(lang::Lang::Ar);
    let settings = PaletteRow::Builtin(keybinds::Action::Settings);
    let shown = keybinds::Action::Settings.label();
    for q in ["settings", "الإعدادات"] {
        assert!(palette_row_matches(&settings, shown, q), "{q}");
    }
    // any other language finds its own names, and English still works
    lang::set(lang::Lang::from_tag("ru").unwrap());
    let russian = keybinds::Action::Settings.label();
    for q in ["settings", "الإعدادات", "настройки"] {
        assert!(palette_row_matches(&settings, russian, q), "{q}");
    }
    lang::set(lang::Lang::Ar);
    assert!(!palette_row_matches(&settings, shown, "telnet"));
    let telnet = list_row_label(&PaletteRow::OpenTelnet, lang::Lang::Ar).unwrap();
    assert!(palette_row_matches(
        &PaletteRow::OpenTelnet,
        telnet,
        "connect"
    ));
    // a user's own text only ever matches as written
    let snippet = PaletteRow::CopyText("x".into());
    assert!(!palette_row_matches(&snippet, "x", "settings"));
    for row in LIST_ROWS {
        for lang in lang::Lang::ALL {
            assert!(list_row_label(&row, lang).is_some_and(|l| !l.is_empty()));
        }
    }
}

#[test]
fn the_language_list_is_found_by_any_of_its_names() {
    lang::set(lang::Lang::Ar);
    let all = language_choices("");
    assert_eq!(all.len(), lang::Lang::ALL.len() + 1);
    assert_eq!(all[0], (None, "النظام (العربية)".to_string()));
    for query in ["日本", "japanese", " JA "] {
        let found = language_choices(query);
        assert!(
            found.iter().any(|(l, n)| l.is_some() && n == "日本語"),
            "{query}"
        );
    }
    // both Chinese scripts, told apart by name
    assert_eq!(language_choices("chinese").len(), 2);
    assert!(language_choices("zzz").is_empty());
}

#[test]
fn the_welcome_line_shows_once_and_only_to_a_person() {
    assert!(shows_welcome(false, false, false, false));
    assert!(!shows_welcome(true, false, false, false), "used before");
    assert!(!shows_welcome(false, true, false, false), "elevated");
    assert!(
        !shows_welcome(false, false, true, false),
        "a command was asked for"
    );
    assert!(!shows_welcome(false, false, false, true), "a measured run");
}

#[test]
fn the_shell_menu_lists_every_detected_shell_and_marks_the_default() {
    let detected = vec![
        shells::Shell {
            name: "PowerShell".into(),
            command: "powershell.exe".into(),
            ..shells::Shell::default()
        },
        shells::Shell {
            name: "Command Prompt".into(),
            command: "cmd.exe".into(),
            ..shells::Shell::default()
        },
        shells::Shell {
            name: "Git Bash".into(),
            command: r"C:\PROGRA~1\Git\bin\bash.exe --login -i".into(),
            ..shells::Shell::default()
        },
        shells::Shell {
            name: "WSL · Ubuntu".into(),
            command: "wsl.exe -d Ubuntu".into(),
            ..shells::Shell::default()
        },
    ];
    let rows = shell_menu_rows(&detected, "cmd.exe");
    assert_eq!(rows.len(), 6);
    assert!(rows[2].0 == PaletteRow::Shell(detected[2].command.clone()));
    assert_eq!(rows[1].1, "Command Prompt · الافتراضية");
    assert_eq!(rows[3].1, "WSL · Ubuntu");
    // detection has not reported yet: PowerShell and cmd stand in
    let early = shell_menu_rows(&[], "powershell.exe");
    assert_eq!(early.len(), 4);
    assert!(early[2].0 == PaletteRow::OpenSsh);
    assert!(early[3].0 == PaletteRow::OpenNewTerminal);
    assert!(early[1].0 == PaletteRow::Shell("cmd.exe".into()));
    assert_eq!(early[0].1, "PowerShell · الافتراضية");
}

#[test]
fn the_snippet_menu_lists_saved_snippets_and_filters() {
    let cfg = config::UserConfig {
        snippets: vec![
            config::SnippetConfig {
                name: "grep errors".into(),
                text: "grep -i error log.txt".into(),
            },
            config::SnippetConfig {
                name: String::new(),
                text: "ls -la".into(),
            },
        ],
        ..Default::default()
    };
    let mut app = App::new(test_proxy(), cfg, None, None);
    app.open_snippets_menu();
    let p = app.palette.as_ref().expect("the snippet menu opens");
    assert_eq!(p.mode, PaletteMode::Snippets);
    assert_eq!(p.extras.len(), 2);
    assert!(p.extras[0].0 == PaletteRow::Snippet("grep -i error log.txt".into()));
    assert_eq!(p.extras[0].1, "grep errors");
    // an empty name falls back to the text itself
    assert_eq!(p.extras[1].1, "ls -la");
    // the rows surface through the palette filter
    let rows = app.palette_rows("");
    assert_eq!(rows.len(), 2);
    let hit = app.palette_rows("grep");
    assert_eq!(hit.len(), 1);
    assert!(hit[0].0 == PaletteRow::Snippet("grep -i error log.txt".into()));
}

#[test]
fn the_identity_menu_offers_the_default_then_each_key() {
    let items = vec![
        ssh::IdentityItem {
            path: std::path::PathBuf::from(r"C:\Users\A\.ssh\id_ed25519"),
            name: "id_ed25519".into(),
        },
        ssh::IdentityItem {
            path: std::path::PathBuf::from(r"C:\Users\A\.ssh\id_rsa"),
            name: "id_rsa".into(),
        },
    ];
    let current = ssh::IdentityChoice::File(items[1].path.clone());
    let rows = identity_menu_rows(items.clone(), &current);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::Default));
    assert!(rows[1].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::File(items[0].path.clone())));
    assert!(rows[2].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::File(items[1].path.clone())));
    assert!(rows[1].1.starts_with("id_ed25519"));
    assert!(rows[2].1.starts_with("id_rsa"));
    assert!(rows[2].1.contains(tr("الحالية", "current")));
    assert!(!rows[1].1.contains(tr("الحالية", "current")));
}

#[test]
fn an_empty_identity_menu_still_offers_the_default_and_explains_why() {
    let rows = identity_menu_rows(Vec::new(), &ssh::IdentityChoice::Default);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0 == PaletteRow::SshIdentity(ssh::IdentityChoice::Default));
    assert!(rows[0].1.contains(tr("الحالية", "current")));
    assert!(rows[0]
        .1
        .contains(tr("لا أزواج مفاتيح في ~/.ssh", "no key pairs in ~/.ssh")));
}

#[test]
fn the_identity_label_names_the_chosen_key() {
    assert_eq!(
        ssh_identity_label(&ssh::IdentityChoice::Default),
        tr("هوية SSH…", "SSH identity…")
    );
    let path = std::path::PathBuf::from(r"C:\Users\A\.ssh\id_ed25519");
    assert_eq!(
        ssh_identity_label(&ssh::IdentityChoice::File(path)),
        format!("{} — id_ed25519", tr("هوية SSH", "SSH identity"))
    );
}

#[test]
fn a_missing_identity_opens_a_card_before_launching_ssh() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    let missing = std::env::temp_dir().join(format!("bayan-missing-key-{}", std::process::id()));
    let _ = std::fs::remove_file(&missing);
    app.ssh_identity = ssh::IdentityChoice::File(missing);
    app.open_ssh_host("example.com");
    assert!(app.palette.is_none());
    let card = app.blocked_link.as_ref().expect("the missing-key card");
    assert!(card.shown.contains("bayan-missing-key"));
}

#[test]
fn an_empty_ssh_menu_offers_a_host_and_both_source_files() {
    let rows = ssh_empty_rows();
    assert!(rows[0].0 == PaletteRow::SshNewHost(None));
    assert!(rows[0].1.contains("config.json"));
    assert!(rows
        .iter()
        .any(|(row, _)| *row == PaletteRow::OpenSshConfig));
    assert!(rows
        .iter()
        .any(|(row, _)| *row == PaletteRow::OpenSshHostsConfig));
    let labels: Vec<&str> = rows.iter().map(|(_, label)| label.as_str()).collect();
    assert!(
        labels.iter().any(|label| label.contains("~/.ssh/config")),
        "the SSH config source must be on screen: {labels:?}"
    );
    assert!(
        labels.iter().any(|label| label.contains("ssh_hosts")),
        "the config.json source must be on screen: {labels:?}"
    );
}

#[test]
fn a_saved_host_list_still_offers_adding_another() {
    let hosts = ssh::host_list(&["example.com".into()], "");
    let rows = ssh_host_rows(hosts);
    assert!(rows
        .iter()
        .any(|(row, _)| *row == PaletteRow::SshHost("example.com".into())));
    assert!(
        rows.iter()
            .any(|(row, _)| *row == PaletteRow::SshNewHost(None)),
        "the add-host row must not disappear once a host exists"
    );
}

#[test]
fn the_add_host_palette_only_offers_a_safe_destination() {
    let empty = add_ssh_host_rows("");
    assert!(empty
        .iter()
        .all(|(row, _)| !matches!(row, PaletteRow::SshNewHost(Some(_)))));
    let bad = add_ssh_host_rows("-oProxyCommand=calc");
    assert!(bad
        .iter()
        .all(|(row, _)| !matches!(row, PaletteRow::SshNewHost(Some(_)))));
    let typed = add_ssh_host_rows("  me@example.com ");
    assert!(
        typed[0].0 == PaletteRow::SshNewHost(Some("me@example.com".into())),
        "the typed row must carry the canonical token"
    );
    assert!(typed[0].1.contains("me@example.com"));
    assert_eq!(
        typed_ssh_host("example.com").as_deref(),
        Some("example.com")
    );
    assert_eq!(typed_ssh_host("Host *"), None);
}

#[test]
fn no_snippets_opens_a_card_not_an_empty_menu() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.open_snippets_menu();
    assert!(app.palette.is_none());
    assert!(app.blocked_link.is_some());
}

#[test]
fn a_saved_name_survives_and_old_files_still_parse() {
    let s = SavedState {
        tabs: vec![SavedTab {
            color: None,
            cwds: vec![None],
            weights: vec![1.0],
            orientation: 0,
            focused: 0,
            layout: None,
            name: Some("سجلات".into()),
            group: 0,
            shells: Vec::new(),
        }],
        active: 0,
        groups: Vec::new(),
        window: None,
        window_id: None,
        others: Vec::new(),
    };
    let json = serde_json::to_string(&s).unwrap();
    assert_eq!(
        parse_state(&json).unwrap().tabs[0].name.as_deref(),
        Some("سجلات")
    );
    let old = r#"{"tabs":[{"cwds":[null]}],"active":0}"#;
    assert_eq!(parse_state(old).unwrap().tabs[0].name, None);
}

#[test]
fn an_elevated_rename_or_group_change_does_not_write_session_json() {
    let dir = std::env::temp_dir().join(format!("bayan-session-elev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.json");
    std::fs::write(&path, b"ORIGINAL").unwrap();
    super::SESSION_FILE.with(|slot| *slot.borrow_mut() = Some(path.clone()));
    let mut app = super::session_app(super::test_proxy(), true);
    app.rename_tab(Some("مسؤول".into()));
    app.rename_group(Some("مجموعة".into()));
    app.move_tab_to_group(None);
    app.blocked_link = Some(BlockedLink::error("load", "config.json is unreadable"));
    app.apply_admin_notice();
    let both = app
        .blocked_link
        .as_ref()
        .expect("config error and admin notice");
    assert!(both.shown.contains("config.json"));
    assert!(both.shown.contains("الإضافات"));
    app.open_posh();
    SESSION_FILE.with(|slot| *slot.borrow_mut() = None);
    assert_eq!(std::fs::read(&path).unwrap(), b"ORIGINAL");
    assert!(app.posh.is_none());
    let card = app.blocked_link.as_ref().expect("the picker refusal");
    assert!(card.shown.contains("منتقي"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_programs_title_drops_the_path_windows_puts_first() {
    let cmd = "C:\\WINDOWS\\system32\\cmd.exe";
    assert_eq!(program_title(cmd), None);
    assert_eq!(
        program_title(&format!("{cmd} - ping  localhost")),
        Some("ping  localhost".into())
    );
    assert_eq!(
        program_title("bayan - Lazygit"),
        Some("bayan - Lazygit".into())
    );
    assert_eq!(program_title(""), None);
    assert_eq!(program_title("a\u{202E}b"), Some("ab".into()));
}

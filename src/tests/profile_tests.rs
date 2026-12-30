use super::*;

fn dev_profile() -> config::ProfileConfig {
    config::ProfileConfig {
        name: "Dev".into(),
        command: Some("pwsh.exe".into()),
        cwd: Some(r"C:\src".into()),
        env: [("RUST_LOG".to_string(), "debug".to_string())]
            .into_iter()
            .collect(),
        color: Some("#2e7d32".into()),
        badge: Some("DEV".into()),
        ..config::ProfileConfig::default()
    }
}

fn detected(name: &str, command: &str) -> shells::Shell {
    shells::Shell {
        name: name.into(),
        command: command.into(),
        ..shells::Shell::default()
    }
}

#[test]
fn custom_profile_rows_use_the_name_and_carry_the_badge() {
    let merged = profiles::merge(
        &[detected("PowerShell", "powershell.exe")],
        &[dev_profile()],
    );
    let rows = shell_menu_rows(&merged, "powershell.exe");
    // Detected rows keep their command token and their default marker.
    assert!(rows[0].0 == PaletteRow::Shell("powershell.exe".into()));
    // The custom row is selected by name, so its cwd/env can be found
    // again when Enter is pressed, even beside a profile with the same
    // command.
    assert!(rows[1].0 == PaletteRow::Shell("Dev".into()));
    assert!(rows[1].1.contains("Dev"));
    assert!(rows[1].1.contains("DEV"));
    let profile = shells::find_profile(&merged, "Dev").unwrap();
    assert_eq!(profile.cwd.as_deref(), Some(r"C:\src"));
    assert_eq!(profile.color, Some((0x2e, 0x7d, 0x32)));
    assert_eq!(profile.env.len(), 1);

    let palette = palette_extras(&merged, &[], &[]);
    assert!(palette
        .iter()
        .any(|(row, label)| { *row == PaletteRow::Shell("Dev".into()) && label.contains("Dev") }));
}

#[test]
fn config_profiles_merge_into_the_picker_and_reload_replaces_them() {
    let cfg = config::UserConfig {
        profiles: vec![dev_profile()],
        ..config::UserConfig::default()
    };
    let mut app = App::new(test_proxy(), cfg, None, None);
    app.detected_shells = vec![detected("PowerShell", "powershell.exe")];
    app.refresh_shell_profiles();
    assert_eq!(app.shell_profiles.len(), 2);
    assert!(app
        .shell_profiles
        .iter()
        .any(|s| s.custom && s.name == "Dev"));

    // A config reload that drops the profile drops the row too; the
    // detected inventory is not re-probed to do it.
    app.config.profiles.clear();
    app.refresh_shell_profiles();
    assert_eq!(app.shell_profiles.len(), 1);
    assert!(!app.shell_profiles.iter().any(|s| s.custom));

    // An elevated window never merges config-defined commands.
    app.config.profiles.push(dev_profile());
    app.elevated = true;
    app.refresh_shell_profiles();
    assert_eq!(app.shell_profiles.len(), 1);
    assert!(app.shell_profiles.iter().all(|s| !s.custom));
}

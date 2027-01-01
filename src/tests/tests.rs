#[test]
fn identical_vertices_still_redraw_after_an_atlas_upload() {
    assert!(super::frame_unchanged(true, b"quads", b"quads", false));
    assert!(!super::frame_unchanged(true, b"quads", b"quads", true));
    assert!(!super::frame_unchanged(false, b"quads", b"quads", false));
    assert!(!super::frame_unchanged(true, b"old", b"new", false));
}

#[test]
fn only_a_new_state_that_concerns_the_user_is_news() {
    use super::{status_news, StatusNews};
    use crate::status::State::*;
    for (before, after, news) in [
        (None, Some(Blocked), StatusNews::Waiting),
        (Some(Working), Some(Blocked), StatusNews::Waiting),
        (Some(Blocked), Some(Blocked), StatusNews::Nothing),
        (Some(Working), Some(Done), StatusNews::Result),
        (Some(Working), Some(Error), StatusNews::Result),
        (Some(Blocked), Some(Working), StatusNews::Nothing),
        (Some(Done), None, StatusNews::Nothing),
        (Some(Done), Some(Idle), StatusNews::Nothing),
    ] {
        assert_eq!(status_news(before, after), news, "{before:?} -> {after:?}");
    }
}

#[test]
fn shell_program_name_takes_the_first_token_basename_stem() {
    assert_eq!(
        super::shell_program_name("powershell.exe -NoLogo"),
        "powershell"
    );
    assert_eq!(
        super::shell_program_name("C:\\Windows\\System32\\cmd.exe"),
        "cmd"
    );
    assert_eq!(super::shell_program_name("/bin/bash"), "bash");
    assert_eq!(super::shell_program_name("pwsh"), "pwsh");
    assert_eq!(super::shell_program_name("POWERSHELL.EXE"), "POWERSHELL");
    // four bytes from the end is inside a letter here
    assert_eq!(
        super::shell_program_name(r"C:\Users\田中 太郎\x.exe"),
        "田中"
    );
    assert_eq!(super::shell_program_name("بيان"), "بيان");
    assert_eq!(super::shell_program_name(""), "");
}

#[test]
fn occluded_minimized_or_hidden_is_not_paintable() {
    assert!(super::window_paints(false, false, false));
    assert!(!super::window_paints(true, false, false), "occluded");
    assert!(!super::window_paints(false, true, false), "minimized");
    assert!(!super::window_paints(false, false, true), "hidden");
    assert!(!super::window_paints(true, true, true));
}

#[test]
fn minimized_is_a_zero_size_or_the_iconic_bit() {
    assert!(super::minimized_now(true, Some(false)), "0×0 is minimized");
    assert!(super::minimized_now(true, None));
    assert!(
        super::minimized_now(false, Some(true)),
        "iconic wins over a stale size"
    );
    assert!(!super::minimized_now(false, Some(false)));
    assert!(
        !super::minimized_now(false, None),
        "a failed query is not minimized"
    );
    assert!(super::minimized_cleared(false, Some(false)));
    assert!(!super::minimized_cleared(true, Some(false)), "still 0×0");
    assert!(!super::minimized_cleared(false, Some(true)));
    assert!(
        !super::minimized_cleared(false, None),
        "unknown iconic state keeps the latch"
    );
}

#[test]
fn restore_paints_once_when_the_window_becomes_visible() {
    assert!(super::became_shown(false, true));
    assert!(
        !super::became_shown(true, true),
        "a resize is not a restore"
    );
    assert!(!super::became_shown(true, false));
    assert!(!super::became_shown(false, false));
}

/// Bell, cwd, title, and the active tab's PTY all ask for a frame.
/// While the window is hidden that ask is deferred. A background tab's
/// grid never paints on its own chunk.
#[test]
fn paint_gate_defers_when_hidden_and_skips_a_background_grid() {
    use super::PaintGate;
    assert_eq!(super::gate_paint(false, true), PaintGate::Defer);
    assert_eq!(super::gate_paint(false, false), PaintGate::Defer);
    assert_eq!(super::gate_paint(true, true), PaintGate::Redraw);
    assert_eq!(super::gate_paint(true, false), PaintGate::Skip);

    // A burst of PTY, bell, and title events while minimized must not
    // enter redraw. Restore is `became_shown`, not a stored dirty bit.
    let mut redraws = 0u32;
    let mut dirty = false;
    for on_screen in [true, false, true] {
        match super::gate_paint(false, on_screen) {
            PaintGate::Redraw => redraws += 1,
            PaintGate::Defer => dirty = true,
            PaintGate::Skip => {}
        }
    }
    assert_eq!(redraws, 0);
    assert!(dirty);
}

#[test]
fn minimized_busy_tab_arms_no_timer_and_does_not_pulse() {
    let now = Instant::now();
    let plan = super::plan_idle(
        now,
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: false,
            dot: Some(now),
            blink: Some(now + Duration::from_millis(530)),
            scroll: Some(now + Duration::from_millis(8)),
            scrollbar: Some(now + Duration::from_millis(100)),
            notice: Some(now + Duration::from_secs(8)),
            countdown: None,
            trail: None,
            reader: None,
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(!plan.pulse_redraw);
    assert_eq!(plan.wake, None, "ControlFlow::Wait, no visual timer");
}

#[test]
fn visible_busy_background_tab_keeps_the_dot_pulse() {
    let now = Instant::now();
    let soon = now + Duration::from_millis(50);
    let plan = super::plan_idle(
        now,
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: true,
            dot: Some(now),
            blink: Some(soon),
            scroll: None,
            scrollbar: None,
            notice: None,
            countdown: None,
            trail: None,
            reader: None,
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(plan.pulse_redraw);
    assert_eq!(plan.wake, Some(soon), "the earlier blink wins over 600ms");
}

#[test]
fn a_busy_tab_draws_its_dot_on_a_timer_not_frame_after_frame() {
    let now = Instant::now();
    let drew = now - Duration::from_millis(1);
    let plan = |now, dot, countdown| {
        super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown: true,
                dot,
                blink: None,
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown,
                trail: None,
                reader: None,
                tooltip: None,
                output: None,
                side: None,
            },
        )
    };
    let at = drew + super::BUSY_PULSE;
    for (dot, countdown) in [(Some(at), None), (None, Some(at))] {
        let just_drawn = plan(now, dot, countdown);
        assert!(
            !just_drawn.pulse_redraw,
            "a frame must not ask for the next"
        );
        assert_eq!(just_drawn.wake, Some(at));
        let later = plan(at, dot, countdown);
        assert!(later.pulse_redraw);
        assert_eq!(
            later.wake,
            Some(at + super::BUSY_PULSE),
            "never in the past"
        );
    }
}

#[test]
fn output_held_back_wakes_only_a_visible_window() {
    let now = Instant::now();
    let at = now + Duration::from_millis(80);
    let plan = |shown| {
        super::plan_idle(
            now,
            super::BUSY_PULSE,
            super::WakeInputs {
                shown,
                dot: None,
                blink: None,
                scroll: None,
                scrollbar: None,
                notice: None,
                countdown: None,
                trail: None,
                reader: None,
                tooltip: None,
                output: Some(at),
                side: None,
            },
        )
    };
    assert_eq!(plan(true).wake, Some(at));
    assert_eq!(plan(false).wake, None, "restoring the window paints it");
}

#[test]
fn a_reader_deadline_still_wakes_a_hidden_window() {
    let now = Instant::now();
    let at = now + Duration::from_millis(100);
    let plan = super::plan_idle(
        now,
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: false,
            dot: Some(now),
            blink: Some(now + Duration::from_millis(10)),
            scroll: None,
            scrollbar: None,
            notice: None,
            countdown: None,
            trail: None,
            reader: Some(at),
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(!plan.pulse_redraw);
    assert_eq!(plan.wake, Some(at));
}

#[test]
fn an_idle_visible_window_waits_without_a_timer() {
    let plan = super::plan_idle(
        Instant::now(),
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: true,
            dot: None,
            blink: None,
            scroll: None,
            scrollbar: None,
            notice: None,
            countdown: None,
            trail: None,
            reader: None,
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(!plan.pulse_redraw);
    assert_eq!(plan.wake, None);
}

#[test]
fn command_timeout_counts_down_and_expires_without_killing() {
    let started = Instant::now();
    assert_eq!(command_timeout_remaining(started, started, 10), 10);
    assert_eq!(
        command_timeout_remaining(started, started + Duration::from_secs(4), 10),
        6
    );
    assert_eq!(
        command_timeout_remaining(started, started + Duration::from_secs(10), 10),
        0
    );
    assert_eq!(
        command_timeout_remaining(started, started + Duration::from_secs(99), 10),
        0
    );
    // A clock read from before the start cannot underflow the countdown.
    assert_eq!(
        command_timeout_remaining(started + Duration::from_secs(1), started, 10),
        10
    );
}

#[test]
fn a_timeout_countdown_ticks_once_a_second_only_while_visible() {
    let now = Instant::now();
    let tick = now + Duration::from_secs(1);
    let plan = super::plan_idle(
        now,
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: true,
            dot: None,
            blink: None,
            scroll: None,
            scrollbar: None,
            notice: None,
            countdown: Some(tick),
            trail: None,
            reader: None,
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(!plan.pulse_redraw, "drawn when the second is over");
    assert_eq!(plan.wake, Some(tick));

    let hidden = super::plan_idle(
        now,
        super::BUSY_PULSE,
        super::WakeInputs {
            shown: false,
            dot: None,
            blink: None,
            scroll: None,
            scrollbar: None,
            notice: None,
            countdown: Some(tick),
            trail: None,
            reader: None,
            tooltip: None,
            output: None,
            side: None,
        },
    );
    assert!(!hidden.pulse_redraw);
    assert_eq!(hidden.wake, None);
}

use super::*;
use std::time::Duration;

#[cfg(windows)]
#[test]
fn subclass_proc_sets_the_dirty_flag_for_each_live_message() {
    for msg in [
        a11y::WM_SETTINGCHANGE,
        a11y::WM_SYSCOLORCHANGE,
        a11y::WM_THEMECHANGED,
    ] {
        A11Y_DIRTY.store(false, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: a null hwnd is the test's stand-in. The procedure
        // records the message and returns without calling DefSubclassProc.
        unsafe {
            a11y_subclass_proc(std::ptr::null_mut(), msg, 0, 0, 0, 0);
        }
        assert!(
            A11Y_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed),
            "{msg:#x} did not ask for a re-read"
        );
    }
    A11Y_DIRTY.store(false, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: a null hwnd returns before DefSubclassProc. WM_PAINT is
    // not a settings message, so the dirty bit stays clear.
    unsafe {
        a11y_subclass_proc(std::ptr::null_mut(), 0x000F, 0, 0, 0, 0);
    }
    assert!(!A11Y_DIRTY.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn the_window_installs_the_accessibility_watch() {
    let src = include_str!("../main.rs");
    let head = src.split_once("mod tests").expect("test module").0;
    let needle = concat!("install_a11y", "_watch(h);");
    assert!(
        head.contains(needle),
        "the window never installs the accessibility watch"
    );
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bayan-save-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn panel_cursor_survives_an_external_padding_edit() {
    // The last loaded file has the default cursor. The open panel set
    // the cursor to bar and has not saved. An external edit changes
    // only padding. The cursor stays bar; padding comes from the file.
    let base = config::UserConfig::default();
    let disk = config::encode(&base).unwrap();
    let from_editor = config::UserConfig {
        padding: Some(16),
        ..config::UserConfig::default()
    };
    let msg = config_watch::reload_from_bytes(
        base.clone(),
        &disk,
        &config::encode(&from_editor).unwrap(),
    )
    .expect("padding edit reloads");
    let config_watch::ReloadMsg::Applied {
        base: loaded_base, ..
    } = &msg
    else {
        panic!("padding edit parsed");
    };
    assert_eq!(
        loaded_base.padding, None,
        "the merge base is the previous file"
    );
    let live = config::UserConfig {
        cursor_style: Some("bar".into()),
        copy_on_select: Some(false),
        ..config::UserConfig::default()
    };
    let decision = decide_reload(&live, true, msg);
    assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
    assert!(!decision.config.copy_on_select_on());
    assert_eq!(decision.config.padding_px(), 16);
    assert!(decision.plan.padding);
    assert!(!decision.plan.cursor);
    assert!(
        decision.replaced.is_none(),
        "the file did not touch the cursor, so it does not announce an override"
    );
    // The next reload's base is the file we just loaded, not the merge.
    // A later file that still leaves the cursor unset keeps bar.
    let again = config::UserConfig {
        padding: Some(8),
        ..from_editor.clone()
    };
    let second = config_watch::ReloadMsg::Applied {
        config: Box::new(again),
        base: Box::new(from_editor),
        plan: config_watch::ApplyPlan::default(),
        deferred: Vec::new(),
    };
    let decision = decide_reload(&decision.config, true, second);
    assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
    assert_eq!(decision.config.padding_px(), 8);
}

/// The panel and the file both changed the font. The file wins that
/// field. The panel's other unsaved edits stay.
#[test]
fn file_wins_when_the_panel_and_the_file_change_the_same_field() {
    let base = config::UserConfig {
        font_size: Some(14.0),
        ..config::UserConfig::default()
    };
    let live = config::UserConfig {
        font_size: Some(20.0),
        cursor_style: Some("bar".into()),
        ..base.clone()
    };
    let file = config::UserConfig {
        font_size: Some(18.0),
        ..base.clone()
    };
    let msg = config_watch::ReloadMsg::Applied {
        config: Box::new(file),
        base: Box::new(base),
        plan: config_watch::ApplyPlan::default(),
        deferred: Vec::new(),
    };
    let decision = decide_reload(&live, true, msg);
    assert_eq!(
        decision.config.font_size,
        Some(18.0),
        "the file's font wins the field both sides changed"
    );
    assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
    assert!(decision.plan.font, "20 on screen versus 18 from the file");
    assert!(decision.replaced.is_some());
}

/// `apply_config_reload` takes its plan from [`decide_reload`], which
/// diffs the live config against the merge. Comparing the raw file to
/// itself would drop the padding rebuild; comparing the live config to
/// the raw file would rebuild a font the merge kept.
#[test]
fn reload_plan_compares_the_live_config_with_the_merge() {
    let base = config::UserConfig {
        font_size: Some(14.0),
        ..config::UserConfig::default()
    };
    let disk = config::encode(&base).unwrap();
    let from_editor = config::UserConfig {
        font_size: Some(14.0),
        padding: Some(12),
        ..config::UserConfig::default()
    };
    let msg = config_watch::reload_from_bytes(base, &disk, &config::encode(&from_editor).unwrap())
        .expect("padding edit reloads");
    let config_watch::ReloadMsg::Applied {
        plan: disk_plan,
        config: file,
        ..
    } = &msg
    else {
        panic!("the external edit parsed");
    };
    assert!(!disk_plan.font);
    assert!(disk_plan.padding);
    let live = config::UserConfig {
        font_size: Some(20.0),
        ..config::UserConfig::default()
    };
    // The comparison this test guards. Dropping `live` (diffing the
    // file with itself) makes padding false. Diffing `live` with the
    // raw file makes font true.
    let against_raw = plan_against_live(&live, file);
    assert!(against_raw.0.font);
    let decision = decide_reload(&live, false, msg);
    assert_eq!(decision.config.font_size, Some(20.0));
    assert_eq!(decision.config.padding_px(), 12);
    assert!(
        !decision.plan.font,
        "the merge kept 20, which is already on screen"
    );
    assert!(decision.plan.padding);
    assert!(decision.replaced.is_none());
}

#[test]
fn truncated_config_reload_blocks_saving() {
    let current = config::UserConfig {
        font_size: Some(22.0),
        cursor_style: Some("bar".into()),
        osc52: Some("copy".into()),
        ..config::UserConfig::default()
    };
    let bytes = config::encode(&current).unwrap();
    let msg = config_watch::reload_from_bytes(
        current.clone(),
        &bytes,
        br#"{"font_size":99.0,"cursor_style":"underline""#,
    )
    .expect("a truncated file is a reload message");
    let decision = decide_reload(&current, false, msg);
    assert!(
        decision.load_error.is_some(),
        "truncated json is a load error"
    );
    assert_eq!(decision.config.font_size, Some(22.0));
    assert_eq!(decision.config.cursor(), config::CursorStyle::Bar);
    assert!(decision.config.osc52_copy_enabled());
    assert!(save_bytes(&decision.load_error, &decision.config).is_err());
    let dir = temp_dir("truncated");
    let path = dir.join("config.json");
    assert!(!path.exists(), "a blocked save must not create config.json");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_json_reload_blocks_saving() {
    let current = config::UserConfig {
        font_size: Some(22.0),
        arabic_font: Some("Amiri".into()),
        ..config::UserConfig::default()
    };
    let bytes = config::encode(&current).unwrap();
    let msg = config_watch::reload_from_bytes(current.clone(), &bytes, b"{oops")
        .expect("invalid json is a reload message");
    let decision = decide_reload(&current, false, msg);
    assert!(decision.load_error.is_some());
    assert_eq!(decision.config.arabic_font.as_deref(), Some("Amiri"));
    assert_eq!(decision.config.font_size, Some(22.0));
    assert!(save_bytes(&decision.load_error, &decision.config).is_err());
}

#[test]
fn triggers_work_from_the_first_start() {
    let cfg = serde_json::from_str(r#"{"triggers":[{"pattern":"FAIL"}]}"#).unwrap();
    let app = App::new(test_proxy(), cfg, None, None);
    assert!(!app.triggers.is_empty());
}

#[test]
fn deleting_config_json_clears_the_load_error_and_save_recreates_the_file() {
    let current = config::UserConfig {
        font_size: Some(22.0),
        cursor_style: Some("bar".into()),
        ..config::UserConfig::default()
    };
    // An earlier bad file is blocking saves. Deleting the file is not
    // another bad file: the running config stays, and a save writes it
    // back, never defaults over the user's settings.
    let [bad, deleted] = config_watch::reload_bad_then_missing(current.clone(), b"{oops");
    let mut blocked = decide_reload(&current, false, bad.unwrap());
    assert!(blocked.load_error.is_some());
    blocked = decide_reload(&blocked.config, false, deleted.expect("delete is noticed"));
    assert!(
        blocked.load_error.is_none(),
        "a missing file must not block save_config"
    );
    assert_eq!(blocked.config, current);
    let bytes = save_bytes(&blocked.load_error, &blocked.config).unwrap();
    let dir = temp_dir("deleted");
    let path = dir.join("config.json");
    config::write_bytes_at(&path, &bytes).unwrap();
    let restored = config::parse_bytes(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(restored, current);
    assert!(path.is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Enough of an `App` to run `on_system_theme`. No window, so the caption
/// flag is computed and then has nowhere to go; the renderer and the
/// config sample are what the test can see.
fn app_for_theme(cfg: config::UserConfig) -> App {
    let renderer = render::Renderer::new(1.0, &cfg, 0.0);
    let mut app = App::new(test_proxy(), cfg, None, None);
    app.startup_pending = false;
    app.renderer = Some(renderer);
    app.size = TermSize { cols: 80, rows: 24 };
    app
}

/// The window loop's theme handler. Removing `on_system_theme` fails
/// this test: the renderer must take the new palette, and the config
/// must record the sample. A named scheme stays put.
#[test]
fn on_system_theme_paints_the_renderer_and_records_the_sample() {
    let cfg = config::UserConfig {
        system_apps_light: Some(false),
        ..Default::default()
    };
    let mut app = app_for_theme(cfg);
    assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));
    app.on_system_theme(theme::SystemThemeEvent::Winit { light: true });
    assert_eq!(app.config.system_apps_light, Some(true));
    assert_eq!(
        app.renderer.as_ref().map(|r| r.bg),
        Some(theme::LIGHT.bg),
        "a light ThemeChanged must reach the renderer"
    );
    app.on_system_theme(theme::SystemThemeEvent::Winit { light: false });
    assert_eq!(app.config.system_apps_light, Some(false));
    assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));

    let locked = config::UserConfig {
        theme: Some("Dracula".into()),
        system_apps_light: Some(false),
        ..Default::default()
    };
    let dracula = render::theme_by_name("Dracula").unwrap().bg;
    let mut app = app_for_theme(locked);
    app.on_system_theme(theme::SystemThemeEvent::Winit { light: true });
    assert_eq!(app.config.system_apps_light, Some(true));
    assert_eq!(
        app.renderer.as_ref().map(|r| r.bg),
        Some(dracula),
        "a named scheme is not replaced"
    );
}

/// winit 0.30 emits `ThemeChanged` from `WM_SETTINGCHANGE` only while
/// the window's preferred theme is unset. The registry sample wins;
/// winit's own light/dark is the fallback. `on_theme_changed` is the
/// function the event arm calls.
#[test]
fn theme_changed_follows_the_registry_while_preferred_theme_is_unset() {
    assert!(theme_event_from(false, Some(1)).is_light());
    assert!(!theme_event_from(true, Some(0)).is_light());
    assert!(theme_event_from(true, None).is_light());
    assert!(!theme_event_from(false, None).is_light());
    assert!(!theme_event_from(true, Some(2)).is_light());

    let cfg = config::UserConfig {
        system_apps_light: Some(false),
        ..Default::default()
    };
    let mut app = app_for_theme(cfg);
    app.on_theme_changed(false, Some(1));
    assert_eq!(app.config.system_apps_light, Some(true));
    assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::LIGHT.bg));
    app.on_theme_changed(true, None);
    assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::LIGHT.bg));
    app.on_theme_changed(false, None);
    assert_eq!(app.renderer.as_ref().map(|r| r.bg), Some(theme::DARK.bg));
}

#[test]
fn the_cwd_argument_opens_a_local_folder_and_refuses_the_rest() {
    let os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
    assert_eq!(cli_start_dir(os(&[])), Ok(None));
    let tmp = std::env::temp_dir();
    let tmp = tmp.to_str().expect("temp dir is Unicode");
    let want = term::accept_local_cwd(tmp);
    assert!(want.is_some());
    for args in [vec!["-d", tmp], vec!["--cwd", tmp]] {
        assert_eq!(cli_start_dir(os(&args)), Ok(want.clone()), "{args:?}");
    }
    let joined = format!("--cwd={tmp}");
    assert_eq!(cli_start_dir(os(&[&joined])), Ok(want.clone()));
    let here = std::env::current_dir().unwrap();
    assert_eq!(
        cli_start_dir(os(&["-d", "."])),
        Ok(term::accept_local_cwd(here.to_str().unwrap())),
        "a relative folder is taken from the current one"
    );
    // UNC and device forms are refused before anything is opened
    for bad in [
        r"\\server\share",
        "//server/share",
        r"\\?\C:\Windows",
        r"C:\no\such\bayan-cwd-arg",
    ] {
        assert!(cli_start_dir(os(&["-d", bad])).is_err(), "{bad}");
    }
    assert!(cli_start_dir(os(&["-d"])).is_err(), "a flag with no folder");
    assert!(cli_start_dir(os(&["--bogus"])).is_err(), "an unknown flag");
}

#[test]
fn confirm_cards_send_only_into_the_pane_they_were_raised_for() {
    // R-02
    assert!(card_still_targets(Some(7), Some(7)));
    assert!(!card_still_targets(Some(7), Some(8)), "tab switched");
    assert!(!card_still_targets(Some(7), None), "pane gone");
    assert!(!card_still_targets(None, None));
    // R-01: the card says when a paste fans out
    assert_eq!(broadcast_note(0), None);
    assert_eq!(broadcast_note(1).as_deref(), Some(" — يُرسل إلى لوحتين"));
    assert_eq!(broadcast_note(2).as_deref(), Some(" — يُرسل إلى 3 لوحات"));
    assert_eq!(broadcast_note(10).as_deref(), Some(" — يُرسل إلى 11 لوحة"));
}

#[test]
fn a_shortcut_edit_does_not_copy_lua_bindings_into_json() {
    use std::collections::HashMap;
    let mut saved = Some(HashMap::from([(
        "copy".to_string(),
        "ctrl+shift+c".to_string(),
    )]));
    let mut runtime = Some(HashMap::from([
        ("copy".to_string(), "ctrl+shift+c".to_string()),
        ("new-tab".to_string(), "ctrl+alt+t".to_string()),
    ]));
    apply_shortcut(
        &mut saved,
        &mut runtime,
        "copy",
        Some("ctrl+shift+x".into()),
    );
    assert_eq!(
        saved.as_ref().unwrap().get("copy").map(String::as_str),
        Some("ctrl+shift+x")
    );
    assert!(
        saved.as_ref().unwrap().get("new-tab").is_none(),
        "a lua binding must not be written into config.json: {saved:?}"
    );
    assert_eq!(
        runtime.as_ref().unwrap().get("new-tab").map(String::as_str),
        Some("ctrl+alt+t")
    );
    apply_shortcut(&mut saved, &mut runtime, "copy", None);
    assert!(
        !saved.as_ref().is_some_and(|m| m.contains_key("new-tab")),
        "clearing a shortcut must not copy the lua map: {saved:?}"
    );
    assert!(runtime.as_ref().unwrap().contains_key("new-tab"));
}

#[test]
fn a_long_approval_card_scrolls_and_enter_waits() {
    let rows: Vec<String> = (0..40).map(|i| format!("row {i}")).collect();
    let (window, scroll, at_end) = lua_card_window(&rows, 0);
    assert_eq!(window.len(), LUA_CARD_ROWS);
    assert_eq!(scroll, 0);
    assert!(!at_end);
    assert_eq!(window[0], "row 0");
    let (end, _, at_end) = lua_card_window(&rows, 1000);
    assert!(at_end);
    assert_eq!(end.last().map(String::as_str), Some("row 39"));
    let short = vec!["only".to_string()];
    assert!(lua_card_window(&short, 0).2);

    let now = std::time::Instant::now();
    assert!(approval_ready(None, now));
    assert!(!approval_ready(Some(now + LUA_APPROVE_DELAY), now));
    assert!(approval_ready(
        Some(now - std::time::Duration::from_millis(1)),
        now
    ));
}

#[test]
fn a_confirm_card_goes_away_with_its_pane() {
    // The card is keyed by pane id (R-02 keeps the send safe). When that
    // pane is removed — shell exit, pane close, or the whole tab — the
    // card itself has to go, or it stays painted over another tab and
    // Enter does nothing.
    let card = |pane| {
        Some(PendingPaste {
            kind: PendingKind::Command,
            pane,
            text: "echo hi\r".into(),
            lines: 1,
            chars: 8,
            reason: "test".into(),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        })
    };
    let mut pending = card(Some(7));
    dismiss_paste_for(&mut pending, &[7]);
    assert!(pending.is_none(), "the pane the card was raised for");
    let mut pending = card(Some(7));
    dismiss_paste_for(&mut pending, &[7, 8]);
    assert!(pending.is_none(), "a tab close removes every pane in it");
    let mut pending = card(Some(7));
    dismiss_paste_for(&mut pending, &[8]);
    assert!(pending.is_some(), "a neighbour closing leaves this card up");
    let mut pending = card(None);
    dismiss_paste_for(&mut pending, &[7]);
    assert!(pending.is_some(), "a card with no pane id matches nothing");
    // a paste card is the same map: the pane id, not the kind
    let mut pending = card(Some(3));
    pending.as_mut().unwrap().kind = PendingKind::Paste;
    dismiss_paste_for(&mut pending, &[3]);
    assert!(pending.is_none());
}

#[test]
fn paste_history_menu_lists_entries_newest_first_and_empty_is_a_card() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.open_paste_history_menu();
    assert!(app.palette.is_none());
    assert!(app.blocked_link.is_some(), "empty history explains itself");
    app.blocked_link = None;
    app.paste_history.remember("first");
    app.paste_history.remember("second");
    app.open_paste_history_menu();
    let p = app.palette.as_ref().expect("the history menu opens");
    assert_eq!(p.mode, PaletteMode::PasteHistory);
    assert_eq!(p.extras.len(), 2);
    assert!(p.extras[0].0 == PaletteRow::PasteHistoryEntry("second".into()));
    assert_eq!(p.extras[0].1, "second");
    let hit = app.palette_rows("fir");
    assert_eq!(hit.len(), 1);
    assert!(hit[0].0 == PaletteRow::PasteHistoryEntry("first".into()));
}

#[test]
fn the_transform_menu_lists_every_transform() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.open_paste_transform_menu();
    let p = app.palette.as_ref().expect("the transform menu opens");
    assert_eq!(p.mode, PaletteMode::PasteTransform);
    assert_eq!(p.extras.len(), paste::Transform::ALL.len());
    assert!(p.extras[0].0 == PaletteRow::PasteTransform(paste::Transform::Base64Encode));
}

#[test]
fn the_sftp_host_picker_maps_hosts_to_browser_rows() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.open_sftp_hosts();
    assert!(app.palette.is_none());
    assert!(app.blocked_link.is_some(), "no hosts explains itself");
    app.blocked_link = None;
    let cfg = config::UserConfig {
        ssh_hosts: vec!["example.com".into()],
        ..Default::default()
    };
    let mut app = App::new(test_proxy(), cfg, None, None);
    app.open_sftp_hosts();
    let p = app.palette.as_ref().expect("the host picker opens");
    assert_eq!(p.mode, PaletteMode::SftpHosts);
    assert!(p
        .extras
        .iter()
        .any(|(row, _)| *row == PaletteRow::SftpHost("example.com".into())));
}

#[test]
fn a_listing_reply_updates_the_browser_and_reopens_the_palette() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.sftp = Some(SftpBrowser {
        token: "example.com".into(),
        identity: ssh::IdentityChoice::Default,
        cwd: String::new(),
        entries: Vec::new(),
        names: Vec::new(),
        busy: true,
        answers: askpass::Kept::default(),
        listing: None,
    });
    app.sftp_gen = 1;
    let uploads = |app: &App| {
        let rows = app.sftp_rows();
        rows.iter().any(|(row, _)| *row == PaletteRow::SftpUpload)
    };
    // no listing yet: nobody knows which names an upload would replace
    app.sftp.as_mut().unwrap().busy = false;
    assert!(!uploads(&app));
    app.sftp.as_mut().unwrap().busy = true;
    // the row that says it is working is still on screen
    app.reopen_sftp_palette();
    app.sftp_reply(SftpReply {
        gen: 1,
        run: 0,
        logged_in: true,
        op: sftp::Op::List,
        ok: true,
        stdout: "sftp> pwd\nRemote working directory: /home/u\n\
sftp> ls -la\n\
drwxr-xr-x    2 u g        4096 Jan  1 12:00 docs\n\
-rw-r--r--    1 u g           5 Jan  1 12:00 a.txt\n"
            .into(),
        stderr: String::new(),
    });
    let b = app.sftp.as_ref().expect("the browser stays");
    assert!(!b.busy);
    assert_eq!(b.cwd, "/home/u");
    assert_eq!(b.entries.len(), 2);
    assert_eq!(b.names, ["docs", "a.txt"]);
    assert!(uploads(&app));
    let p = app.palette.as_ref().expect("the listing reopens");
    assert_eq!(p.mode, PaletteMode::Sftp);
    assert!(p
        .extras
        .iter()
        .any(|(row, _)| *row == PaletteRow::SftpDir("docs".into())));
    assert!(p
        .extras
        .iter()
        .any(|(row, _)| *row == PaletteRow::SftpFile("a.txt".into())));
    // a stale generation touches nothing
    app.palette = None;
    app.sftp_reply(SftpReply {
        gen: 0,
        run: 0,
        logged_in: true,
        op: sftp::Op::List,
        ok: true,
        stdout: "Remote working directory: /elsewhere\n".into(),
        stderr: String::new(),
    });
    assert_eq!(app.sftp.as_ref().unwrap().cwd, "/home/u");
    assert!(app.palette.is_none());
}

#[test]
fn a_browser_out_of_sight_ends_with_its_password() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    let answers = askpass::Kept::default();
    let kept = std::sync::Arc::downgrade(&answers);
    app.sftp = Some(SftpBrowser {
        token: "example.com".into(),
        identity: ssh::IdentityChoice::Default,
        cwd: "/home/u".into(),
        entries: Vec::new(),
        names: Vec::new(),
        busy: true,
        answers,
        listing: None,
    });
    app.end_sftp_out_of_sight();
    assert!(app.sftp.is_some(), "a batch is still running");
    app.sftp.as_mut().unwrap().busy = false;
    app.reopen_sftp_palette();
    app.end_sftp_out_of_sight();
    assert!(app.sftp.is_some());
    app.palette = None; // a click beside it
    app.end_sftp_out_of_sight();
    assert!(app.sftp.is_none() && kept.upgrade().is_none());
}

#[test]
fn a_failed_batch_is_an_error_card_and_the_browser_survives() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.sftp = Some(SftpBrowser {
        token: "example.com".into(),
        identity: ssh::IdentityChoice::Default,
        cwd: "/home/u".into(),
        entries: Vec::new(),
        names: Vec::new(),
        busy: true,
        answers: askpass::Kept::default(),
        listing: None,
    });
    app.sftp_gen = 1;
    app.sftp_reply(SftpReply {
        gen: 1,
        run: 0,
        logged_in: true,
        op: sftp::Op::List,
        ok: false,
        stdout: String::new(),
        stderr: "Permission denied (publickey).\n".into(),
    });
    assert!(!app.sftp.as_ref().unwrap().busy);
    let card = app.blocked_link.as_ref().expect("the failure is a card");
    assert!(card.is_app_error);
    assert!(card.shown.contains("Permission denied"));
}

#[test]
fn the_telnet_input_offers_only_safe_targets() {
    assert!(telnet_rows("").is_empty());
    assert!(telnet_rows("bad host").is_empty());
    assert!(telnet_rows("-evil").is_empty());
    let rows = telnet_rows("example.com:2323");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0 == PaletteRow::TelnetConnect("example.com:2323".into()));
    let rows = telnet_rows("example.com");
    assert!(rows[0].0 == PaletteRow::TelnetConnect("example.com:23".into()));
}

#[test]
fn the_forwards_menu_lists_valid_specs_and_the_config_row() {
    let cfg = config::UserConfig {
        ssh_forwards: vec![
            forwards::Spec {
                host: "db.example.com".into(),
                listen_port: 5432,
                target_port: 5432,
                ..Default::default()
            },
            // invalid: no listen port — skipped, not a broken toggle
            forwards::Spec {
                host: "db.example.com".into(),
                target_port: 5432,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut app = App::new(test_proxy(), cfg, None, None);
    app.open_forwards_menu();
    let p = app.palette.as_ref().expect("the forwards menu opens");
    assert_eq!(p.mode, PaletteMode::Forwards);
    assert_eq!(p.extras.len(), 2);
    assert!(p.extras[0].0 == PaletteRow::ForwardToggle(0));
    assert!(p.extras[0].1.contains("5432"));
    assert!(p.extras[0].1.starts_with("▶ "));
    assert!(p.extras[1].0 == PaletteRow::OpenSshHostsConfig);
    let spec = app.config.ssh_forwards[0].clone();
    assert!(!app.forward_running(&spec));
    // stopping a forward that is not running is a quiet no-op
    app.stop_forward(&spec);
    assert!(app.forwards.is_empty());
}

#[test]
fn a_dropped_ssh_pane_raises_a_reconnect_card_that_holds_the_command() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.raise_ssh_reconnect_card(
        7,
        r#""C:\Windows\System32\OpenSSH\ssh.exe" -- example.com"#.into(),
    );
    let p = app.pending_paste.as_ref().expect("the card is up");
    assert_eq!(p.kind, PendingKind::Reconnect);
    assert_eq!(p.pane, Some(7));
    assert!(p.text.contains("example.com"));
    assert!(p.reason.contains("example.com"));
    // a reconnect decision is not an editable payload
    assert!(!p.editable());
}

#[test]
fn the_control_list_describes_tabs_and_panes_and_targets_are_validated() {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    let (session, _) =
        term::Session::headless(TermSize { cols: 40, rows: 12 }, app.proxy.clone(), 0);
    app.tabs.push(Tab {
        panes: vec![Pane::new(0, session, "pwsh")],
        layout: layout::Node::single(),
        focused: 0,
        title: "t".into(),
        name: None,
        attention: false,
        broadcast: false,
        zoomed: false,
        group: 0,
        profile: None,
        color: None,
    });
    let v = app.ctl_list();
    assert_eq!(v["tabs"][0]["index"], serde_json::json!(0));
    assert_eq!(v["tabs"][0]["focused"], true);
    assert_eq!(v["tabs"][0]["panes"][0]["command"], "pwsh");
    assert_eq!(v["tabs"][0]["panes"][0]["id"], serde_json::json!(0));
    assert_eq!(v["tabs"][0]["panes"][0]["focused"], true);
    // an out-of-range target is an error, not a clamp
    assert!(app.ctl_target(0, Some(0)).is_ok());
    assert!(app.ctl_target(0, None).is_ok());
    assert!(app.ctl_target(1, None).is_err());
    assert!(app.ctl_target(0, Some(1)).is_err());
}

#[test]
fn the_upload_input_offers_the_typed_path_verbatim() {
    assert!(sftp_upload_rows("   ").is_empty());
    let rows = sftp_upload_rows(r"  C:\x\a.txt  ");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0 == PaletteRow::SftpUploadPath(r"C:\x\a.txt".into()));
}

#[test]
fn a_transform_needs_clipboard_text_and_never_writes_directly() {
    assert!(transformed_clipboard(paste::Transform::Base64Encode, None).is_err());
    assert!(transformed_clipboard(paste::Transform::Base64Encode, Some(String::new())).is_err());
    let encoded = transformed_clipboard(paste::Transform::Base64Encode, Some("hi".into())).unwrap();
    assert_eq!(encoded, "aGk=");
    assert!(
        transformed_clipboard(paste::Transform::Base64Decode, Some("not base64!".into())).is_err()
    );
    // the result waits on the confirm card like any other insert
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.insert_pending(encoded, paste::Transform::Base64Encode.label().to_string());
    let p = app
        .pending_paste
        .as_ref()
        .expect("the card holds the result");
    assert_eq!(p.kind, PendingKind::Paste);
    assert_eq!(p.text, "aGk=");
    assert!(!p.editing);
}

#[test]
fn pre_send_edits_change_the_payload_and_keep_control_chars_out() {
    let mut card = PendingPaste {
        kind: PendingKind::Paste,
        pane: Some(1),
        text: "echo hi".into(),
        lines: 1,
        chars: 7,
        reason: "test".into(),
        lua: None,
        scroll: 0,
        saw_end: true,
        editing: true,
    };
    assert!(card.editable());
    // an escape sequence cannot ride an edit past the card preview
    card.edit_push("\u{1b}[31m");
    assert_eq!(card.text, "echo hi[31m");
    card.edit_push("\nnext\tline");
    assert_eq!(card.text, "echo hi[31m\nnext\tline");
    assert_eq!(card.lines, 2);
    assert_eq!(card.chars, card.text.chars().count());
    card.edit_backspace();
    assert!(card.text.ends_with("lin"));
    assert_eq!(card.chars, card.text.chars().count());
    // a Lua approval or a clipboard-read consent is a decision, not text
    card.kind = PendingKind::ApproveLua;
    assert!(!card.editable());
    card.kind = PendingKind::ReadClipboard;
    assert!(!card.editable());
}

#[test]
fn a_plugin_card_shows_every_char_it_will_type() {
    // R-03: the whole payload, CRs visible, wrapped into card rows
    let send = format!("echo safe\r{}\rrm -rf x\r", "x".repeat(120));
    let rows = card_preview(PendingKind::Command, &send);
    let shown: String = rows.concat();
    assert!(shown.contains("rm -rf x"), "{shown}");
    assert_eq!(
        shown.matches('\u{240D}').count(),
        3,
        "every CR is shown as ␍"
    );
    assert!(rows.iter().all(|r| r.chars().count() <= CARD_ROW_CHARS));
    assert!(!shown.contains('…'), "nothing elided");
    // the cap keeps it to ten rows
    let max = "y".repeat(plugins::ACTION_SEND_MAX);
    assert!(card_preview(PendingKind::Command, &max).len() <= 10);
    // a paste keeps its one elided row
    assert_eq!(card_preview(PendingKind::Paste, &max).len(), 1);
}

#[test]
fn plugin_actions_always_wait_for_the_confirm_card() {
    // BAYAN-007: even a one-word payload is held, and the card names it
    let p = plugin_pending("Build", "cargo build\r", Some(1));
    assert_eq!(p.text, "cargo build\r");
    assert_eq!(
        p.kind,
        PendingKind::Command,
        "a command, not a bracketed paste"
    );
    assert_eq!(p.pane, Some(1));
    assert!(p.reason.contains("Build"), "{}", p.reason);
    let p = plugin_pending("ls", "ls", Some(1));
    assert_eq!((p.lines, p.chars), (1, 2));
    // and its palette row is badged
    assert!(plugin_row_label("لصق").starts_with("إضافة — "));
}

#[test]
fn chrome_text_shows_spoofing_characters_as_markers() {
    // BAYAN-012
    let shown = chrome_text("rm -rf \u{202E}txt.exe");
    assert!(!shown.contains('\u{202E}'), "{shown}");
    assert!(shown.contains("<RLO>"), "{shown}");
    let long = "x".repeat(1000);
    assert!(chrome_text(&long).chars().count() <= CHROME_TEXT_MAX + 1);
}

#[test]
fn posh_previews_render_the_selected_theme_first() {
    // BAYAN-006
    // R-04: eager rows all run; a burst of highlights runs only the last
    let r = |i: usize, eager: bool| (i, format!("t{i}"), eager);
    let (got, dropped) = collapse_posh_requests(vec![
        r(3, true),
        r(1, true),
        r(4, false),
        r(5, false),
        r(6, false),
    ]);
    let got: Vec<usize> = got.into_iter().map(|x| x.0).collect();
    assert_eq!(got, vec![3, 1, 6]);
    assert_eq!(dropped, vec![4, 5]);
    let (empty, none) = collapse_posh_requests(Vec::new());
    assert!(empty.is_empty());
    assert!(none.is_empty());
    // the same row kept later in the burst is not reported as dropped
    let (kept, dropped) = collapse_posh_requests(vec![
        (1, "t1".into(), false),
        (2, "t2".into(), false),
        (1, "t1".into(), false),
    ]);
    assert_eq!(
        kept.into_iter().map(|row| row.0).collect::<Vec<_>>(),
        vec![1]
    );
    assert_eq!(dropped, vec![2]);
    // a highlight asks once; a second pass while it is in flight does not
    let mut asked = vec![false, false];
    assert!(claim_posh_preview(&mut asked, false, 1));
    assert!(!claim_posh_preview(&mut asked, false, 1));
    assert!(claim_posh_preview(&mut asked, false, 0));
    assert!(!claim_posh_preview(&mut asked, true, 0));
}

#[test]
fn a_skipped_highlight_can_be_asked_again() {
    // B-1: highlight 1, then 2, then 3 in one burst. Collapse keeps only
    // 3. Coming back to 1 must request a preview; 3 stays in flight.
    let mut asked = vec![false; 4];
    let mut burst = Vec::new();
    for i in 1..=3 {
        assert!(claim_posh_preview(&mut asked, false, i), "highlight {i}");
        burst.push((i, format!("t{i}"), false));
    }
    assert!(
        !claim_posh_preview(&mut asked, false, 1),
        "the claim is held until the worker says the row did not run"
    );
    let (kept, dropped) = collapse_posh_requests(burst);
    assert_eq!(
        kept.into_iter().map(|row| row.0).collect::<Vec<_>>(),
        vec![3]
    );
    assert_eq!(dropped, vec![1, 2]);
    let arrived = vec![false; asked.len()];
    assert!(
        !release_dropped_posh(&mut asked, &arrived, &dropped, 3),
        "the row the burst kept needs nothing new"
    );
    assert!(
        claim_posh_preview(&mut asked, false, 1),
        "returning to a skipped row requests its preview"
    );
    assert!(
        !claim_posh_preview(&mut asked, false, 3),
        "the highlight still in flight is not started again"
    );
    // already back on the skipped row when the notice arrives
    let mut asked = vec![false, true, true, true];
    assert!(release_dropped_posh(&mut asked, &arrived, &dropped, 1));
    assert!(!asked[1]);
    assert!(asked[3]);
    // a preview that did arrive is not forgotten
    let mut asked = vec![true];
    assert!(!release_dropped_posh(&mut asked, &[true], &[0], 0));
    assert!(asked[0]);
}

#[test]
fn restored_sessions_are_capped() {
    // BAYAN-014: a sane bound, not "every tab in the file"
    const { assert!(MAX_RESTORED_TABS >= 4 && MAX_RESTORED_TABS <= 32) };
    const { assert!(MAX_PANES_PER_TAB >= 4 && MAX_PANES_PER_TAB <= 32) };
}

#[test]
fn closed_tabs_are_capped_and_come_back_as_shells_only() {
    let closed = |shell: &str| ClosedTab {
        saved: SavedTab {
            cwds: vec![None],
            weights: vec![1.0],
            orientation: 0,
            focused: 0,
            layout: None,
            name: Some("server".into()),
            group: 0,
            color: None,
            shells: vec![Some(shell.into())],
        },
        group: 0,
        group_name: None,
        profiles: Vec::new(),
    };
    let mut kept = Vec::new();
    for n in 0..MAX_CLOSED_TABS + 3 {
        remember_closed_tab(&mut kept, closed(&n.to_string()));
    }
    assert_eq!(kept.len(), MAX_CLOSED_TABS);
    let last = MAX_CLOSED_TABS + 2;
    assert_eq!(kept.last().unwrap().saved.shells[0], Some(last.to_string()));
    // a command, or a server, gives way to the default shell
    assert!(closed("cmd.exe").comes_back_whole("powershell.exe", &[]));
    assert!(closed("nu.exe").comes_back_whole("nu.exe", &[]));
    for other in ["npm run deploy", "ssh.exe me@server"] {
        assert!(!closed(other).comes_back_whole("cmd.exe", &[]));
        assert_eq!(
            restored_shell(Some(other.into()), "cmd.exe", &[]),
            "cmd.exe"
        );
    }
}

#[test]
fn a_failed_first_shell_does_not_rewrite_the_previous_tab() {
    // N-05: spawn failure must not lend this saved tab to the one before it
    let failed = plan_restored_tab(false, 4, 3);
    assert!(!failed.apply);
    assert_eq!(failed.extra, 0);
    // and a tab that did start still stops at the same cap as split()
    let full = plan_restored_tab(true, MAX_PANES_PER_TAB, 5);
    assert!(full.apply);
    assert_eq!(full.extra, 0);
    let fresh = plan_restored_tab(true, 1, 100);
    assert!(fresh.apply);
    assert_eq!(fresh.extra, MAX_PANES_PER_TAB - 1);
    assert_eq!(plan_restored_tab(true, MAX_PANES_PER_TAB - 2, 3).extra, 2);
    assert_eq!(plan_restored_tab(true, 0, 2).extra, 2);
}

#[test]
fn search_seed_is_bounded_literal_and_restores_claude_arabic() {
    assert_eq!(selection_search_query(Some("a.b(c)"), false), "a.b(c)");
    assert_eq!(selection_search_query(Some("ابحرم"), true), "مرحبا");
    for text in [
        "one\ntwo".to_string(),
        "one\rtwo".to_string(),
        "x".repeat(257),
    ] {
        assert!(selection_search_query(Some(&text), false).is_empty());
    }
    assert!(selection_search_query(None, false).is_empty());
    let seed = SearchState::from_selection(Some("ابحرم"), true);
    assert_eq!(seed.query, "مرحبا");
    let size = TermSize { cols: 40, rows: 3 };
    let mut t = alacritty_terminal::term::Term::new(
        alacritty_terminal::term::Config::default(),
        &size,
        alacritty_terminal::event::VoidListener,
    );
    let mut parser: alacritty_terminal::vte::ansi::Processor =
        alacritty_terminal::vte::ansi::Processor::new();
    parser.advance(&mut t, "ابحرم\r\n".as_bytes());
    assert!(
        find_match(
            &mut t,
            seed.selected_needle.as_deref().unwrap(),
            &None,
            Direction::Left
        )
        .is_some(),
        "the readable seed must still search Claude's source cells"
    );
}

#[test]
fn keyboard_zoom_uses_physical_keys_and_leaves_altgr_alone() {
    use winit::keyboard::{KeyCode, PhysicalKey};
    for code in [KeyCode::Equal, KeyCode::NumpadAdd] {
        assert_eq!(
            keyboard_zoom(PhysicalKey::Code(code), true, false, true),
            Some(1)
        );
        assert_eq!(
            keyboard_zoom(PhysicalKey::Code(code), true, true, false),
            None
        );
    }
    assert_eq!(
        keyboard_zoom(PhysicalKey::Code(KeyCode::Minus), true, false, false),
        Some(-1)
    );
    assert_eq!(
        keyboard_zoom(PhysicalKey::Code(KeyCode::Minus), true, false, true),
        None
    );
    assert_eq!(
        keyboard_zoom(
            PhysicalKey::Code(KeyCode::NumpadSubtract),
            false,
            false,
            false
        ),
        None
    );
}

#[test]
fn palette_profiles_and_copy_targets_keep_exact_payloads() {
    let shells = vec![shells::Shell {
        name: "طرفية تجريبية".into(),
        command: "cmd.exe".into(),
        ..shells::Shell::default()
    }];
    let spans = vec![link::LinkSpan {
        start_col: 2,
        end_col: 20,
        kind: link::LinkKind::Url {
            uri: "https://example.org/ملف".into(),
        },
    }];
    let rows = palette_extras(&shells, &spans, &[]);
    assert!(rows.iter().any(
        |(r, label)| matches!(r, PaletteRow::Shell(cmd) if cmd == "cmd.exe")
            && label.contains("طرفية تجريبية")
    ));
    assert!(rows.iter().any(
        |(r, _)| matches!(r, PaletteRow::CopyText(text) if text == "https://example.org/ملف")
    ));
}

#[test]
fn pinned_favorite_commands_come_first_and_skip_blank_rows() {
    let favorites = vec!["cargo test".to_string(), "   ".to_string()];
    let rows = palette_extras(&[], &[], &favorites);
    assert!(rows[0].0 == PaletteRow::FavoriteCommand("cargo test".into()));
    assert!(rows[0].1.contains("cargo test"));
    assert!(rows[0].1.contains("★"));
    assert!(
        rows.iter()
            .filter(|(r, _)| matches!(r, PaletteRow::FavoriteCommand(_)))
            .count()
            == 1
    );
}

#[test]
fn pinned_profiles_come_first_and_are_not_repeated_as_plain_shell_rows() {
    let pinned = shells::Shell {
        name: "Repo".into(),
        command: "pwsh.exe".into(),
        custom: true,
        pinned: true,
        color: Some((0x12, 0x34, 0x56)),
        ..shells::Shell::default()
    };
    let other = shells::Shell {
        name: "Dev".into(),
        command: "cmd.exe".into(),
        custom: true,
        ..shells::Shell::default()
    };
    let rows = palette_extras(&[pinned, other], &[], &[]);
    assert!(rows[0].0 == PaletteRow::PinnedTab("Repo".into()));
    assert!(rows[0].1.contains("Repo"));
    assert!(
        rows.iter()
            .filter(|(r, _)| matches!(r, PaletteRow::PinnedTab(_)))
            .count()
            == 1
    );
    assert!(rows
        .iter()
        .all(|(r, _)| *r != PaletteRow::Shell("Repo".into())));
    assert!(rows
        .iter()
        .any(|(r, _)| *r == PaletteRow::Shell("Dev".into())));
}

#[test]
fn palette_copy_list_is_bounded_deduplicated_and_has_safe_labels() {
    let span = link::LinkSpan {
        start_col: 0,
        end_col: 9,
        kind: link::LinkKind::Osc {
            uri: "https://example.org/\u{202e}x".into(),
            shown: "x".into(),
        },
    };
    let rows = palette_extras(&[], &vec![span; 200], &[]);
    let copies: Vec<_> = rows
        .iter()
        .filter(|(r, _)| matches!(r, PaletteRow::CopyText(_)))
        .collect();
    assert_eq!(copies.len(), 1);
    assert!(!copies[0].1.contains('\u{202e}'));
    let spans: Vec<_> = (0..200)
        .map(|n| link::LinkSpan {
            start_col: 0,
            end_col: 9,
            kind: link::LinkKind::File {
                path: format!("file{n}.rs"),
                line: 0,
                col: None,
            },
        })
        .collect();
    let rows = palette_extras(&[], &spans, &[]);
    assert_eq!(
        rows.iter()
            .filter(|(r, _)| matches!(r, PaletteRow::CopyText(_)))
            .count(),
        100
    );
}

#[test]
fn dismissing_guard_consumes_its_release_even_after_the_modal_is_gone() {
    let mut pending = true;
    assert!(!consume_guard_release(
        &mut pending,
        ElementState::Released,
        MouseButton::Right
    ));
    assert!(pending);
    assert!(consume_guard_release(
        &mut pending,
        ElementState::Released,
        MouseButton::Left
    ));
    assert!(!pending);
    assert!(!consume_guard_release(
        &mut pending,
        ElementState::Released,
        MouseButton::Left
    ));
}

#[test]
fn a_new_press_cancels_a_release_left_over_from_a_dismissed_modal() {
    let mut pending = true;
    assert!(!consume_guard_release(
        &mut pending,
        ElementState::Pressed,
        MouseButton::Left
    ));
    assert!(
        !pending,
        "a new press must not inherit the old modal's release suppression"
    );
    assert!(!consume_guard_release(
        &mut pending,
        ElementState::Released,
        MouseButton::Left
    ));
}

#[test]
fn blur_drops_keys_whose_press_was_swallowed() {
    use winit::keyboard::{KeyCode, PhysicalKey};
    let key = PhysicalKey::Code(KeyCode::KeyC);
    let mut held = vec![key];
    blur_forgets_held_keys(false, &mut held);
    assert!(held.is_empty());
    held.push(key);
    blur_forgets_held_keys(true, &mut held);
    assert_eq!(held, vec![key]);
}

#[test]
fn settings_step_from_the_nearest_preset_and_stop_at_the_ends() {
    let steps = [0, 4, 8, 12];
    assert_eq!(step_preset(&steps, 4, 1), 8);
    assert_eq!(step_preset(&steps, 5, -1), 4); // 5 snaps to 8, then down
    assert_eq!(step_preset(&steps, 12, 1), 12);
    assert_eq!(step_preset(&steps, 0, -1), 0);
    assert_eq!(step_preset(&steps, 99, -1), 8); // past the end: last, then down
}

#[test]
fn osc52_pane_is_focused() {
    // active tab's focused pane is index 1 (id 20). Id 10 is the other split.
    let tabs: [(usize, &[u64]); 2] = [(1, &[10, 20]), (0, &[30])];
    assert!(super::osc52_pane_is_focused(&tabs, 0, 20));
    assert!(
        !super::osc52_pane_is_focused(&tabs, 0, 10),
        "unfocused split"
    );
    assert!(
        !super::osc52_pane_is_focused(&tabs, 0, 30),
        "background tab"
    );
    assert!(!super::osc52_pane_is_focused(&tabs, 5, 20), "no such tab");
    let past_end: [(usize, &[u64]); 1] = [(3, &[1])];
    assert!(
        !super::osc52_pane_is_focused(&past_end, 0, 1),
        "focused index past the end"
    );
}

#[test]
fn menu_rows_show_their_live_shortcut() {
    let cfg = config::UserConfig::default();
    let map = keybinds::effective_map(&cfg);
    let split = row_shortcut(&map, &PaletteRow::Builtin(keybinds::Action::SplitH));
    assert_eq!(split, keybinds::Action::SplitH.default_chord().display());
    assert!(split.contains("Ctrl"), "{split}");
    // rows that are not actions have no shortcut
    assert_eq!(row_shortcut(&map, &PaletteRow::CopyText("x".into())), "");
    // a rebinding shows up in the menu
    let mut binds = std::collections::HashMap::new();
    binds.insert("split-h".to_string(), "ctrl+alt+h".to_string());
    let cfg = config::UserConfig {
        keybinds: Some(binds),
        ..Default::default()
    };
    let map = keybinds::effective_map(&cfg);
    assert_eq!(
        row_shortcut(&map, &PaletteRow::Builtin(keybinds::Action::SplitH)),
        keybinds::Chord::parse("ctrl+alt+h").unwrap().display()
    );
}

#[test]
fn the_context_menu_uses_the_action_labels() {
    let rows = context_menu_rows(true, 2, false, false, true);
    let label = |a: keybinds::Action| {
        rows.iter()
            .find(|(r, _)| r == &PaletteRow::Builtin(a))
            .map(|(_, s)| s.as_str())
            .unwrap()
    };
    assert_eq!(
        label(keybinds::Action::Paste),
        keybinds::Action::Paste.label()
    );
    // under its icon, where a long name has no room
    assert_eq!(label(keybinds::Action::Copy), "نسخ");
    assert_eq!(
        label(keybinds::Action::SelectAll),
        keybinds::Action::SelectAll.label()
    );
    assert_eq!(
        label(keybinds::Action::SplitV),
        keybinds::Action::SplitV.label()
    );
    assert_eq!(label(keybinds::Action::SplitV), "لوحة أسفل");
    assert_eq!(
        label(keybinds::Action::ZoomPane),
        keybinds::Action::ZoomPane.label()
    );
    let actions = rows
        .iter()
        .filter(|(r, _)| *r != PaletteRow::Separator)
        .count();
    // two more than it was: the history and theme menus each cost a row
    assert!(actions <= 15, "a short menu, even with a split: {actions}");
    assert!(
        rows.iter().any(|(r, _)| *r == PaletteRow::MoreCommands),
        "and a way to everything else"
    );
    let zoomed = context_menu_rows(false, 2, true, true, true);
    let zoom = zoomed
        .iter()
        .find(|(r, _)| r == &PaletteRow::Builtin(keybinds::Action::ZoomPane))
        .map(|(_, s)| s.as_str())
        .unwrap();
    assert!(zoom.starts_with("إلغاء "), "{zoom}");
    let cast = zoomed
        .iter()
        .find(|(r, _)| r == &PaletteRow::Builtin(keybinds::Action::Broadcast))
        .map(|(_, s)| s.as_str())
        .unwrap();
    assert!(cast.starts_with("إيقاف "), "{cast}");
}

#[test]
fn cockpit_badges_track_identity_and_captured_issues() {
    let identity = shellintel::Identity {
        user: Some("ana".into()),
        host: Some("devbox".into()),
    };
    assert_eq!(session_status_badges(&identity, 0), " · ana@devbox");
    assert_eq!(session_status_badges(&identity, 2), " · ana@devbox · ⚠2");
    assert_eq!(
        session_status_badges(&shellintel::Identity::default(), 0),
        ""
    );
    assert_eq!(
        session_status_badges(&shellintel::Identity::default(), 1),
        " · ⚠1"
    );
}

#[test]
fn a_saved_tree_restores_and_an_old_file_still_reads() {
    let mut tree = layout::Node::single();
    tree.split(0, Orientation::Row, 1);
    tree.split(1, Orientation::Column, 2);
    let st = SavedTab {
        cwds: vec![None, None, None],
        weights: Vec::new(),
        orientation: 0,
        focused: 0,
        layout: Some(tree.clone()),
        name: None,
        group: 0,
        color: None,
        shells: Vec::new(),
    };
    assert_eq!(restored_layout(&st, 3), tree);
    let (orientation, weights) = saved_split(&tree);
    assert_eq!(orientation, 0, "the root split is side by side");
    assert_eq!(weights.len(), 2);
    // a pane failed to respawn and the file kept the root axis: that
    // axis is the fallback, not a hard-coded row of equal panes
    let fallback = SavedTab {
        cwds: st.cwds.clone(),
        weights: weights.clone(),
        orientation,
        focused: st.focused,
        layout: Some(tree.clone()),
        name: st.name.clone(),
        group: 0,
        color: None,
        shells: Vec::new(),
    };
    assert_eq!(
        restored_layout(&fallback, 2),
        layout::Node::flat(Orientation::Row, &weights, 2)
    );
    // a save that dropped the axis (the old writer) still reads as a row
    assert_eq!(
        restored_layout(&st, 2),
        layout::Node::flat(Orientation::Row, &[], 2)
    );
    // a file from before nested splits: orientation + weights
    let old: SavedTab =
        serde_json::from_str(r#"{"cwds":[null,null],"weights":[3.0,1.0],"orientation":1}"#)
            .unwrap();
    assert_eq!(
        restored_layout(&old, 2),
        layout::Node::flat(Orientation::Column, &[3.0, 1.0], 2)
    );
    // and the split labels say which way they go
    assert_ne!(
        keybinds::Action::SplitH.label(),
        keybinds::Action::SplitV.label()
    );
}

#[test]
fn jump_offset_walks_prompts() {
    use crate::scroll::jump_offset;
    // prompts at absolute lines 10, 40, 80; history 100, at the bottom
    let marks = [10usize, 40, 80];
    // viewport top = 100: previous prompt is 80 -> off = 100-80+1 = 21
    assert_eq!(jump_offset(&marks, 100, 0, -1), Some(21));
    // from there (top=79), previous is 40 -> off = 61
    assert_eq!(jump_offset(&marks, 100, 21, -1), Some(61));
    // and next from there, with 40 on the second row, is 80
    assert_eq!(jump_offset(&marks, 100, 61, 1), Some(21));
    // below the last prompt is the live screen, and nothing below that
    assert_eq!(jump_offset(&marks, 100, 21, 1), Some(0));
    assert_eq!(jump_offset(&marks, 100, 0, 1), None);
    // nothing above the very first prompt
    assert_eq!(jump_offset(&marks, 100, 91, -1), None);
    // no marks, no jump
    assert_eq!(jump_offset(&[], 100, 0, -1), None);
}

/// Command marks accumulate with exit codes through the OSC 133 stream.
#[test]
fn command_marks_record_prompts_and_exits() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let size = TermSize { cols: 20, rows: 4 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    let mut meta = term::SessionMeta {
        prompt_nonce: "n0nce".into(),
        ..term::SessionMeta::default()
    };
    let mut carry = Vec::new();
    let feed = |p: &mut Processor,
                t: &mut Term<VoidListener>,
                m: &mut term::SessionMeta,
                c: &mut Vec<u8>,
                d: &[u8]| {
        term::process_chunk(p, t, m, c, d);
    };
    feed(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07> ok\r\n",
    );
    feed(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;D;0;n0nce\x07",
    );
    feed(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;A;n0nce\x07> bad\r\n",
    );
    feed(
        &mut p,
        &mut t,
        &mut meta,
        &mut carry,
        b"\x1b]133;D;1;n0nce\x07",
    );
    assert_eq!(meta.marks.len(), 2);
    assert_eq!(meta.marks[0].exit, Some(0));
    assert_eq!(meta.marks[1].exit, Some(1));
    assert!(meta.marks[1].abs > meta.marks[0].abs);
}

#[test]
fn clamp_geometry_rescales_clamps_and_repositions() {
    let g = |x: i32, y: i32, w: u32, h: u32, scale: f32| WindowGeom {
        x,
        y,
        w,
        h,
        maximized: false,
        scale,
    };
    let primary = (0, 0, 1920u32, 1040u32);
    let left = (-1920, 0, 1920u32, 1080u32);
    // off-screen (unplugged second monitor) lands on the primary work area
    let fixed = clamp_geometry(g(-1920, 100, 1200, 800, 1.0), &[primary], 1.0);
    assert!(fixed.x >= 0 && fixed.y >= 0);
    assert!(fixed.x + fixed.w as i32 <= 1920);
    assert!(geometry_on_screen(fixed, &[primary]));
    // a live second monitor with a negative origin keeps the window there
    let kept = clamp_geometry(g(-1800, 100, 1200, 800, 1.0), &[primary, left], 1.0);
    assert_eq!((kept.x, kept.y), (-1800, 100));
    // oversized on its monitor: clamped to the work area, still grabbable
    let big = clamp_geometry(g(100, 100, 4000, 3000, 1.0), &[primary], 1.0);
    assert!(big.w <= 1920 && big.h <= 1040);
    assert!(big.x + big.w as i32 <= 1920 && big.y + big.h as i32 <= 1040);
    // DPI change: same logical size, new physical pixels (150% -> 100%)
    let dpi = clamp_geometry(g(100, 100, 1650, 1050, 1.5), &[primary], 1.0);
    assert_eq!((dpi.w, dpi.h), (1100, 700));
    // legacy files (scale 0) restore unscaled
    let legacy = clamp_geometry(g(100, 100, 1100, 700, 0.0), &[primary], 1.5);
    assert_eq!((legacy.w, legacy.h), (1100, 700));
    // no monitors at all: nothing to clamp against, no panic
    let none = clamp_geometry(g(-5000, -5000, 1100, 700, 1.0), &[], 1.0);
    assert_eq!((none.x, none.y), (-5000, -5000));
}

#[test]
fn session_cwds_round_trip_and_legacy_and_corrupt() {
    let json = r#"{"tabs":[{"cwds":["C:\\proj",null],"weights":[1.0,1.0],
            "orientation":0,"focused":1,"shells":[null,"pwsh"]}],"active":0}"#;
    let s = parse_state(json).expect("modern file");
    assert_eq!(s.tabs[0].cwds, vec![Some("C:\\proj".into()), None]);
    assert_eq!(s.tabs[0].focused, 1);
    // the pre-M9 one-cwd-per-tab format still loads
    let legacy = parse_state(r#"{"tabs":["C:\\old",null],"active":1}"#).expect("legacy");
    assert_eq!(legacy.tabs.len(), 2);
    assert_eq!(legacy.tabs[0].cwds, vec![Some("C:\\old".into())]);
    assert_eq!(legacy.active, 1);
    // corrupt: None, never a panic — the caller starts one default tab
    assert!(parse_state("{ not json").is_none());
    assert!(parse_state(r#"{"tabs":"wrong"}"#).is_none());
    // a saved window geom without the new scale field loads as 0
    let win = parse_state(r#"{"tabs":[],"active":0,"window":{"x":1,"y":2,"w":300,"h":200}}"#)
        .expect("window geom");
    assert_eq!(win.window.unwrap().scale, 0.0);
}

#[test]
fn window_geometry_restores_only_onto_a_live_monitor() {
    let primary = (0, 0, 2560u32, 1440u32);
    let second = (2560, 0, 1920u32, 1080u32);
    let g = |x, y| WindowGeom {
        x,
        y,
        w: 1100,
        h: 700,
        maximized: false,
        scale: 1.0,
    };
    assert!(geometry_on_screen(g(100, 100), &[primary]));
    // on the second monitor: fine while it is connected, not after
    assert!(geometry_on_screen(g(3000, 200), &[primary, second]));
    assert!(!geometry_on_screen(g(3000, 200), &[primary]));
    // mostly off the right edge, but 160px of the grab strip still reaches in
    assert!(geometry_on_screen(g(2400, 100), &[primary]));
    // only 60px in: not enough to grab — treat as off-screen
    assert!(!geometry_on_screen(g(2500, 100), &[primary]));
    // above the top: the title strip is unreachable
    assert!(!geometry_on_screen(g(100, -400), &[primary]));
    // a degenerate size is not worth restoring
    assert!(!geometry_on_screen(
        WindowGeom {
            w: 10,
            h: 10,
            ..g(0, 0)
        },
        &[primary]
    ));
    assert!(!geometry_on_screen(g(0, 0), &[]));
}

#[test]
fn saved_state_round_trips_with_layout() {
    let s = SavedState {
        tabs: vec![SavedTab {
            color: None,
            cwds: vec![Some(r"C:\Users\Admin\Bayan".into()), None],
            weights: vec![3.0, 1.0],
            orientation: 1,
            focused: 1,
            layout: None,
            name: Some("خادم".into()),
            group: 0,
            shells: Vec::new(),
        }],
        active: 0,
        groups: Vec::new(),
        window: Some(WindowGeom {
            x: 40,
            y: 60,
            w: 1280,
            h: 800,
            maximized: true,
            scale: 1.0,
        }),
        window_id: None,
        others: Vec::new(),
    };
    let json = serde_json::to_string(&s).unwrap();
    let back = parse_state(&json).unwrap();
    assert_eq!(back.window, s.window, "geometry survives the round trip");
    // a pre-M34 file has no window field and must still parse
    let old = r#"{"tabs":[{"cwds":[null]}],"active":0}"#;
    assert_eq!(parse_state(old).unwrap().window, None);
    assert_eq!(back.tabs[0].cwds.len(), 2);
    assert_eq!(back.tabs[0].weights, vec![3.0, 1.0]);
    assert_eq!(back.tabs[0].orientation, 1);
    assert_eq!(back.tabs[0].focused, 1);
    // the pre-M9 format (one cwd per tab) still restores
    let legacy = r#"{"tabs":["C:\\x","C:\\y"],"active":1}"#;
    let back = parse_state(legacy).unwrap();
    assert_eq!(back.tabs.len(), 2);
    assert_eq!(back.tabs[0].cwds[0].as_deref(), Some(r"C:\x"));
    assert_eq!(back.active, 1);
    // a corrupt file must not crash restore (it falls back to one tab)
    assert!(parse_state("{broken").is_none());
}

#[test]
fn ctrl_letter_decodes_windows_control_chars() {
    assert_eq!(ctrl_letter(&Key::Character("\u{6}".into())), Some('f')); // Ctrl+F
    assert_eq!(ctrl_letter(&Key::Character("\u{3}".into())), Some('c')); // Ctrl+C
    assert_eq!(ctrl_letter(&Key::Character("\u{16}".into())), Some('v')); // Ctrl+V
    assert_eq!(ctrl_letter(&Key::Character("F".into())), Some('f'));
    assert_eq!(ctrl_letter(&Key::Character("7".into())), None);
    assert_eq!(ctrl_letter(&Key::Named(NamedKey::Enter)), None);
}

#[test]
fn click_tracker_counts_like_a_terminal() {
    let t0 = Instant::now();
    let mut c = ClickTracker::new();
    assert_eq!(c.click(t0, (5, 10)), 1);
    assert_eq!(c.click(t0 + Duration::from_millis(150), (5, 10)), 2); // word
    assert_eq!(c.click(t0 + Duration::from_millis(300), (5, 10)), 3); // line
                                                                      // a 4th quick click starts over
    assert_eq!(c.click(t0 + Duration::from_millis(450), (5, 10)), 1);
    // too slow -> single again
    assert_eq!(c.click(t0 + Duration::from_millis(2000), (5, 10)), 1);
    // different cell -> single
    assert_eq!(c.click(t0 + Duration::from_millis(2100), (9, 9)), 1);
}

/// Exercise the search core against a REAL emulator with real content —
/// the GUI-free equivalent of Ctrl+F, Enter, Enter, Shift+Enter.
/// The same word as people write it: with its hamzas or without, and its last
/// letter either way.
#[test]
fn a_search_finds_an_arabic_word_however_it_is_spelled() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    let size = term::TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let text = "إلى المكتبة\r\nالى المكتبه\r\nأُضيف (2) ملف\r\nالي";
    Processor::<StdSyncHandler>::new().advance(&mut t, text.as_bytes());
    let hits = |query: &str| count_matches(&t, query, &None, false).unwrap().total;
    assert_eq!((hits("الى"), hits("إلى"), hits("إلي")), (3, 3, 3));
    assert_eq!((hits("مكتبه"), hits("مكتبة")), (2, 2));
    assert_eq!(hits("اضيف (2)"), 1, "the rest of the query stays literal");
    assert_eq!(hits("اضيف 2"), 0);
}

/// Rows as Claude Code sent them, beside the same words typed at a shell.
#[test]
fn a_right_to_left_word_is_found_in_the_order_claude_sent_it() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    let size = term::TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let text = "test 123 םלוע םולש\r\nםלוע test םולש\r\nשָׁלוֹם עולם\r\nملاعلاب ابحرم\r\nпривет мир";
    Processor::<StdSyncHandler>::new().advance(&mut t, text.as_bytes());
    let hits = |query: &str| {
        let pattern = claude_search_pattern(query);
        count_matches(
            &t,
            pattern.as_deref().unwrap_or(query),
            &None,
            pattern.is_some(),
        )
        .unwrap()
        .total
    };
    assert_eq!(hits("שלום עולם"), 2);
    assert_eq!(hits("שָׁלוֹם"), 3, "the points are no cells of their own");
    assert_eq!(hits("test עולם"), 1);
    assert_eq!(hits("مرحبا"), 1);
    assert_eq!(hits("привет"), 1);
    // outside Claude a word is not looked for backwards
    assert_eq!(count_matches(&t, "مرحبا", &None, false).unwrap().total, 0);
    assert_eq!(count_matches(&t, "שָׁלוֹם", &None, false).unwrap().total, 1);
}

#[test]
fn search_finds_steps_and_wraps_on_a_real_term() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let size = TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    for line in ["alpha needle one", "plain line", "needle two", "tail"] {
        p.advance(&mut t, line.as_bytes());
        p.advance(&mut t, b"\r\n");
    }

    // Enter: nearest match above the bottom = "needle two" (row 2)
    let m1 = find_match(&mut t, "needle", &None, Direction::Left).expect("first match");
    assert_eq!(m1.start().line.0, 2);
    // Enter again: steps up to "needle one" (row 0)
    let m2 =
        find_match(&mut t, "needle", &Some(m1.clone()), Direction::Left).expect("second match");
    assert_eq!(m2.start().line.0, 0);
    // Enter once more: wraps around back to row 2
    let m3 =
        find_match(&mut t, "needle", &Some(m2.clone()), Direction::Left).expect("wrapped match");
    assert_eq!(m3.start().line.0, 2);
    // Shift+Enter from the first hit walks back down
    let m4 = find_match(&mut t, "needle", &Some(m2), Direction::Right).expect("forward match");
    assert_eq!(m4.start().line.0, 2);
    // no hits -> None, and a regex-special query is treated literally
    assert!(find_match(&mut t, "absent", &None, Direction::Left).is_none());
    assert!(find_match(&mut t, "needle (", &None, Direction::Left).is_none());
}

/// Live search starts at the bottom of the CURRENT view and never
/// scrolls: typing highlights what the user can see.
#[test]
fn live_search_highlights_the_current_view_without_scrolling() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut t = Term::new(
        Config::default(),
        &TermSize { cols: 40, rows: 4 },
        VoidListener,
    );
    let mut p: Processor = Processor::new();
    for line in [
        "needle top",
        "plain",
        "plain",
        "plain",
        "needle middle",
        "plain",
        "needle bottom",
    ] {
        p.advance(&mut t, line.as_bytes());
        p.advance(&mut t, b"\r\n");
    }
    t.scroll_display(alacritty_terminal::grid::Scroll::Delta(2));
    let off = t.grid().display_offset() as i32;
    let view_bottom = t.screen_lines() as i32 - 1 - off;
    let from = Point::new(Line(view_bottom), Column(39));
    let m = find_match_from(&mut t, "needle", &None, Direction::Left, false, Some(from))
        .expect("live hit");
    assert!(m.start().line.0 <= view_bottom);
    assert_eq!(m.start().line.0, 0); // "needle middle", the hit in view
    assert_eq!(t.grid().display_offset() as i32, off);
}

#[test]
fn fuzzy_filter_ranks_substring_first_then_subsequence() {
    let rows = vec![
        (
            PaletteRow::CopyText("a".into()),
            "Search Project".to_string(),
        ),
        (PaletteRow::CopyText("b".into()), "Split Pane".to_string()),
        (PaletteRow::CopyText("c".into()), "Settings".to_string()),
    ];
    let got = filter_palette_rows(rows, "sp");
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].1, "Split Pane");
    assert_eq!(got[1].1, "Search Project");
    // substring matches keep their category order and come first
    let rows = vec![
        (
            PaletteRow::CopyText("a".into()),
            "Settings Panel".to_string(),
        ),
        (PaletteRow::CopyText("b".into()), "Split Pane".to_string()),
    ];
    let got = filter_palette_rows(rows, "sp");
    assert_eq!(got[0].1, "Split Pane");
    assert_eq!(got[1].1, "Settings Panel");
    assert!(
        fuzzy_score("sp", "split pane").unwrap() > fuzzy_score("sp", "search project").unwrap()
    );
    assert!(fuzzy_score("xyz", "split pane").is_none());
    assert!(fuzzy_score("", "anything").is_some());
}

#[test]
fn a_menu_opens_unselected_and_arrows_enter_at_the_near_end() {
    let all = [true; 5];
    assert_eq!(menu_view_sel(MENU_NO_SEL, 5), 5, "no row highlighted");
    assert_eq!(menu_view_sel(2, 5), 2);
    assert_eq!(menu_view_sel(9, 5), 4, "clamped");
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &all), 0);
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &all), 4);
    assert_eq!(menu_arrow_sel(0, -1, &all), 4, "wraps");
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &[]), MENU_NO_SEL);
}

/// The settings, the shortcuts and the cockpit were silent to a screen
/// reader. Moving in them changes what it is told, and so the stamp.
#[test]
fn a_reader_is_told_where_the_keyboard_is_on_a_card() {
    let mut app = crate::scroll_app_tests::bare();
    app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
    lang::set(lang::Lang::En);
    assert!(app.reader_dialog().is_none());
    let quiet = app.reader_fp();
    app.settings = Some(0);
    let name = |app: &App| app.reader_dialog().expect("a card is open").name;
    assert_eq!(name(&app), "Appearance");
    app.settings_focus = Some(Spot::Part(Row::CursorBlink, 0));
    let before = app.reader_fp();
    assert_ne!(before, quiet);
    let first = name(&app);
    assert!(first.contains("off") || first.ends_with('✓'), "{first}");
    app.config.cursor_blink = Some(!first.ends_with('✓'));
    assert_ne!(name(&app), first, "the new value is said");
    assert_ne!(app.reader_fp(), before);
    app.settings_focus = Some(Spot::Part(Row::Theme, 0));
    assert!(name(&app).starts_with("Theme"), "{}", name(&app));
    app.settings = None;
    app.shortcuts = Some(ShortcutsState {
        sel: 0,
        capturing: false,
        flash: None,
    });
    let row = name(&app);
    assert!(row.contains("Ctrl+"), "{row}");
    lang::set(lang::Lang::Ar);
}

/// The lines of a split run to the window's edge and meet, and never
/// touch a pane: one beside two stacked ones.
#[test]
fn divider_lines_join_and_stay_off_the_panes() {
    let (content, room, pad) = ((20, 60, 800, 600), 8, 14);
    let gaps = layout::Gaps {
        beside: 17,
        stacked: 17,
    };
    let mut tree = layout::Node::single();
    tree.split(0, Orientation::Row, 1);
    tree.split(1, Orientation::Column, 2);
    let lines: Vec<_> = (tree.dividers_spaced(content, gaps).iter())
        .map(|d| divider_line(d, content, room, pad))
        .collect();
    let [(ax, ay, aw, ah), (bx, by, bw, bh)] = lines[..] else {
        panic!("two lines: {lines:?}");
    };
    assert_eq!((aw, bh), (1, 1));
    assert_eq!((ay, ay + ah), (46, 674), "from edge to edge");
    assert_eq!((bx, bx + bw), (ax + aw, 834), "from the first line on");
    assert!(by > ay && by < ay + ah);
    for pane in tree.rects_spaced(content, 3, gaps) {
        assert!(lines.iter().all(|&l| !scrollbar::intersects(l, pane)));
    }
}

/// Phase 4a: arrows step over dividers in both directions, from the
/// no-selection state and from a row, wrapping across the ends.
#[test]
fn menu_arrows_skip_separators() {
    // rows: 0 item, 1 divider, 2 item, 3 divider, 4 item
    let sel = [true, false, true, false, true];
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &sel), 0);
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &sel), 4);
    assert_eq!(menu_arrow_sel(0, 1, &sel), 2, "steps over the divider");
    assert_eq!(menu_arrow_sel(2, -1, &sel), 0);
    assert_eq!(menu_arrow_sel(4, 1, &sel), 0, "wraps over the end");
    assert_eq!(menu_arrow_sel(0, -1, &sel), 4);
    // a leading divider: enter lands on the first real row
    let lead = [false, true, true];
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &lead), 1);
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, -1, &lead), 2);
    // nothing selectable at all
    assert_eq!(menu_arrow_sel(MENU_NO_SEL, 1, &[false, false]), MENU_NO_SEL);
}

/// Phase 4a/4b/4c: the menu is grouped with dividers, Close pane sits
/// alone at the bottom (via context_rows), Copy leads only with a
/// selection, and Paste hides without clipboard text.
#[test]
fn context_menu_groups_and_gates() {
    let rows = context_menu_rows(true, 2, false, false, true);
    let seps: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, (r, _))| matches!(r, PaletteRow::Separator))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(seps.len(), 4, "five groups, four dividers");
    assert!(matches!(
        rows[0].0,
        PaletteRow::Builtin(keybinds::Action::Copy)
    ));
    assert!(
        !matches!(rows[0].0, PaletteRow::Separator),
        "no leading divider"
    );
    assert!(
        !matches!(rows.last().unwrap().0, PaletteRow::Separator),
        "no trailing divider"
    );
    for w in seps.windows(2) {
        assert!(w[1] > w[0] + 1, "no double divider");
    }
    // Paste present with clipboard text, absent without
    let has_paste = |rows: &[(PaletteRow, String)]| {
        rows.iter()
            .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::Paste)))
    };
    assert!(has_paste(&rows));
    let empty = context_menu_rows(true, 2, false, false, false);
    assert!(!has_paste(&empty));
    // no selection: no Copy/CopyClean, SelectAll still offered
    let nosel = context_menu_rows(false, 1, false, false, true);
    assert!(!nosel
        .iter()
        .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::Copy))));
    assert!(nosel
        .iter()
        .any(|(r, _)| matches!(r, PaletteRow::Builtin(keybinds::Action::SelectAll))));
    // a query drops the dividers
    let filtered = filter_palette_rows(rows, "split");
    assert!(!filtered
        .iter()
        .any(|(r, _)| matches!(r, PaletteRow::Separator)));
}

/// Phase 4d: the menu card stays inside a negative-origin monitor's
/// work area (taskbar excluded), in window-local coordinates.
#[test]
fn menu_clamps_to_a_negative_origin_work_area() {
    let work = [(-1920, 0, 1920, 1040)];
    let at = clamp_menu_to_work(
        (1800.0, 1000.0),
        (340, 300),
        (-1920, 0),
        (1920, 1080),
        &work,
    );
    assert_eq!(at, (1580.0, 740.0));
    let at = clamp_menu_to_work((100.0, 100.0), (340, 300), (-1920, 0), (1920, 1080), &work);
    assert_eq!(at, (100.0, 100.0), "inside already: unchanged");
    let at = clamp_menu_to_work((1800.0, 1000.0), (340, 300), (0, 0), (1920, 1080), &[]);
    assert_eq!(at, (1580.0, 780.0), "no work area: window edge fallback");
}

/// Phase 4e: every Builtin menu row resolves to a chord in the default
/// map — a future unbound action in the menu fails here.
#[test]
fn every_builtin_menu_row_has_a_default_chord() {
    let map = keybinds::effective_map(&crate::config::UserConfig::default());
    for (row, _) in context_menu_rows(true, 2, true, true, true) {
        if let PaletteRow::Builtin(a) = row {
            assert!(
                map.iter().any(|(act, _)| *act == a),
                "{a:?} in the menu but unbound"
            );
        }
    }
}

#[test]
fn hint_labels_are_unique_and_prefix_free() {
    assert_eq!(hint_labels(3), vec!["a", "b", "c"]);
    for n in [26, 27, 30, 51, 52, 400, 675, 676] {
        let labels = hint_labels(n);
        assert_eq!(labels.len(), n);
        for (i, a) in labels.iter().enumerate() {
            for b in &labels[i + 1..] {
                assert!(!b.starts_with(a.as_str()) && !a.starts_with(b.as_str()));
            }
        }
    }
    let singles = |n| hint_labels(n).iter().filter(|l| l.len() == 1).count();
    assert_eq!((singles(27), singles(52), singles(676)), (25, 24, 0));
}

#[test]
fn a_hint_opens_links_and_copies_the_rest() {
    let span = link::LinkSpan {
        start_col: 0,
        end_col: 9,
        kind: link::LinkKind::Url {
            uri: "https://a.b".into(),
        },
    };
    let mut pick = link::Pick {
        start_col: 0,
        text: "https://a.b".into(),
        link: Some(span.clone()),
    };
    assert_eq!(hint_opens(&pick, false), Some(&span));
    assert_eq!(hint_opens(&pick, true), None, "a capital copies the link");
    pick.link = None;
    assert_eq!(hint_opens(&pick, false), None);
}

#[test]
fn hint_letters_go_by_the_key_not_the_layout() {
    use winit::keyboard::{KeyCode, PhysicalKey};
    assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::KeyT)), Some('t'));
    assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::Digit1)), None);
    assert_eq!(hint_letter(PhysicalKey::Code(KeyCode::ShiftLeft)), None);
}

#[test]
fn an_issue_location_joins_the_pane_folder_and_parses_like_a_link() {
    let span = issue_jump_span(Some(r"C:\proj"), "src/main.rs:10:5").expect("span");
    match span.kind {
        link::LinkKind::File { path, line, col } => {
            assert_eq!(path, r"C:\proj\src/main.rs");
            assert_eq!(line, 10);
            assert_eq!(col, Some(5));
        }
        _ => panic!("not a file span"),
    }
    assert!(issue_jump_span(Some(r"C:\proj"), "no location here").is_none());
    let abs = issue_jump_span(None, r"D:\x\y.rs:3").expect("absolute span");
    match abs.kind {
        link::LinkKind::File { path, line, .. } => {
            assert_eq!(path, r"D:\x\y.rs");
            assert_eq!(line, 3);
        }
        _ => panic!("not a file span"),
    }
}

#[test]
fn regex_search_is_explicit_handles_errors_and_matches_real_history() {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut t = Term::new(
        Config::default(),
        &TermSize { cols: 40, rows: 2 },
        VoidListener,
    );
    let mut parser: Processor = Processor::new();
    parser.advance(&mut t, "host 123\r\nمرحبا 456\r\ntail\r\n".as_bytes());
    assert!(find_match(&mut t, r"host \d+", &None, Direction::Left).is_none());
    let found = find_match_mode(&mut t, r"host \d+", &None, Direction::Left, true).unwrap();
    assert!(found.start().line.0 < 0, "must search scrollback too");
    assert!(find_match_mode(&mut t, r"مرحبا \d+", &None, Direction::Left, true).is_some());
    assert!(find_match_mode(&mut t, "[", &None, Direction::Left, true).is_none());
    let seed = SearchState::from_selection(Some("a.b"), false);
    assert!(!seed.regex, "selected text remains literal");
}

#[test]
fn search_pasted_or_committed_text_is_bounded_and_never_submits_a_command() {
    let mut st = SearchState::from_selection(Some("old"), false);
    st.push("مرحبا\r\n\x03");
    assert_eq!(st.query, "oldمرحبا");
    assert!(st.selected_needle.is_none());
    st.push(&"س".repeat(5000));
    assert_eq!(st.query.chars().count(), 4096);
    st.push("extra");
    assert_eq!(st.query.chars().count(), 4096);
}

#[test]
fn exported_history_keeps_logical_arabic_wraps_and_the_selection() {
    use alacritty_terminal::{
        event::VoidListener,
        selection::SelectionType,
        term::{Config, Term},
        vte::ansi::Processor,
    };
    let mut t = Term::new(
        Config::default(),
        &TermSize { cols: 12, rows: 2 },
        VoidListener,
    );
    let mut parser: Processor = Processor::new();
    parser.advance(&mut t, "مرحبا\r\nabcdefghijklmnop\r\nlast".as_bytes());
    t.selection = Some(Selection::new(
        SelectionType::Lines,
        Point::new(Line(0), Column(0)),
        Side::Left,
    ));
    let before = t.selection_to_string();
    let text = copyclean::history_text(&t, false);
    assert!(
        text.starts_with("مرحبا\nabcdefghijklmnop\nlast"),
        "{text:?}"
    );
    assert_eq!(t.selection_to_string(), before);
    assert!(!text.contains('\x1b'));
}

/// The bar's count on a real Term: literal and regex, the position of
/// the current hit, and a pattern that does not compile.
#[test]
fn the_hit_count_follows_the_mode_and_the_current_hit() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let size = TermSize { cols: 40, rows: 6 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    for line in ["error 404 here", "ok", "error 500 there", "a.b", "axb"] {
        p.advance(&mut t, line.as_bytes());
        p.advance(&mut t, b"\r\n");
    }

    let m =
        find_match_mode(&mut t, "error [0-9]+", &None, Direction::Left, true).expect("regex hit");
    assert_eq!(m.start().line.0, 2, "Enter finds the lower hit first");
    let c = count_matches(&t, "error [0-9]+", &Some(m), true).unwrap();
    assert_eq!((c.at, c.total, c.capped), (Some(2), 2, false));
    let none = count_matches(&t, "error [0-9]+", &None, true).unwrap();
    assert_eq!((none.at, none.total), (None, 2));

    // the same text is one literal hit and two regex hits
    assert_eq!(count_matches(&t, "a.b", &None, false).unwrap().total, 1);
    assert_eq!(count_matches(&t, "a.b", &None, true).unwrap().total, 2);
    assert_eq!(count_matches(&t, "absent", &None, false).unwrap().total, 0);

    // an unclosed group is a literal hit count of zero and a bad regex
    assert_eq!(count_matches(&t, "error (", &None, false).unwrap().total, 0);
    assert!(count_matches(&t, "error (", &None, true).is_none());
}

/// A screen of one-character hits stops at the cap and says so.
#[test]
fn the_hit_count_stops_at_the_cap() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let size = TermSize { cols: 80, rows: 30 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    for _ in 0..29 {
        p.advance(&mut t, "x ".repeat(39).as_bytes());
        p.advance(&mut t, b"\r\n");
    }
    let c = count_matches(&t, "x", &None, false).unwrap();
    assert_eq!((c.total, c.capped), (SEARCH_COUNT_CAP, true));
    let few = count_matches(&t, &"x ".repeat(20), &None, false).unwrap();
    assert!(!few.capped && few.total > 0);
}

#[test]
fn the_search_bar_tail_names_the_count() {
    let c = |at, total, capped| SearchStatus::Counted(SearchCount { at, total, capped });
    lang::set(lang::Lang::En); // thread-local under cfg(test)
    assert_eq!(search_tail(SearchStatus::Idle), "");
    assert_eq!(search_tail(c(Some(2), 17, false)), "\u{2066}2/17\u{2069}");
    assert_eq!(search_tail(c(None, 1000, true)), "\u{2066}1000+\u{2069}");
    assert_eq!(search_tail(c(None, 0, false)), "no matches");
    assert_eq!(search_tail(SearchStatus::BadPattern), "invalid pattern");
    lang::set(lang::Lang::Ar);
    assert_eq!(search_tail(c(None, 0, false)), "لا نتائج");
}

#[test]
fn an_administrator_window_starts_telnet_and_no_program() {
    let argv = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
    assert!(may_start(true, &argv("bayan.exe --telnet h 23")));
    assert!(!may_start(true, &argv("cmd.exe /c x")));
    assert!(!may_start(true, &argv("bayan.exe --telnet h 23 & calc")));
    assert!(may_start(false, &argv("cmd.exe /c x")));
}

#[test]
fn a_new_window_keeps_the_elevation_rule_and_a_copy_keeps_its_shell() {
    assert_eq!(new_window_args(false), ["--new-window"]);
    assert_eq!(new_window_args(true), ["--elevated"]);
    // both are launches the parser accepts, and neither carries a
    // folder, a profile or a command
    for elevated in [false, true] {
        let cli::CliAction::Launch(launch) = cli::parse(new_window_args(elevated)).unwrap() else {
            panic!("not a launch");
        };
        assert_eq!(launch.elevated, elevated);
        assert!(launch.directory.is_none() && launch.command.is_none());
    }
    assert_eq!(
        duplicate_command("cmd.exe", false).as_deref(),
        Some("cmd.exe")
    );
    assert_eq!(duplicate_command("cmd.exe", true), None, "a mux pane");
    assert_eq!(duplicate_command("  ", false), None);
}

/// A background tab's shell exiting must not move focus to a different
/// tab than the one the user was looking at.
#[test]
fn closing_a_lower_tab_slides_the_active_index_down() {
    // 4 tabs, looking at #2, tab #0 closes -> the same tab is now #1
    // and it is still the tab you see, so its search bar stays
    assert_eq!(active_after_remove(2, 0, 3), (1, false));
    // closing a higher tab leaves the index alone
    assert_eq!(active_after_remove(1, 3, 3), (1, false));
    // closing the active tab itself: clamp to the last remaining, and
    // the tab now shown is a different one (its search bar must go)
    assert_eq!(active_after_remove(2, 2, 2), (1, true));
    assert_eq!(active_after_remove(0, 0, 2), (0, true));
    assert_eq!(active_after_remove(5, 0, 0), (0, false));
}

/// Detaching a pane renumbers the source tab; focus follows the pane the
/// user was on, or the nearest survivor when that pane itself leaves.
#[test]
fn detaching_a_pane_keeps_focus_on_the_right_survivor() {
    // a focus past the removal slides down one
    assert_eq!(focused_after_remove(2, 0, 2), 1);
    // a focus before the removal stays put
    assert_eq!(focused_after_remove(0, 2, 2), 0);
    // the removed pane was focused: fall to the nearest survivor
    assert_eq!(focused_after_remove(1, 1, 2), 1);
    assert_eq!(focused_after_remove(2, 2, 2), 1);
    assert_eq!(focused_after_remove(0, 0, 2), 0);
    assert_eq!(focused_after_remove(0, 0, 0), 0);
}

/// The toast trigger is untrusted output: a program can ask for
/// attention in a loop, and one balloon per read chunk buries the
/// notification centre under text Bayan appears to have written.
#[test]
fn pty_toasts_are_rate_limited() {
    let gap = std::time::Duration::from_secs(5);
    let t0 = Instant::now();
    assert!(toast_due(None, t0, gap), "the first one always fires");
    assert!(
        !toast_due(Some(t0), t0, gap),
        "a second one in the same instant does not"
    );
    assert!(!toast_due(
        Some(t0),
        t0 + std::time::Duration::from_millis(4999),
        gap
    ));
    assert!(
        toast_due(Some(t0), t0 + gap, gap),
        "exactly at the gap it fires again"
    );
    assert!(toast_due(
        Some(t0),
        t0 + std::time::Duration::from_secs(60),
        gap
    ));
}

#[test]
fn step_point_walks_and_clamps() {
    let (cols, top, bottom) = (10, -100, 31);
    let p = Point::new(Line(0), Column(9));
    assert_eq!(
        step_point(p, cols, top, bottom, Direction::Right),
        Point::new(Line(1), Column(0))
    );
    let q = Point::new(Line(0), Column(0));
    assert_eq!(
        step_point(q, cols, top, bottom, Direction::Left),
        Point::new(Line(-1), Column(9))
    );
    // clamped at the extremes
    let end = Point::new(Line(bottom), Column(9));
    assert_eq!(step_point(end, cols, top, bottom, Direction::Right), end);
    let start = Point::new(Line(top), Column(0));
    assert_eq!(step_point(start, cols, top, bottom, Direction::Left), start);
}

use super::*;
use std::time::Duration;

pub(crate) fn bare() -> App {
    let mut app = App::new(test_proxy(), config::UserConfig::default(), None, None);
    app.startup_pending = false;
    app.next_id = 1;
    app.size = TermSize { cols: 40, rows: 12 };
    app
}

/// A paste that needs the confirm card has typed nothing yet, so the
/// second right-click takes the card down and opens the menu. A card
/// that no right-click raised stays, like under any other click.
#[test]
fn the_second_right_click_swaps_the_paste_card_for_the_menu() {
    let (mut app, id, _written) = host(true);
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w as f64, r.cell_h as f64)
    };
    app.cursor_pos = PhysicalPosition::new(cw * 10.5, ch * 5.5);
    let first = mouse::RightPaste {
        pane: id,
        text: None,
        card: true,
    };
    for (first, menu) in [(None, false), (Some(first), true)] {
        app.arm_pending_paste("one\ntwo".into(), None);
        app.right_paste = first;
        app.right_press(false);
        assert_eq!(app.pending_paste.is_none(), menu);
        assert_eq!(
            app.palette
                .as_ref()
                .is_some_and(|p| p.mode.menu_anchor().is_some()),
            menu
        );
    }
}

/// cmd, from the bytes it prints to the keys that go back: a command is
/// remembered at Enter, offered when the next one starts like it, and
/// sent only when it is taken.
#[test]
fn an_earlier_command_is_offered_and_taken() {
    let (mut app, _, written) = host(true);
    app.tabs[0].panes[0].session.set_shell_for_test("cmd.exe");
    let mut row = 0;
    let mut prompt = |app: &mut App, typed: &str| {
        let session = &app.tabs[0].panes[0].session;
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        row += 1;
        let screen = format!("\x1b[{row};1HC:\\>{typed}");
        parser.advance(&mut *session.test_term(), screen.as_bytes());
        session.test_meta().unproven_prompt = Some((row as u64 - 1, 4));
    };
    let look = |app: &mut App| {
        let pane = &mut app.tabs[0].panes[0];
        pane.session.fill_frame(&mut pane.frame, None);
        app.refresh_suggestions();
        app.tabs[0].panes[0].frame.ghost.clone()
    };
    let enter = |app: &App| {
        let session = &app.tabs[0].panes[0].session;
        let term = session.test_term();
        term::capture_command_core(&term, &mut session.test_meta());
    };
    prompt(&mut app, "git status --short");
    assert_eq!(look(&mut app), "", "nothing to go by yet");
    enter(&app);
    prompt(&mut app, "set TOKEN=1");
    enter(&app);
    prompt(&mut app, "git");
    assert_eq!(look(&mut app), " status --short");
    assert!(app.take_suggestion(false));
    assert_eq!(written.wait(), b" status");
    assert!(!app.take_suggestion(true), "one press, one answer");
    look(&mut app);
    assert!(app.take_suggestion(true));
    assert_eq!(written.wait(), b" status --short");

    assert!(app.open_command_history());
    let rows = app.palette_rows("");
    assert_eq!(rows.len(), 1, "the token is not in the list");
    app.palette = None;
    app.recall_command("git status --short");
    assert_eq!(written.wait(), b"\x7f\x7f\x7fgit status --short");

    app.config.command_suggestions = Some(false);
    assert_eq!(look(&mut app), "");
    assert!(!app.open_command_history());
    app.config.command_suggestions = None;
    app.elevated = true;
    assert_eq!(look(&mut app), "");
}

/// A tab pressed on the bar and let go at the edge of a pane of the tab
/// that was on screen: one tab is left, with both programs side by side.
#[test]
fn a_tab_let_go_at_a_panes_edge_joins_the_other_tab() {
    let start = || {
        let (mut app, first, _) = host(true);
        let (mut other, _, written) = host(false);
        let mut tab = other.tabs.remove(0);
        tab.panes[0].id = 7;
        app.tabs.push(tab);
        app.mru.touch(1);
        app.mru.touch(0);
        let under = app.tab_under_drag(1);
        assert_eq!(under, Some(0));
        app.switch_tab(1);
        app.tab_drag = Some(TabDrag {
            tab: 1,
            start: PhysicalPosition::new(4.0, -10.0),
            target: 1,
            engaged: false,
            under,
            dock: None,
        });
        (app, first, written)
    };
    let ids =
        |app: &App, ti: usize| -> Vec<u64> { app.tabs[ti].panes.iter().map(|p| p.id).collect() };
    let (mut app, first, written) = start();
    let (_, _, w, h) = app.content_rect().unwrap();
    let at = |x: f64, y: f64| PhysicalPosition::new(w as f64 * x, h as f64 * y);
    app.cursor_moved(at(0.9, 0.5));
    assert_eq!(app.active, 0, "the tab under the drag is on screen");
    let outline = |app: &App| app.renderer.as_ref().unwrap().pane_swap_rect;
    let shown = outline(&app);
    // past the outer edge is still that edge
    app.cursor_moved(at(1.2, 0.5));
    assert_eq!(outline(&app), shown);
    let drag = app.tab_drag.take().unwrap();
    assert!(app.dock_tab(drag.tab, drag.under.unwrap(), drag.dock.unwrap()));
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(ids(&app, 0), [first, 7]);
    assert_eq!((app.active, app.tabs[0].focused), (0, 1));
    let rects = app.pane_rects();
    assert!(rects[0].0 < rects[1].0, "{rects:?}");
    assert_eq!(shown, Some(rects[1]), "it lands where the outline was");
    assert!(app.renderer.as_ref().unwrap().pane_swap_rect.is_none());
    app.tabs[0].panes[1].session.write(b"still here");
    assert_eq!(written.wait(), b"still here");

    // the middle docks nowhere, and the bar brings the tab back
    let (mut app, ..) = start();
    app.cursor_moved(at(0.5, 0.5));
    assert_eq!(app.tab_drag.unwrap().dock, None);
    app.cursor_moved(PhysicalPosition::new(4.0, -10.0));
    assert_eq!(app.active, 1);
    assert!(app.tab_drag.unwrap().engaged);
    assert_eq!(app.tabs.len(), 2);

    // a click that slips a little below the bar is still a click
    let (mut app, ..) = start();
    app.cursor_moved(PhysicalPosition::new(4.0, 2.0));
    assert_eq!(app.active, 1);
    assert!(!app.tab_drag.unwrap().engaged);

    // a drag cut short, by the keyboard too, leaves the pressed tab
    for cut in [App::abandon_mouse, |app: &mut App| {
        app.move_active_tab(true)
    }] {
        let (mut app, ..) = start();
        app.cursor_moved(at(0.9, 0.5));
        let pressed = app.tabs[1].panes[0].id;
        cut(&mut app);
        assert!(app.tab_drag.is_none());
        assert_eq!(app.tabs[app.active].panes[0].id, pressed);
    }

    // a zoomed pane hides the place a tab would take
    let (mut app, ..) = start();
    app.tabs[0].zoomed = true;
    app.cursor_moved(at(0.9, 0.5));
    assert_eq!(app.tab_drag.unwrap().dock, None);
    assert_eq!(outline(&app), None);
}

/// cmd, from the bytes of its prompt: Tab writes, lists, or stays cmd's,
/// and only at a prompt that reported its folder.
#[test]
fn tab_completes_a_command_at_cmds_own_prompt() {
    let (mut app, _, written) = host(true);
    app.tabs[0].panes[0].session.set_shell_for_test("cmd.exe");
    let mut row = 0;
    let mut prompt = |app: &mut App, typed: &str, folder: Option<&str>| {
        let session = &app.tabs[0].panes[0].session;
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        row += 1;
        let screen = format!("\x1b[{row};1HC:\\>{typed}");
        parser.advance(&mut *session.test_term(), screen.as_bytes());
        let mut meta = session.test_meta();
        meta.unproven_prompt = Some((row as u64 - 1, 4));
        meta.prompt_cwd = folder.map(|f| (row as u64, f.to_string()));
        drop(meta);
        let long_ago = Instant::now() - NO_ECHO;
        app.tabs[0].panes[0].session.wrote_at = long_ago;
    };
    let here = Some("C:\\");
    prompt(&mut app, "git swi", here);
    assert!(app.complete_command());
    assert_eq!(written.wait(), b"tch ");

    prompt(&mut app, "git sta", here);
    assert!(app.complete_command());
    let rows = app.palette_rows("");
    assert_eq!(rows.len(), 2);
    assert!(rows[1].0 == PaletteRow::Recall("git status ".into()));
    assert_eq!(rows[1].1, "status");
    app.palette = None;

    prompt(&mut app, "git switch f", here);
    let answer = |typed: &str, names: &[&str]| git_refs::Reply::Names {
        pane: app.tabs[0].panes[0].id,
        typed: typed.into(),
        names: names.iter().map(|n| n.to_string()).collect(),
    };
    let late = answer("git switch ", &["main"]);
    let found = answer("git switch f", &["fix/one", "main"]);
    let again = answer("git switch f", &["fix/one", "main"]);
    let none = answer("git switch f", &["main"]);
    assert!(app.complete_command());
    app.git_answered(late);
    assert!(app.complete_command(), "a second Tab waits with the first");
    app.git_answered(found);
    assert_eq!(written.wait(), b"ix/one ", "the late answer wrote nothing");
    app.git_answered(again);
    prompt(&mut app, "git switch f", here);
    assert!(app.complete_command());
    app.git_answered(none);
    assert_eq!(written.wait(), b"\t", "the second answer wrote nothing");

    // keys on their way: the line on screen is an old one
    prompt(&mut app, "git sw", here);
    let sent = Instant::now();
    app.tabs[0].panes[0].session.wrote_at = sent;
    assert!(app.complete_command());
    assert_eq!(app.step_tab(sent), Some(sent + NO_ECHO));
    app.tabs[0].panes[0].last_output = Some(sent + ECHO / 2);
    assert_eq!(app.step_tab(sent + ECHO / 2), Some(sent + ECHO));
    prompt(&mut app, "git swi", here);
    app.tabs[0].panes[0].session.wrote_at = sent;
    assert_eq!(app.step_tab(sent + ECHO), None);
    assert_eq!(written.wait(), b"tch ");

    // a key right after a Tab that waits: cmd gets both, in order
    prompt(&mut app, "cd Doc", here);
    app.tabs[0].panes[0].session.wrote_at = Instant::now();
    assert!(app.complete_command());
    app.send_held_tab();
    assert_eq!(written.wait(), b"\t");
    assert!(app.tab_wait.is_none());
    app.send_held_tab(); // and only once

    let names: Vec<String> = (0..MAX_NAMES + 5).map(|n| format!("v{n}")).collect();
    let list = complete::step("v", names.iter().map(String::as_str));
    assert!(app.complete_with("git checkout v", list));
    let rows = app.palette_rows("");
    assert_eq!(rows.len(), MAX_NAMES + 1);
    assert_eq!(rows[MAX_NAMES].1, "… +5");
    app.palette = None;

    prompt(&mut app, "cd pro", here);
    assert!(!app.complete_command());
    prompt(&mut app, "git swi", None);
    assert!(!app.complete_command(), "an ssh's prompt is not cmd's");
    prompt(&mut app, "git swi", here);
    app.config.tab_completion = Some(false);
    assert!(!app.complete_command());
    app.config.tab_completion = None;
    app.elevated = true;
    assert!(!app.complete_command());
}

#[test]
fn the_palette_saves_and_removes_an_alias() {
    let mut list = aliases::Aliases::new();
    let set = |n: &str, v: &str| PaletteRow::SetAlias(n.into(), v.into());
    assert!(alias_rows(&list, "git").is_empty());
    let rows = alias_rows(&list, "alias gs=git status");
    assert!(rows[0].0 == set("gs", "git status"));
    assert!(
        alias_rows(&list, "alias gs=").is_empty(),
        "nothing to remove"
    );
    list.insert("gs".into(), "git status".into());
    assert!(alias_rows(&list, "alias gs=")[0].0 == set("gs", ""));
    assert_eq!(alias_rows(&list, "alias")[0].1, "alias gs=git status");
}

/// Right-click on a marked word, pick a suggestion: the caret walks to
/// the word, the letters go, the new ones come, and it walks back.
#[test]
fn a_suggestion_replaces_the_word_that_was_clicked() {
    lang::set(lang::Lang::En);
    let (mut app, id, written) = host(true);
    let show = |app: &App, text: &str, col: usize| {
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        let rule = "─".repeat(40);
        let screen = format!("\x1b[H❯\u{a0}{text}\r\n{rule}\x1b[1;{}H", col + 1);
        let session = &app.tabs[0].panes[0].session;
        parser.advance(&mut *session.test_term(), screen.as_bytes());
        session.test_meta().running_cmd = "claude".into();
    };
    show(&app, "fix teh bug", 13);
    let pane = &mut app.tabs[0].panes[0];
    pane.session.fill_frame(&mut pane.frame, None);
    let (jobs, _asked) = std::sync::mpsc::channel();
    app.speller.marks(&pane.frame, || jobs);
    app.speller.answered("teh".into(), Some(vec!["the".into()]));
    pane.frame.spell = app.speller.marks(&pane.frame, || unreachable!());

    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w as f64, r.cell_h as f64)
    };
    app.menu_word = app.misspelled_at(PhysicalPosition::new(cw * 2.5, ch * 0.5));
    assert!(app.menu_word.is_none(), "`fix` is right");
    app.menu_word = app.misspelled_at(PhysicalPosition::new(cw * 7.5, ch * 0.5));
    let rows = app.context_rows();
    assert!(rows[0] == (PaletteRow::SpellFix("the".into()), "the".into()));
    assert_eq!(rows[1].1, "Add to dictionary");

    let (pane, word) = app.menu_word.take().unwrap();
    assert_eq!(pane, id);
    let t0 = Instant::now();
    app.spell_fix = Some(spell::Fix::new(pane, word, "the".into(), t0));
    let expect = |app: &mut App, keys: &[u8]| {
        let due = app.spell_fix.as_ref().unwrap().due();
        app.step_spell_fix(due);
        assert_eq!(written.wait(), keys);
    };
    expect(&mut app, &b"\x1b[D".repeat(4));
    show(&app, "fix teh bug", 9);
    expect(&mut app, b"\x7f\x7f\x7f");
    expect(&mut app, b"the");
    expect(&mut app, &b"\x1b[C".repeat(4));
    assert!(app.spell_fix.is_none());
}

/// The process is most of a blink period old when the first prompt can be
/// drawn. Its cursor has to start "on", not wherever the clock got to.
#[test]
fn the_first_output_shows_the_cursor_at_once() {
    let mut app = bare();
    app.focused = true;
    app.last_input = Instant::now()
        .checked_sub(Duration::from_millis(BLINK_MS as u64 + 200))
        .unwrap();
    assert!(!app.cursor_blink_state().0, "the off half, before the fix");
    app.wakeup(0);
    assert!(app.cursor_blink_state().0);
    // later output does not hold the cursor on
    app.last_input = Instant::now()
        .checked_sub(Duration::from_millis(BLINK_MS as u64 + 200))
        .unwrap();
    app.wakeup(0);
    assert!(!app.cursor_blink_state().0);
}

fn host(draw: bool) -> (App, u64, term::HeadlessWrite) {
    let mut app = bare();
    if draw {
        app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
    }
    let (cw, ch) = app
        .renderer
        .as_ref()
        .map(|r| (r.cell_w, r.cell_h))
        .unwrap_or((8.0, 16.0));
    let cols = 40usize;
    let rows = 12usize;
    app.test_content = Some((
        0,
        0,
        (cw * cols as f32).ceil() as i32,
        (ch * rows as f32).ceil() as i32,
    ));
    let (session, written) = term::Session::headless(TermSize { cols, rows }, app.proxy.clone(), 0);
    app.tabs.push(Tab {
        panes: vec![Pane::new(0, session, "")],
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
    (app, 0, written)
}

fn feed(app: &App, bytes: &[u8]) {
    let mut t = app.tabs[0].panes[0].session.test_term();
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    parser.advance(&mut *t, bytes);
}

fn display_offset(app: &App) -> usize {
    app.tabs[0].panes[0].session.scroll_facts().offset as usize
}

/// The real wheel-during-drag path: a held local selection, a wheel
/// scroll, and `reextend_selection_after_scroll` must keep the anchor
/// fixed and move the endpoint onto the pointer's cell in the NEW
/// viewport (here, a history line). Drives the actual App hook with a
/// renderer and pane geometry, not just the session primitives.
#[test]
fn wheel_scroll_during_a_held_drag_extends_the_selection_into_history() {
    use alacritty_terminal::index::{Line, Side};
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for i in 0..40 {
        feed(&app, format!("line {i}\r\n").as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    // press at viewport row 5, column 3: a local Simple drag
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    app.tabs[0].panes[0]
        .session
        .extend_selection_drag(5, 6, Side::Left, None);
    // wheel up three lines while the button is held
    app.tabs[0].panes[0].session.scroll_display_by(3);
    assert_eq!(display_offset(&app), 3);
    // the pointer now rests on viewport row 2 of the scrolled view
    app.cursor_pos = PhysicalPosition::new((cw / 2.0) as f64, (2.0 * ch + ch / 2.0) as f64);
    app.reextend_selection_after_scroll(id);
    let sel = app.tabs[0].panes[0]
        .session
        .selection()
        .expect("the selection survives the wheel scroll");
    let t = app.tabs[0].panes[0].session.test_term();
    let range = sel.to_range(&t).expect("a multi-line range");
    assert_eq!(
        range.start.line,
        Line(-1),
        "the endpoint reached into history"
    );
    assert_eq!(range.end.line, Line(5), "the anchor stayed fixed");
}

#[test]
fn a_drag_into_the_padding_takes_the_whole_right_to_left_line() {
    use alacritty_terminal::selection::SelectionType;
    for text in ["שלום עולם", "مرحبا بالعالم"] {
        let (mut app, id, _) = host(true);
        feed(&app, text.as_bytes());
        selection_quads(&mut app); // lays the row out
        let rect = app.pane_rects()[0];
        let y = f64::from(rect.1) + 3.0;
        let left = PhysicalPosition::new(f64::from(rect.0) + 1.0, y);
        let (_, row, col, side) = app.pane_cell_at(left).unwrap();
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, row, col, side);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, side));
        app.extend_selection(PhysicalPosition::new(f64::from(rect.0 + rect.2) + 5.0, y));
        let pane = &app.tabs[0].panes[0];
        let native = pane.session.selection().expect(text);
        let t = pane.session.test_term();
        let range = native.to_range(&t).expect(text);
        assert_eq!(range.start.column.0, 0, "{text}");
        assert!(range.end.column.0 + 1 >= text.chars().count(), "{text}");
    }
}

/// Draw one frame the way `redraw` does (fill_frame -> begin_frame ->
/// draw_pane_with_selection) and report the selection-coloured vertex
/// count, whether a visual snapshot validated, and whether the frame
/// carried a native range. Diagnostic for the drag/wheel flicker.
fn selection_quads(app: &mut App) -> (usize, bool, bool) {
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let rect = app.pane_rects()[0];
    let sub = app.smooth.get(&0).map(|s| s.subline).unwrap_or(0.0);
    let scroll_px = scroll::offset_px(sub, ch);
    let pane = &mut app.tabs[0].panes[0];
    pane.session.fill_frame(
        &mut pane.frame,
        Some((cw.round().max(1.0) as u32, ch.round().max(1.0) as u32)),
    );
    let rows = pane.frame.rows;
    let has_range = pane.frame.selection_range.is_some();
    let line_dir = vec![bidi_ctl::ParagraphDir::Default; rows];
    let view = render::PaneView {
        rect,
        focused: true,
        cursor: config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        bidi_mode: bidi_ctl::BidiReorder::Full,
        line_dir: &line_dir,
        search_match: None,
        search_all: &[],
        marks: &pane.frame.marks,
        link_hover: None,
        link_tip: None,
        scroll_px,
        peek_dir: bidi_ctl::ParagraphDir::Default,
    };
    let visual = pane.visual_selection(pane.frame.selection.as_ref());
    let has_visual = visual.is_some();
    let r = app.renderer.as_mut().unwrap();
    r.begin_frame();
    let mut out = Vec::new();
    r.draw_pane_with_selection(&mut out, &view, &pane.frame, visual);
    let want = [80.0 / 255.0, 140.0 / 255.0, 1.0, 90.0 / 255.0];
    (
        out.iter().filter(|v| v.color == want).count(),
        has_visual,
        has_range,
    )
}

#[test]
fn drag_and_wheel_frames_keep_selection_quads() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for i in 0..40 {
        feed(&app, format!("line {i}\r\n").as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    // press at viewport row 5, column 3: a local Simple drag
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    let q0 = selection_quads(&mut app);
    // plain drag, no wheel: two moves, a frame each
    app.cursor_pos = pos(7.0, 10.0);
    app.cursor_moved(app.cursor_pos);
    let q1 = selection_quads(&mut app);
    app.cursor_pos = pos(8.0, 2.0);
    app.cursor_moved(app.cursor_pos);
    let q2 = selection_quads(&mut app);
    eprintln!("plain drag (quads, visual, range): {q0:?} {q1:?} {q2:?}");
    assert!(q1.0 > 0 && q2.0 > 0, "plain drag must draw selection");
    // wheel up three lines while the button is held (smooth default on)
    app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 3.0));
    let mut frames = vec![selection_quads(&mut app)];
    for _ in 0..100 {
        if app.tick_smooth_scroll().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(9));
        frames.push(selection_quads(&mut app));
    }
    eprintln!("wheel frames: {frames:?} offset={}", display_offset(&app));
    // the pointer moves again after the scroll settled
    app.cursor_pos = pos(4.0, 6.0);
    app.cursor_moved(app.cursor_pos);
    let q3 = selection_quads(&mut app);
    eprintln!("post-wheel move: {q3:?}");
    assert!(
        frames.iter().all(|f| f.0 > 0),
        "wheel frames lost the selection: {frames:?}"
    );
    assert_no_collapse_and_regrow(&frames);
    assert!(q3.0 > 0, "post-wheel drag lost the selection");
    // the anchor stayed fixed in history; the endpoint reached the
    // pointer's content line at the settled offset
    let sel = app.tabs[0].panes[0]
        .session
        .selection()
        .expect("the selection survives the wheel");
    let t = app.tabs[0].panes[0].session.test_term();
    let range = sel.to_range(&t).expect("a multi-line range");
    assert_eq!(range.end.line, alacritty_terminal::index::Line(5));
    assert!(range.start.line < alacritty_terminal::index::Line(0));
}

/// The kept command line, from Enter at cmd's prompt to a click on it.
#[test]
fn a_click_on_the_kept_command_goes_back_to_it() {
    let (mut app, _, _) = host(true);
    let prompt = br"C:\src>";
    feed(&app, prompt);
    feed(&app, b"cargo build");
    {
        let session = &app.tabs[0].panes[0].session;
        let term = session.test_term();
        // where cmd's own mark says input begins
        session.test_meta().unproven_prompt = Some((0, prompt.len()));
        term::capture_command_core(&term, &mut session.test_meta());
    }
    feed(&app, b"\r\n");
    for i in 0..60 {
        feed(
            &app,
            format!("   Compiling crate-{i} v1.0.{i}\r\n").as_bytes(),
        );
    }
    feed(&app, prompt);
    let first_row = PhysicalPosition::new(30.0, 4.0);
    let _ = selection_quads(&mut app);
    assert_eq!(app.sticky_at(first_row), None, "the live screen is whole");

    app.tabs[0].panes[0].session.scroll_display_by(20);
    let _ = selection_quads(&mut app);
    let kept = app.sticky_at(first_row);
    assert_eq!(kept, Some((0, 0)));
    assert_eq!(app.sticky_at(PhysicalPosition::new(30.0, 60.0)), None);
    app.mouse.selecting = true;
    assert_eq!(app.sticky_at(first_row), None, "a drag needs every row");
    app.mouse.selecting = false;
    app.config.sticky_command = Some(false);
    assert_eq!(app.sticky_at(first_row), None);
    app.config.sticky_command = None;

    app.back_to_command(0, 0);
    let _ = selection_quads(&mut app);
    assert_eq!(app.sticky_at(first_row), None, "the command is in view");
    let session = &app.tabs[0].panes[0].session;
    let term = session.test_term();
    assert_eq!(term.grid().display_offset(), term.grid().history_size());
}

#[test]
fn hints_label_links_first_and_everything_worth_copying() {
    let (mut app, _, _) = host(true);
    feed(
        &app,
        b"2a2d6a6 fix src/pick.rs\r\nsee https://a.example/x\r\n",
    );
    app.arm_hints();
    let hints = app.hints.as_ref().expect("armed");
    let seen: Vec<_> = hints
        .chips
        .iter()
        .map(|c| {
            (
                c.label.as_str(),
                c.pick.text.as_str(),
                c.pick.link.is_some(),
            )
        })
        .collect();
    assert_eq!(seen[0], ("a", "https://a.example/x", true));
    assert!(seen.contains(&("b", "2a2d6a6", false)), "{seen:?}");
    assert!(seen.iter().any(|(_, text, _)| *text == "src/pick.rs"));
}

/// The flicker signature: the highlight blinks to near-nothing mid-ease
/// and then grows back. Once a frame drops below 50 quads, no later frame
/// may exceed 100 — the selection may shrink once to its final shape,
/// but it must not collapse and regrow.
fn assert_no_collapse_and_regrow(frames: &[(usize, bool, bool)]) {
    let mut dipped = false;
    for &(q, _, _) in frames {
        if q < 50 {
            dipped = true;
        } else if dipped {
            assert!(
                q <= 100,
                "selection collapsed and regrew (flicker): {frames:?}"
            );
        }
    }
}

/// One notch with the pointer below the anchor: the selection takes its
/// final shape in a single discrete step and stays stable through the
/// ease — no animated collapse through the anchor line.
#[test]
fn one_notch_below_the_anchor_does_not_animate_a_collapse() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for i in 0..40 {
        feed(&app, format!("line {i}\r\n").as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    selection_quads(&mut app);
    app.cursor_pos = pos(8.0, 2.0);
    app.cursor_moved(app.cursor_pos);
    let before = selection_quads(&mut app);
    assert!(before.0 > 100);
    // one notch = three lines: the settle offset carries the pointer's
    // content line onto the anchor's line
    app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 1.0));
    let mut frames = vec![selection_quads(&mut app)];
    for _ in 0..100 {
        if app.tick_smooth_scroll().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(9));
        frames.push(selection_quads(&mut app));
    }
    eprintln!("one-notch frames: {frames:?}");
    assert_no_collapse_and_regrow(&frames);
    let sel = app.tabs[0].panes[0]
        .session
        .selection()
        .expect("the selection survives");
    let t = app.tabs[0].panes[0].session.test_term();
    let range = sel.to_range(&t).expect("a range");
    assert_eq!(
        range.end.line,
        alacritty_terminal::index::Line(5),
        "the anchor stayed fixed"
    );
}

/// The last ticks of a notch, frozen: the viewport already shows the line
/// below the target, and rounding leaves the sum a hair under three. The
/// endpoint stays on the settle line instead of the line under the
/// pointer in this one frame.
#[test]
fn the_end_of_a_notch_keeps_the_endpoint_on_the_settle_line() {
    use alacritty_terminal::index::{Line, Side};
    use alacritty_terminal::selection::SelectionType;
    for (subline, pending) in [(0.25, 0.75), (0.25, 0.749_999_8), (0.25, 1.0)] {
        let (mut app, id, _) = host(true);
        for i in 0..40 {
            feed(&app, format!("line {i}\r\n").as_bytes());
        }
        let (cw, ch) = {
            let r = app.renderer.as_ref().unwrap();
            (r.cell_w as f64, r.cell_h as f64)
        };
        let anchor =
            app.tabs[0].panes[0]
                .session
                .start_selection(SelectionType::Simple, 5, 3, Side::Left);
        app.mouse.selecting = true;
        app.sel_pane = Some(id);
        app.drag_anchor = Some((anchor, Side::Left));
        app.tabs[0].panes[0].session.scroll_display_by(2);
        let mut state = scroll::PaneScroll::with_subline(subline);
        state.pending = pending;
        app.smooth.insert(id, state);
        // Low in row 8: this frame's hit is line 6, the settled one 5.
        app.cursor_pos = PhysicalPosition::new(6.5 * cw, 8.5 * ch);
        app.reextend_selection_after_scroll(id);
        let sel = app.tabs[0].panes[0].session.selection().unwrap();
        let t = app.tabs[0].panes[0].session.test_term();
        let range = sel.to_range(&t).expect("a range");
        assert_eq!(
            (range.start.line, range.end.line),
            (Line(5), Line(5)),
            "subline {subline}, pending {pending}"
        );
    }
}

/// Decisive experiment: wheel scroll WITHOUT reextend (the pre-M41
/// content-anchored behavior) vs WITH it. Draws a frame after each step.
#[test]
fn wheel_without_reextend_keeps_the_content_anchored_selection() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for i in 0..40 {
        feed(&app, format!("line {i}\r\n").as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    app.cursor_pos = pos(8.0, 2.0);
    app.cursor_moved(app.cursor_pos);
    let before = selection_quads(&mut app);
    // scroll the session directly: no reextend hook runs
    app.tabs[0].panes[0].session.scroll_display_by(3);
    let after_scroll = selection_quads(&mut app);
    // a real mouse move afterwards re-maps the endpoint through the new offset
    app.cursor_pos = pos(6.0, 6.0);
    app.cursor_moved(app.cursor_pos);
    let after_move = selection_quads(&mut app);
    eprintln!(
        "no-reextend: before={before:?} after_scroll={after_scroll:?} after_move={after_move:?}"
    );
    assert!(
        after_scroll.0 > 0,
        "content-anchored selection must survive the wheel"
    );
    assert!(after_move.0 > 0, "the drag must stay alive after the wheel");
}

#[test]
fn arabic_drag_and_wheel_frames_keep_selection_quads() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for _ in 0..40 {
        feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    let q0 = selection_quads(&mut app);
    app.cursor_pos = pos(7.0, 10.0);
    app.cursor_moved(app.cursor_pos);
    let q1 = selection_quads(&mut app);
    app.cursor_pos = pos(8.0, 2.0);
    app.cursor_moved(app.cursor_pos);
    let q2 = selection_quads(&mut app);
    eprintln!("arabic plain drag: {q0:?} {q1:?} {q2:?}");
    app.mouse_wheel(winit::event::MouseScrollDelta::LineDelta(0.0, 1.0));
    let mut frames = vec![selection_quads(&mut app)];
    for _ in 0..100 {
        if app.tick_smooth_scroll().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(9));
        frames.push(selection_quads(&mut app));
    }
    eprintln!(
        "arabic wheel frames: {frames:?} offset={}",
        display_offset(&app)
    );
    app.cursor_pos = pos(4.0, 6.0);
    app.cursor_moved(app.cursor_pos);
    let q3 = selection_quads(&mut app);
    eprintln!("arabic post-wheel move: {q3:?}");
    assert!(
        q1.0 > 0 && q2.0 > 0,
        "arabic plain drag must draw selection"
    );
    assert!(
        frames.iter().all(|f| f.0 > 0),
        "arabic wheel frames lost the selection: {frames:?}"
    );
    assert_no_collapse_and_regrow(&frames);
    assert!(q3.0 > 0, "arabic post-wheel drag lost the selection");
}

/// Compare the x-extent of selection quads drawn through the visual
/// snapshot vs the native-range fallback on the SAME shaped frame.
/// On RTL rows the fallback must not land on the wrong side of the pane.
#[test]
fn arabic_fallback_quads_match_the_visual_positions() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for _ in 0..40 {
        feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    // a frame must exist before the drag maps can resolve
    selection_quads(&mut app);
    app.cursor_pos = pos(7.0, 10.0);
    app.cursor_moved(app.cursor_pos);
    // draw once so the frame maps exist, then capture the same frame twice
    selection_quads(&mut app);
    let rect = app.pane_rects()[0];
    let pane = &mut app.tabs[0].panes[0];
    pane.session
        .fill_frame(&mut pane.frame, Some((cw as u32, ch as u32)));
    let rows = pane.frame.rows;
    let line_dir = vec![bidi_ctl::ParagraphDir::Default; rows];
    let view = render::PaneView {
        rect,
        focused: true,
        cursor: config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        bidi_mode: bidi_ctl::BidiReorder::Full,
        line_dir: &line_dir,
        search_match: None,
        search_all: &[],
        marks: &pane.frame.marks,
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: bidi_ctl::ParagraphDir::Default,
    };
    let want = [80.0 / 255.0, 140.0 / 255.0, 1.0, 90.0 / 255.0];
    let x_extent = |out: &[gpu::Vertex]| -> (f32, f32) {
        let xs: Vec<f32> = out
            .iter()
            .filter(|v| v.color == want)
            .map(|v| v.pos[0])
            .collect();
        (
            xs.iter().cloned().fold(f32::INFINITY, f32::min),
            xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
        )
    };
    let visual = pane.visual_selection(pane.frame.selection.as_ref());
    assert!(visual.is_some(), "the shaped drag must have a visual range");
    let r = app.renderer.as_mut().unwrap();
    r.begin_frame();
    let mut with_visual = Vec::new();
    r.draw_pane_with_selection(&mut with_visual, &view, &pane.frame, visual);
    r.begin_frame();
    let mut fallback = Vec::new();
    r.draw_pane_with_selection(&mut fallback, &view, &pane.frame, None);
    let (vmin, vmax) = x_extent(&with_visual);
    let (fmin, fmax) = x_extent(&fallback);
    eprintln!(
        "visual x=[{vmin},{vmax}] fallback x=[{fmin},{fmax}] pane_w={}",
        rect.2
    );
    assert!(
        (vmin - fmin).abs() < cw && (vmax - fmax).abs() < cw,
        "fallback highlight is misplaced on the RTL row: visual=[{vmin},{vmax}] fallback=[{fmin},{fmax}]"
    );
}

/// The owner's live config: Cascadia Code NF at 16pt (Arabic rides the
/// bundled fallback). Same sweep, their font.
#[test]
fn arabic_drag_sweep_with_the_owner_font() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    app.config.font_family = Some("Cascadia Code NF".into());
    app.config.font_size = Some(16.0);
    app.renderer = Some(render::Renderer::new(1.0, &app.config, 0.0));
    for _ in 0..40 {
        feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes());
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(5.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 5, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    selection_quads(&mut app);
    let mut failures = Vec::new();
    for row in 0..12 {
        for col in [0.5, 3.0, 10.0, 20.0, 35.0, 39.5] {
            app.cursor_pos = pos(row as f64, col);
            app.cursor_moved(app.cursor_pos);
            let (q, visual, range) = selection_quads(&mut app);
            // the native-range fallback is legitimate (grid rows, or a
            // mapping the frame cannot resolve); what must never happen
            // is a frame with no selection at all
            if q == 0 {
                failures.push((row, col, q, visual, range));
            }
        }
    }
    eprintln!("owner-font failures: {failures:?}");
    assert!(failures.is_empty(), "selection vanished at {failures:?}");
}

/// Sweep the pointer over mixed Arabic/ASCII/blank content during a held
/// drag; report every frame where the visual path failed or no selection
/// quad was drawn, and the x-extent of the quads (visual vs fallback).
#[test]
fn arabic_drag_sweep_reports_visual_failures() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    for i in 0..12 {
        match i % 3 {
            0 => feed(&app, "مرحبا بالعالم هذا نص عربي\r\n".as_bytes()),
            1 => feed(&app, "\r\n".as_bytes()),
            _ => feed(&app, format!("ascii line {i}\r\n").as_bytes()),
        }
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(0.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 0, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    selection_quads(&mut app);
    let mut failures = Vec::new();
    for row in 0..12 {
        for col in [0.5, 3.0, 10.0, 20.0, 35.0, 39.5] {
            app.cursor_pos = pos(row as f64, col);
            app.cursor_moved(app.cursor_pos);
            let (q, visual, range) = selection_quads(&mut app);
            // endpoint == anchor is an empty selection by design; every
            // other cell must draw, through the visual range or the
            // native fallback
            if q == 0 && !(row == 0 && col == 3.0) {
                failures.push((row, col, q, visual, range));
            }
        }
    }
    eprintln!("mixed-content failures (row, col, quads, visual, range): {failures:?}");
    assert!(failures.is_empty(), "selection vanished at {failures:?}");
}

#[test]
fn wrapped_prose_drag_keeps_selection_quads() {
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::SelectionType;
    let (mut app, id, _) = host(true);
    // long lines that wrap: presentation reflow owns these rows
    for i in 0..12 {
        feed(
            &app,
            format!("paragraph {i} with enough words to wrap across the forty column grid several times over\r\n").as_bytes(),
        );
    }
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    let pos = |row: f64, col: f64| {
        PhysicalPosition::new(
            col * cw as f64 + cw as f64 / 2.0,
            row * ch as f64 + ch as f64 / 2.0,
        )
    };
    app.cursor_pos = pos(2.0, 3.0);
    let anchor =
        app.tabs[0].panes[0]
            .session
            .start_selection(SelectionType::Simple, 2, 3, Side::Left);
    app.mouse.selecting = true;
    app.sel_pane = Some(id);
    app.drag_anchor = Some((anchor, Side::Left));
    let q0 = selection_quads(&mut app);
    app.cursor_pos = pos(6.0, 10.0);
    app.cursor_moved(app.cursor_pos);
    let q1 = selection_quads(&mut app);
    app.cursor_pos = pos(9.0, 2.0);
    app.cursor_moved(app.cursor_pos);
    let q2 = selection_quads(&mut app);
    eprintln!("wrapped prose drag: {q0:?} {q1:?} {q2:?}");
    assert!(
        q1.0 > 0 && q2.0 > 0,
        "wrapped prose drag must draw selection"
    );
}

fn stale_fraction(app: &mut App, id: u64) {
    let mut st = scroll::PaneScroll::with_subline(0.4);
    let then = Instant::now()
        .checked_sub(Duration::from_millis(1_000))
        .unwrap_or_else(Instant::now);
    st.note_motion(then);
    app.smooth.insert(id, st);
}

fn fill_history(app: &App) {
    feed(app, "x\r\n".repeat(40).as_bytes());
}

#[test]
fn new_output_at_the_bottom_clears_the_offset() {
    let (mut app, id, _) = host(false);
    stale_fraction(&mut app, id);
    app.wakeup(id);
    assert!(
        app.smooth.is_empty(),
        "a stale fraction at the bottom must go on output"
    );
}

#[test]
fn new_output_while_scrolled_up_keeps_the_offset() {
    let (mut app, id, _) = host(false);
    fill_history(&app);
    app.tabs[0].panes[0].session.scroll_display_by(3);
    assert!(display_offset(&app) > 0);
    stale_fraction(&mut app, id);
    app.wakeup(id);
    let sub = app.smooth.get(&id).map(|s| s.subline).unwrap_or(0.0);
    assert!((sub - 0.4).abs() < 0.001, "scrolled-up offset was {sub}");
}

#[test]
fn a_password_prompt_locks_the_tab_and_suspends_broadcast() {
    let (mut app, id, _) = host(false);
    // a second pane so broadcast has somewhere to leak
    let (session2, _) =
        term::Session::headless(TermSize { cols: 40, rows: 12 }, app.proxy.clone(), 1);
    app.tabs[0].panes.push(Pane::new(1, session2, ""));
    app.tabs[0].broadcast = true;
    assert_eq!(app.broadcast_targets(), vec![1]);

    feed(&app, b"user@host's password: ");
    app.wakeup(id);
    assert!(app.tabs[0].panes[0].pass_lock);
    assert!(app.tabs[0].label().starts_with("🔒 "));
    assert!(
        app.broadcast_targets().is_empty(),
        "a secret must not broadcast"
    );

    // Enter through the real key path submits and unlocks at once
    let enter = Key::Named(NamedKey::Enter);
    app.type_key(
        keyroute::RoutedKey {
            logical: &enter,
            unmod: &enter,
            physical: winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Enter),
            location: winit::keyboard::KeyLocation::Standard,
            text: None,
            repeat: false,
        },
        Instant::now(),
    );
    assert!(!app.tabs[0].panes[0].pass_lock);

    // a refused password re-prompts and re-arms
    feed(&app, b"\r\nSorry, try again.\r\nuser@host's password: ");
    app.wakeup(id);
    assert!(app.tabs[0].panes[0].pass_lock);
    // ordinary output clears it and broadcast resumes
    feed(&app, b"\r\nPS C:\\> ");
    app.wakeup(id);
    assert!(!app.tabs[0].panes[0].pass_lock);
    assert_eq!(app.broadcast_targets(), vec![1]);
}

#[test]
fn an_alt_screen_line_is_not_a_password_prompt() {
    let (mut app, id, _) = host(false);
    feed(&app, b"\x1b[?1049hpassword: ");
    app.wakeup(id);
    assert!(!app.tabs[0].panes[0].pass_lock);
}

#[test]
fn a_dropped_pane_asks_when_it_is_in_front_and_nothing_else_is_up() {
    let (mut app, id, _) = host(false);
    app.raise_waiting_reconnect();
    assert!(app.pending_paste.is_none(), "a live pane asks nothing");
    app.tabs[0].panes[0].ended = Some(Ended::Reconnect);
    app.cockpit = true;
    app.raise_waiting_reconnect();
    assert!(app.pending_paste.is_none(), "another overlay is up");
    app.cockpit = false;
    app.raise_waiting_reconnect();
    let card = app.pending_paste.as_ref().expect("the card is up");
    assert_eq!((card.kind, card.pane), (PendingKind::Reconnect, Some(id)));
}

#[test]
fn entering_the_alt_screen_clears_a_resting_offset() {
    let (mut app, id, _) = host(false);
    // A live notch would survive output. Only the alt transition drops it.
    app.smooth_scroll_pane(id, 3.0, false);
    app.wakeup(id);
    assert!(app.smooth.contains_key(&id), "output ate a live notch");
    feed(&app, b"\x1b[?1049h");
    app.wakeup(id);
    assert!(
        app.smooth.is_empty(),
        "entering the alt screen left the offset"
    );
}

#[test]
fn leaving_the_alt_screen_clears_a_resting_offset() {
    let (mut app, id, _) = host(false);
    feed(&app, b"\x1b[?1049h");
    app.wakeup(id);
    app.smooth_scroll_pane(id, 3.0, false);
    app.wakeup(id);
    assert!(app.smooth.contains_key(&id));
    feed(&app, b"\x1b[?1049l");
    app.wakeup(id);
    assert!(
        app.smooth.is_empty(),
        "leaving the alt screen left the offset"
    );
}

#[test]
fn resize_clears_the_offset() {
    let mut app = bare();
    stale_fraction(&mut app, 1);
    stale_fraction(&mut app, 2);
    app.relayout_active();
    assert!(app.smooth.is_empty());
}

#[test]
fn font_change_clears_the_offset() {
    let mut app = bare();
    stale_fraction(&mut app, 1);
    app.rebuild_renderer();
    assert!(app.smooth.is_empty());
}

/// Wheel-up while output is streaming. On b3746d5 every wakeup at the
/// bottom called `drop_smooth`, so the notch never became a line.
#[test]
fn wheel_up_followed_by_output_wakeups_still_scrolls() {
    let (mut app, id, _) = host(false);
    fill_history(&app);
    app.smooth_scroll_pane(id, 3.0, false);
    // The loop finishes in microseconds, so a fresh `last_motion` would
    // keep the notch even if `scrolling` ignored `pending`. Age the
    // touch: only the pending notch may protect it from the wakeups.
    let aged = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    app.smooth.get_mut(&id).unwrap().note_motion(aged);
    for _ in 0..40 {
        app.smooth_at = Some(Instant::now() - Duration::from_millis(16));
        app.tick_smooth_scroll();
        app.wakeup(id);
    }
    let offset = display_offset(&app);
    assert!(
        offset >= 1,
        "output wiped the wheel; display offset stayed {offset}"
    );
}

#[test]
fn a_slow_touchpad_drag_survives_output_at_the_bottom() {
    let (mut app, id, _) = host(false);
    fill_history(&app);
    for _ in 0..20 {
        app.smooth_scroll_pane(id, 0.1, true);
        app.wakeup(id);
    }
    let offset = display_offset(&app);
    assert!(
        offset >= 1,
        "slow touch motion was cleared before a line, offset {offset}"
    );
}

#[test]
fn a_partial_offset_reports_the_shifted_row() {
    let (mut app, id, written) = host(true);
    feed(&app, b"\x1b[?1000h\x1b[?1006h");
    let mode = app.mode_of(id);
    assert!(mode.contains(TermMode::MOUSE_REPORT_CLICK));
    assert!(mode.contains(TermMode::SGR_MOUSE));
    let (cw, ch) = {
        let r = app.renderer.as_ref().unwrap();
        (r.cell_w, r.cell_h)
    };
    app.smooth.insert(id, scroll::PaneScroll::with_subline(0.4));
    let shift = scroll::offset_px(0.4, ch);
    assert!(shift >= 2, "cell {ch} shifted only {shift}px");
    let x = cw as f64 * 2.0 + 1.0;
    let y = ch as f64 + 1.0;
    assert_eq!((x / cw as f64).floor() as usize, 2);
    assert_eq!((y / ch as f64).floor() as usize, 1);
    app.cursor_pos = PhysicalPosition::new(x, y);
    let hit = app.locate(app.cursor_pos).unwrap();
    assert_eq!(hit.2, 0, "locate ignored the offset");
    assert!(app.try_report_press(mouse::Btn::Left));
    assert_eq!(written.wait(), b"\x1b[<0;3;1M");

    app.smooth.remove(&id);
    app.cursor_pos = PhysicalPosition::new(x, y);
    let hit = app.locate(app.cursor_pos).unwrap();
    assert_eq!(hit.2, 1);
    assert!(app.try_report_press(mouse::Btn::Left));
    assert_eq!(written.wait(), b"\x1b[<0;3;2M");
}

#[test]
fn the_peek_sliver_is_not_reported_as_the_top_row() {
    let (mut app, id, _) = host(true);
    feed(&app, b"\x1b[?1000h\x1b[?1006h");
    let ch = app.renderer.as_ref().unwrap().cell_h;
    app.smooth.insert(id, scroll::PaneScroll::with_subline(0.4));
    let shift = scroll::offset_px(0.4, ch) as f64;
    let y = 1.0;
    assert!(shift > y, "no peek sliver: shift {shift}");
    assert_eq!((y / ch as f64).floor() as usize, 0);
    app.cursor_pos = PhysicalPosition::new(4.0, y);
    let hit = app.locate(app.cursor_pos).unwrap();
    assert_eq!(hit.2, -1);
    assert!(!app.try_report_press(mouse::Btn::Left));
}

#[test]
fn history_row_click_keeps_the_grid_column_when_reordering_is_off() {
    let (mut app, id, _) = host(true);
    let ch = app.renderer.as_ref().unwrap().cell_h;
    app.smooth.insert(id, scroll::PaneScroll::with_subline(0.5));
    let shift = scroll::offset_px(0.5, ch);
    assert!(shift >= 4, "cell {ch} shift {shift}");
    let rect = app.pane_rects()[0];
    app.renderer
        .as_mut()
        .unwrap()
        .plant_hit(rect, scroll::PEEK_ROW, 0, rect.2.max(1), 7);
    {
        let mut meta = app.tabs[0].panes[0].session.test_meta();
        meta.running_cmd = "demo".into();
    }
    app.cursor_pos = PhysicalPosition::new(2.0, 1.0);
    let on = app.locate(app.cursor_pos).unwrap();
    assert_eq!(on.2, -1);
    assert_eq!(on.3, 7, "implicit mode uses the shaped column");
    {
        let mut meta = app.tabs[0].panes[0].session.test_meta();
        meta.bidi_mut().mode = bidi_ctl::BidiMode::Explicit;
    }
    let off = app.locate(app.cursor_pos).unwrap();
    assert_eq!(off.2, -1);
    assert_eq!(off.3, 0, "explicit BDSM stays on the grid column");
}

/// Typing beside a build that floods must not make the window read and draw
/// that build every millisecond. With broadcast on, both panes get the key.
#[test]
fn only_the_panes_typed_into_are_read_every_millisecond() {
    let (mut app, typed, _keys) = host(false);
    let beside = 1;
    let size = TermSize { cols: 40, rows: 12 };
    let (session, _other_keys) = term::Session::headless(size, app.proxy.clone(), beside);
    app.tabs[0].panes.push(Pane::new(beside, session, ""));
    app.last_input = Instant::now() + Duration::from_secs(60); // however slow the test, "now"
    let ms = Duration::from_millis;
    assert_eq!(app.look_every(typed), ms(1));
    assert_eq!(app.look_every(beside), ms(8));
    app.tabs[0].broadcast = true;
    assert_eq!(app.look_every(beside), ms(1));
    // a password goes to the focused pane alone
    app.tabs[0].panes[0].pass_lock = true;
    assert_eq!(app.look_every(beside), ms(8));
    app.last_input = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
    assert_eq!(app.look_every(typed), ms(8));
}

/// An agent from the card to its own tab: nothing before the yes, nothing but
/// what it opened after it, and the user's keys stay where they were.
#[test]
fn an_agent_reaches_only_the_tab_it_opened() {
    use agent::Ask;
    let read = |tab| Ask::Read {
        tab,
        lines: 50,
        output: false,
    };
    let (mut app, mine, users) = host(true);
    feed(&app, b"the user's secret");
    let key = |app: &mut App, pid| {
        let (token, name) = (format!("key{pid}"), "claude-code".to_string());
        let arrived = (app.agents).arrive(token.clone(), pid, name, mine, |_| true);
        arrived.map(|()| token).unwrap()
    };
    let ask = |app: &mut App, token: &str, ask| app.agent_apply(50, token, ask);

    // off by default, and never in an administrator window
    let token = key(&mut app, 50);
    assert_eq!(ask(&mut app, &token, Ask::List), Err("off".into()));
    app.config.agent_tabs = Some(true);
    app.elevated = true;
    assert_eq!(ask(&mut app, &token, Ask::List), Err("off".into()));
    app.elevated = false;
    assert_eq!(
        app.agent_arrives(60, "x".into(), &[]),
        Err("outside".into()),
        "no pane of this window started it"
    );
    assert!(app.pending_paste.is_none());

    // no answer yet, then a card that went away
    assert_eq!(ask(&mut app, &token, Ask::List), Err("not allowed".into()));
    assert_eq!(
        ask(&mut app, &token, Ask::Allowed).unwrap()["answer"],
        "no",
        "no card is up for it"
    );
    app.agent_card = Some(token.clone());
    app.answer_agent(true);
    assert_eq!(ask(&mut app, &token, Ask::List), Err("not allowed".into()));

    let token = key(&mut app, 50);
    app.agent_card = Some(token.clone());
    app.answer_agent(true);
    assert_eq!(
        ask(&mut app, &token, Ask::Allowed).unwrap()["answer"],
        "yes"
    );

    // its tab opens behind the user's, whose pane keeps the keys
    let (mut other, _, written) = host(false);
    let mut pane = other.tabs.remove(0).panes.remove(0);
    pane.id = 7;
    let group = app.tabs[0].group;
    app.config.new_tab_position = None;
    app.adopt_behind(None, pane, Some("claude-code".into()), None, group);
    assert_eq!((app.tabs.len(), app.focused_pane_id()), (2, Some(mine)));
    assert!(ask(&mut app, &token, read(7)).is_err(), "not told of yet");
    app.agents.of(&token, 50).unwrap().panes.push(7);
    let list = ask(&mut app, &token, Ask::List).unwrap();
    assert_eq!(list["tabs"].as_array().unwrap().len(), 1);
    let write = |tab| Ask::Write {
        tab,
        text: "dir".into(),
        enter: true,
        command: true,
    };
    ask(&mut app, &token, write(7)).unwrap();
    assert_eq!(written.wait(), b"dir\r");
    assert!(ask(&mut app, &token, read(7)).is_ok());

    for reach in [read(mine), write(mine)] {
        let refused = ask(&mut app, &token, reach).unwrap_err();
        assert!(!refused.contains("secret") && refused.contains("not one you opened"));
    }
    assert!(app.agent_apply(51, &token, read(7)).is_err(), "another pid");
    app.tabs.truncate(1);
    assert_eq!(ask(&mut app, &token, read(7)).unwrap_err(), "closed");

    // the setting off and on again forgets it
    app.config.agent_tabs = Some(false);
    app.serve_agents();
    app.config.agent_tabs = Some(true);
    assert_eq!(ask(&mut app, &token, Ask::List), Err("unknown".into()));
    app.tabs[0].panes[0].session.write(b"end");
    assert_eq!(users.wait(), b"end", "nothing else reached the user's pane");
}

/// The card: an Enter that ends the line the user was typing is no yes.
#[test]
fn the_agents_card_waits_for_a_deliberate_enter() {
    let (mut app, mine, _) = host(true);
    app.config.agent_tabs = Some(true);
    let all = [process::Process {
        id: 50,
        parent: u32::MAX,
        name: "node.exe".into(),
    }];
    assert_eq!(app.shells(), [(mine, u32::MAX)]);
    let token = app.agent_arrives(50, "claude-code".into(), &all).unwrap();
    let busy = app.agent_arrives(50, "claude-code".into(), &all);
    assert_eq!(busy, Err("busy".into()), "one card at a time");
    let answer = |app: &mut App| {
        let said = app.agent_apply(50, &token, agent::Ask::Allowed).unwrap();
        said["answer"].as_str().unwrap().to_string()
    };
    app.confirm_pending();
    assert_eq!(answer(&mut app), "waiting");
    app.approve_not_before = Some(Instant::now());
    app.typing_over_card();
    app.confirm_pending();
    assert_eq!(answer(&mut app), "waiting");
    app.approve_not_before = Some(Instant::now());
    app.confirm_pending();
    assert!(app.pending_paste.is_none());
    assert_eq!(answer(&mut app), "yes");
}

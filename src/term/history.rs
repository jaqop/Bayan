//! Scrolling, selecting, copying and searching the text of a pane.

use super::*;

impl Session {
    /// The native selection, cloned.
    pub fn selection(&self) -> Option<Selection> {
        self.term.lock().selection.clone()
    }

    /// Live viewport facts: scrollbar geometry, output following, page steps.
    pub fn scroll_facts(&self) -> ScrollFacts {
        let t = self.term.lock();
        ScrollFacts {
            rows: t.screen_lines(),
            history: t.grid().history_size() as u64,
            offset: t.grid().display_offset() as u64,
            alt: t.mode().contains(TermMode::ALT_SCREEN),
        }
    }

    /// The Claude-policy and hit-test facts, live.
    pub fn claude_facts(&self) -> ClaudeFacts {
        let term_alt = self.term.lock().mode().contains(TermMode::ALT_SCREEN);
        let m = self.meta.lock_or_recover();
        ClaudeFacts {
            bidi: m.bidi.clone(),
            running: !m.running_cmd.is_empty(),
            claude: m.claude_running(),
            bidi_reorder: m.bidi_reorder,
            tracked_alt: m.alt_track.on(),
            evicted: m.evicted,
            claude_from_abs: m.claude_from_abs,
            term_alt,
        }
    }

    // ---- intents: the lock lives here, callers send plain data ----

    /// History lines are stored as bytes and leave their cells behind when
    /// something reads them. Called under the lock by whatever reads or shows
    /// more of the history than output does, so the packer takes them back.
    pub(super) fn history_read(&self, t: &mut Term<EventProxy>) {
        t.grid_mut().history_was_read();
        self.backlog.output(0);
    }

    /// Scroll by whole lines (positive = toward older history).
    pub fn scroll_display_by(&self, lines: i32) {
        let mut t = self.term.lock();
        t.scroll_display(Scroll::Delta(lines));
        self.history_read(&mut t);
    }

    /// Scroll to a whole-line offset (thumb drag): clamped to history,
    /// atomic read–compare–apply, returns whether the view moved.
    pub fn scroll_display_to(&self, offset: usize) -> bool {
        let mut t = self.term.lock();
        let cur = t.grid().display_offset();
        let history = t.grid().history_size();
        let next = offset.min(history);
        if next == cur {
            false
        } else {
            t.scroll_display(Scroll::Delta(next as i32 - cur as i32));
            self.history_read(&mut t);
            true
        }
    }

    /// Press-start a selection at a viewport cell; returns the grid point.
    pub fn start_selection(
        &self,
        ty: alacritty_terminal::selection::SelectionType,
        row: i32,
        col: usize,
        side: alacritty_terminal::index::Side,
    ) -> alacritty_terminal::index::Point {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let point = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(crate::scroll::grid_line(row, off)),
            Column(col),
        );
        t.selection = Some(Selection::new(ty, point, side));
        point
    }

    /// Drag-extend the selection at a viewport cell. The visual mapping
    /// needs the renderer's frame maps and the live grid atomically, so
    /// the renderer is passed in; the lock stays here.
    pub fn extend_selection_drag(
        &self,
        row: i32,
        col: usize,
        side: alacritty_terminal::index::Side,
        drag: Option<DragLayout<'_>>,
    ) -> Option<(Selection, crate::render::VisualSelection)> {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let point = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(crate::scroll::grid_line(row, off)),
            Column(col),
        );
        if let Some(sel) = t.selection.as_mut() {
            sel.update(point, side);
        }
        drag.and_then(|((renderer, rect), anchor)| {
            let visual = renderer.mouse_drag_cells(rect, &t, anchor, (point, side))?;
            Some((t.selection.clone()?, visual))
        })
    }

    /// Typing snaps the viewport to the bottom and drops the selection.
    pub fn snap_to_bottom(&self) {
        let mut t = self.term.lock();
        t.selection = None;
        t.scroll_display(Scroll::Bottom);
    }

    /// A program mouse press drops the native selection.
    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    /// Take-and-clear the RIS flag: one PTY read contained `ESC c`.
    pub fn take_ris(&self) -> bool {
        let mut m = self.meta.lock_or_recover();
        let saw = m.saw_ris;
        m.saw_ris = false;
        saw
    }

    /// Re-apply image limits after a config reload.
    pub fn apply_image_limits(&self, limits: crate::images::ImageLimits) {
        self.meta.lock_or_recover().apply_image_limits(limits);
    }

    /// Cycle the pane's reorder toggle: full → alt-screen off → off.
    /// The config mode is the default for a pane never toggled.
    pub fn cycle_bidi_reorder(&self, config_mode: crate::bidi_ctl::BidiReorder) {
        let mut m = self.meta.lock_or_recover();
        let next = m.bidi_reorder.unwrap_or(config_mode).cycle();
        m.bidi_reorder = Some(next);
    }

    /// Scroll to the previous (dir<0) or next command prompt (OSC 133
    /// marks). Marks and evictions stay behind the seam; term then meta,
    /// the reader's order.
    pub fn jump_to_command(&self, dir: i32) {
        let mut t = self.term.lock();
        let hist = t.grid().history_size();
        let off = t.grid().display_offset();
        let marks: Vec<usize> = {
            let m = self.meta.lock_or_recover();
            m.marks
                .iter()
                .filter(|c| c.abs >= m.evicted)
                .map(|c| (c.abs - m.evicted) as usize)
                .collect()
        };
        if let Some(new_off) = crate::scroll::jump_offset(&marks, hist, off, dir) {
            t.scroll_display(Scroll::Delta(new_off as i32 - off as i32));
            self.history_read(&mut t);
        }
    }

    /// Bring global row `abs` to the top of the view, or as near as the
    /// scrollback allows.
    pub fn scroll_to_abs(&self, abs: u64) {
        let evicted = self.meta.lock_or_recover().evicted;
        let row = abs.saturating_sub(evicted) as usize;
        let history = self.term.lock().grid().history_size();
        self.scroll_display_to(history.saturating_sub(row));
    }

    /// The selection's text for the clipboard: the validated visual range
    /// when one is current, else the raw selection cleaned. `clear` drops
    /// the native selection afterwards. One lock, so the text matches the
    /// range it was read from.
    pub fn copy_text(
        &self,
        visual_snapshot: Option<&(Selection, crate::render::VisualSelection)>,
        clean: bool,
        claude: bool,
        clear: bool,
    ) -> Option<String> {
        let mut t = self.term.lock();
        let visual = crate::render::validated_visual(t.selection.as_ref(), visual_snapshot);
        let text = match visual {
            Some(selection) => Some(crate::copyclean::visual_selection_text(
                &t, selection, clean,
            )),
            None => t.selection_to_string().map(|raw| {
                let rows = crate::copyclean::selection_rows(&t);
                crate::copyclean::clipboard_text(&raw, &rows, clean, claude)
            }),
        };
        if clear {
            t.selection = None;
        }
        self.history_read(&mut t);
        text
    }

    /// The search seed from the current selection: the visual range's text
    /// when one is current (no Claude restore), else the raw selection text
    /// (restore applies).
    pub fn selection_seed(
        &self,
        visual_snapshot: Option<&(Selection, crate::render::VisualSelection)>,
    ) -> (Option<String>, bool) {
        let mut t = self.term.lock();
        let seed = match crate::render::validated_visual(t.selection.as_ref(), visual_snapshot) {
            Some(visual) => (
                Some(crate::copyclean::visual_selection_text(&t, visual, false)),
                false,
            ),
            None => (t.selection_to_string(), true),
        };
        self.history_read(&mut t);
        seed
    }

    /// The grid lines of what the last finished command printed, first and
    /// last, and what to add to one for its row in the whole history. `None`
    /// while a full-screen program covers them.
    pub(super) fn last_output_rows(&self, t: &Term<EventProxy>) -> Option<(i32, i32, i64)> {
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let m = self.meta.lock_or_recover();
        let prompt = m
            .unproven_prompt
            .map(|(abs, _)| line_start_abs(t, m.evicted, abs));
        let (start, end) = last_output_range(&m.marks, prompt)?;
        let history = t.grid().history_size() as u64;
        let (first, mut last) =
            crate::output_lines(start, end, m.evicted, history, t.screen_lines())?;
        // cmd leaves an empty line before its prompt
        while last > first && text_of_grid_line(t, alacritty_terminal::index::Line(last)).is_empty()
        {
            last -= 1;
        }
        Some((first, last, (m.evicted + history) as i64))
    }

    /// The last `max` lines of that output, each with its row in the whole
    /// history. A line the pane had to wrap is one line.
    pub fn last_output(&self, max: usize) -> Vec<(u64, String)> {
        let mut t = self.term.lock();
        let Some((first, last, base)) = self.last_output_rows(&t) else {
            return Vec::new();
        };
        let lines = whole_lines(&t, (first, last), base, max);
        self.history_read(&mut t);
        lines
    }

    /// An agent is about to type `command` here: its output is read from this
    /// row on. The mark Enter leaves for the user's own lists does not do, it
    /// is taken from a screen the command has not been echoed to yet.
    pub fn agent_types(&self, command: &str) {
        let t = self.term.lock();
        let mut m = self.meta.lock_or_recover();
        let (abs, _) = crate::bidi_ctl::cursor_abs(&t, m.evicted);
        m.agent_typed = Some((line_start_abs(&t, m.evicted, abs), command.trim().into()));
    }

    /// What that command printed, its last `max` lines: up to the prompt after
    /// it, or up to the cursor while it runs.
    pub fn agent_output(&self, max: usize) -> String {
        let mut t = self.term.lock();
        let m = self.meta.lock_or_recover();
        let typed = m.agent_typed.clone();
        let Some((typed_at, command)) = typed.filter(|_| !t.mode().contains(TermMode::ALT_SCREEN))
        else {
            drop((m, t));
            return self.recent_text(max);
        };
        let history = t.grid().history_size() as u64;
        let top = m.evicted + history;
        let cursor = crate::bidi_ctl::cursor_abs(&t, m.evicted).0;
        // the command cleared the screen: what is on it came after
        let cleared = cursor < typed_at;
        let from = if cleared { top } else { typed_at };
        let proven = m.marks.last().map(|mark| mark.abs);
        let unproven = (m.unproven_prompt).map(|(abs, _)| line_start_abs(&t, m.evicted, abs));
        let prompt = proven.max(unproven).filter(|&abs| abs > from || cleared);
        let end = prompt.unwrap_or(cursor + 1);
        let rows = crate::output_lines(from, end, m.evicted, history, t.screen_lines());
        drop(m);
        // a few more than asked: the prompt and the command are among them
        let lines = rows.map(|rows| whole_lines(&t, rows, top as i64, max.saturating_add(ECHO)));
        self.history_read(&mut t);
        drop(t);
        let lines: Vec<String> = (lines.unwrap_or_default().into_iter())
            .map(|(_, text)| text)
            .collect();
        let whole = lines.len() < max.saturating_add(ECHO);
        let mut printed = after_echo(&lines, &command, whole && !cleared);
        // cmd leaves an empty line before its prompt
        while let [rest @ .., last] = printed {
            if !last.is_empty() {
                break;
            }
            printed = rest;
        }
        printed = &printed[printed.len().saturating_sub(max)..];
        printed.join("\n")
    }

    /// Select what the last finished command printed, read between its OSC
    /// 133 marks. False without shell integration or a finished command.
    pub fn select_last_output(&self) -> bool {
        let mut t = self.term.lock();
        let Some((first, last, _)) = self.last_output_rows(&t) else {
            return false;
        };
        let mut sel = Selection::new(
            alacritty_terminal::selection::SelectionType::Lines,
            alacritty_terminal::index::Point::new(
                alacritty_terminal::index::Line(first),
                Column(0),
            ),
            alacritty_terminal::index::Side::Left,
        );
        sel.update(
            alacritty_terminal::index::Point::new(alacritty_terminal::index::Line(last), Column(0)),
            alacritty_terminal::index::Side::Right,
        );
        t.selection = Some(sel);
        true
    }

    /// Select the whole retained buffer: every scrollback line plus the live
    /// screen. The copy path then reads it exactly like any drag selection,
    /// including `copy.clean`.
    pub fn select_all(&self) {
        select_all_term(&mut self.term.lock());
    }

    /// The whole scrollback as text, for the export file.
    pub fn history_text(&self, claude: bool) -> String {
        let mut t = self.term.lock();
        let text = crate::copyclean::history_text(&t, claude);
        self.history_read(&mut t);
        text
    }

    /// The same export with a per-line Unix timestamp (`seconds.millis`).
    /// Lines received before timestamping started, or restored by a mux, use
    /// `-` rather than inventing a time.
    pub fn history_text_with_times(&self, claude: bool) -> String {
        let mut t = self.term.lock();
        let text = crate::copyclean::history_text(&t, claude);
        // a line of the text can take several rows, and its time is the first's
        let grid = t.grid();
        let first = -(grid.history_size() as i32);
        let wraps = |row| crate::copyclean::row_wraps(grid, alacritty_terminal::index::Line(row));
        let starts: Vec<u64> = (first..t.screen_lines() as i32)
            .filter(|&row| row == first || !wraps(row - 1))
            .map(|row| (row - first) as u64)
            .collect();
        let meta = self.meta.lock_or_recover();
        self.history_read(&mut t);
        let mut out = String::with_capacity(text.len() + text.lines().count() * 16);
        for (line, row) in text.lines().zip(starts) {
            let abs = meta.evicted.saturating_add(row);
            let stamp = meta.line_times.get(abs).map_or_else(
                || "-".to_string(),
                |time| {
                    let age = time
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default();
                    format!("{}.{:03}", age.as_secs(), age.subsec_millis())
                },
            );
            out.push_str(&format!("[{stamp}] {line}\n"));
        }
        out
    }

    /// What the pane shows already, such as a session a mux gives back, is not
    /// new output.
    pub fn skip_output(&self) {
        self.new_output();
    }

    /// The whole lines that came since the last call. Output triggers and
    /// build issues match this, so both see every line once.
    pub fn new_output(&self) -> String {
        self.meta.lock_or_recover().new_lines.take()
    }

    /// The last `rows` lines down to the cursor, as text.
    pub fn last_lines(&self, rows: i32) -> String {
        let t = self.term.lock();
        let cursor = t.grid().cursor.point.line.0;
        let mut text = String::new();
        crate::new_lines::push_lines(&t, cursor - rows, cursor, &mut text);
        let last = Column(t.columns().saturating_sub(1));
        text.push_str(&crate::copyclean::cells_to_string(
            &t,
            t.grid().cursor.point.line,
            Column(0),
            last,
        ));
        text
    }

    /// The last `max` rows that hold something, down to the cursor or below it,
    /// as an agent reads them. A line the pane had to wrap is one line.
    pub fn recent_text(&self, max: usize) -> String {
        use alacritty_terminal::index::{Line, Point};
        let mut t = self.term.lock();
        let cursor = t.grid().cursor.point.line.0;
        let mut last = t.screen_lines() as i32 - 1;
        while last > cursor && text_of_grid_line(&t, Line(last)).is_empty() {
            last -= 1;
        }
        let top = -(t.grid().history_size() as i32);
        let first = (last + 1 - max as i32).max(top);
        let (from, to) = (
            Point::new(Line(first), Column(0)),
            Point::new(Line(last), t.last_column()),
        );
        let text = t.bounds_to_string(from, to).trim_end().to_string();
        self.history_read(&mut t);
        text
    }

    /// How many prompts the shell has drawn, and the exit code of its last
    /// command where it gives one (cmd does not).
    pub fn last_end(&self) -> (u64, Option<i32>) {
        let m = self.meta.lock_or_recover();
        (m.prompts_drawn, m.marks.iter().rev().find_map(|c| c.exit))
    }

    /// Link spans across the viewport, for the palette (capped at 500).
    pub fn palette_links(&self) -> Vec<crate::link::LinkSpan> {
        let t = self.term.lock();
        (0..t.screen_lines())
            .flat_map(|row| crate::link::picks_on_viewport(&t, row as i32))
            .filter_map(|pick| pick.link)
            .take(500)
            .collect()
    }

    /// Link spans on one viewport row (hover/underline cache miss).
    pub fn viewport_links(&self, vrow: i32) -> Vec<crate::link::LinkSpan> {
        crate::link::links_on_viewport(&self.term.lock(), vrow)
    }

    /// Everything a hint label can stand for, over the whole viewport, as
    /// (viewport row, pick).
    pub fn viewport_picks(&self) -> Vec<(usize, crate::link::Pick)> {
        let t = self.term.lock();
        (0..t.screen_lines())
            .flat_map(|row| {
                crate::link::picks_on_viewport(&t, row as i32)
                    .into_iter()
                    .map(move |pick| (row, pick))
            })
            .collect()
    }

    /// The peek row's hit-test photograph. The presentation gates run
    /// inside the lock, on the same facts the painter would use.
    pub fn peek_row_snapshot(
        &self,
        row: i32,
        mode: crate::bidi_ctl::BidiReorder,
        facts: &ClaudeFacts,
    ) -> PeekSnapshot {
        let t = self.term.lock();
        let off = t.grid().display_offset() as u64;
        let term_alt = t.mode().contains(TermMode::ALT_SCREEN);
        let alt = mode.effective_alt(term_alt, facts.tracked_alt);
        let history = t.grid().history_size() as u64;
        let cells =
            crate::render::snapshot_grid_line(&t, crate::scroll::grid_line(row, off as i32));
        PeekSnapshot {
            cols: t.columns().max(1),
            alt,
            history,
            offset: off,
            cells,
        }
    }

    /// One visible row's hit-test photograph: cells, painter direction, and
    /// the reorder/alt gates — the same plan draw_pane uses, under one lock.
    pub fn visible_row_snapshot(
        &self,
        row: i32,
        mode: crate::bidi_ctl::BidiReorder,
        honor: bool,
        facts: &ClaudeFacts,
    ) -> RowSnapshot {
        let t = self.term.lock();
        let cols = t.columns().max(1);
        let rows = t.screen_lines().max(1);
        let row = row.min(rows as i32 - 1);
        let term_alt = t.mode().contains(TermMode::ALT_SCREEN);
        let alt = mode.effective_alt(term_alt, facts.tracked_alt);
        let (reorder, use_stamps) = facts.bidi.presentation(mode, honor, facts.running, alt);
        let history = t.grid().history_size() as u64;
        let off = t.grid().display_offset() as u64;
        let (dir, bidi_row) = crate::render::viewport_row_layout(&t, row as usize, |li| {
            if use_stamps {
                facts.bidi.direction_at(crate::bidi_ctl::viewport_line_abs(
                    facts.evicted,
                    history,
                    off,
                    li as u64,
                ))
            } else {
                crate::bidi_ctl::ParagraphDir::Default
            }
        });
        let cells = crate::render::snapshot_row(&t, row as usize);
        RowSnapshot {
            cols,
            row,
            alt,
            reorder,
            history,
            offset: off,
            cells,
            dir,
            bidi_row,
        }
    }

    /// Find a hit without moving this pane's viewport. Global search uses
    /// the returned line as its preview; choosing the row later performs the
    /// real `search_step` on the destination pane.
    pub fn search_peek(
        &self,
        query: &str,
        regex: bool,
    ) -> Option<(alacritty_terminal::term::search::Match, String)> {
        let mut t = self.term.lock();
        let m = if regex {
            crate::find_match_mode(
                &mut t,
                query,
                &None,
                alacritty_terminal::index::Direction::Left,
                true,
            )
        } else {
            crate::find_match(
                &mut t,
                query,
                &None,
                alacritty_terminal::index::Direction::Left,
            )
        };
        self.history_read(&mut t);
        let m = m?;
        let preview = text_of_grid_line(&t, m.start().line);
        Some((m, preview))
    }

    /// Live highlight while the search bar is typed: the nearest hit at or
    /// above the CURRENT view, without moving it, plus the count — one lock,
    /// so the bar's count matches the highlight the frame will draw.
    pub fn search_live(
        &self,
        query: &str,
        regex: bool,
    ) -> (
        Option<alacritty_terminal::term::search::Match>,
        Option<crate::SearchCount>,
    ) {
        let mut t = self.term.lock();
        let cols = t.columns();
        let bottom = t.screen_lines() as i32 - 1 - t.grid().display_offset() as i32;
        let from = alacritty_terminal::index::Point::new(
            alacritty_terminal::index::Line(bottom),
            alacritty_terminal::index::Column(cols.saturating_sub(1)),
        );
        let m = crate::find_match_from(
            &mut t,
            query,
            &None,
            alacritty_terminal::index::Direction::Left,
            regex,
            Some(from),
        );
        let count = crate::count_matches(&t, query, &m, regex);
        self.history_read(&mut t);
        (m, count)
    }

    /// The hits in view, and on the line above it that smooth scrolling shows.
    pub fn search_in_view(
        &self,
        query: &str,
        regex: bool,
    ) -> Vec<alacritty_terminal::term::search::Match> {
        let mut t = self.term.lock();
        let off = t.grid().display_offset() as i32;
        let lines = (-off - 1, t.screen_lines() as i32 - 1 - off);
        let found = crate::matches_between(&t, query, regex, lines);
        self.history_read(&mut t);
        found
    }

    /// Find the next/previous search hit, center it, and count hits against
    /// it — one lock for the whole step, so the bar's count matches the hit
    /// just found. The search core lives GUI-free at the crate root.
    pub fn search_step(
        &self,
        query: &str,
        hl: &Option<alacritty_terminal::term::search::Match>,
        dir: alacritty_terminal::index::Direction,
        regex: bool,
    ) -> (
        Option<alacritty_terminal::term::search::Match>,
        Option<crate::SearchCount>,
    ) {
        let mut t = self.term.lock();
        let m = if regex {
            crate::find_match_mode(&mut t, query, hl, dir, true)
        } else {
            crate::find_match(&mut t, query, hl, dir)
        };
        if let Some(m) = &m {
            // bring the hit into view, roughly centered
            let cur = t.grid().display_offset() as i32;
            let want = (-(m.start().line.0) + t.screen_lines() as i32 / 2)
                .clamp(0, t.grid().history_size() as i32);
            t.scroll_display(Scroll::Delta(want - cur));
        }
        // count against the hit just found, so the bar reads 2/17
        let count = crate::count_matches(&t, query, &m, regex);
        self.history_read(&mut t);
        (m, count)
    }

    /// Enter copy mode: drop the selection, toggle vi.
    pub fn enter_copy_mode(&self) {
        let mut t = self.term.lock();
        t.selection = None;
        t.toggle_vi_mode();
    }

    /// Leave copy mode: vi off (when on), selection gone, view at the
    /// prompt, where typing would have taken it anyway.
    pub fn exit_copy_mode(&self) {
        let mut t = self.term.lock();
        if t.mode().contains(TermMode::VI) {
            t.toggle_vi_mode();
        }
        t.selection = None;
        t.scroll_display(Scroll::Bottom);
    }

    /// Apply a copy-mode command. Horizontal motions map through the
    /// renderer's shaped layout when it is current; the lock stays here.
    pub fn copy_mode_apply(
        &self,
        cmd: crate::copymode::Cmd,
        layout: Option<(&crate::render::Renderer, crate::render::Rect)>,
    ) {
        use alacritty_terminal::vi_mode::ViMotion;
        let mut t = self.term.lock();
        match cmd {
            crate::copymode::Cmd::Motion(motion @ (ViMotion::Left | ViMotion::Right)) => {
                crate::copymode::move_horizontal(&mut t, layout, motion);
            }
            _ => crate::copymode::apply(&mut t, cmd),
        }
        self.history_read(&mut t);
    }

    /// Sub-line scrollback: pixel deltas move now, a wheel notch queues.
    /// The read–compute–apply stays atomic under one lock; the fractional
    /// state is the caller's, passed in and updated in place.
    pub fn smooth_scroll(
        &self,
        st: &mut crate::scroll::PaneScroll,
        lines: f32,
        pixel: bool,
    ) -> i32 {
        let mut t = self.term.lock();
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        st.note_motion(Instant::now());
        let next = if pixel {
            st.apply_pixels(offset, history, lines)
        } else {
            st.queue_lines(lines);
            offset
        };
        let delta = next - offset;
        if delta != 0 {
            // Term::scroll_display, not the grid's: in copy mode this
            // keeps the vi cursor inside the viewport.
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        delta
    }

    /// Spend a pending notch and round onto a whole line before navigation.
    pub fn snap_smooth(&self, st: &mut crate::scroll::PaneScroll) -> i32 {
        let mut t = self.term.lock();
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        let (next, _) = st.commit_for_navigation(offset, history);
        let delta = next - offset;
        if delta != 0 {
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        delta
    }

    /// Ease wheel notches. `None` on the alt screen: the caller drops the
    /// fraction, the integer path owns that screen.
    pub fn tick_smooth(&self, st: &mut crate::scroll::PaneScroll, dt_ms: f32) -> Option<i32> {
        let mut t = self.term.lock();
        if t.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let offset = t.grid().display_offset() as i32;
        let history = t.grid().history_size() as i32;
        let next = st.tick(offset, history, dt_ms);
        let delta = next - t.grid().display_offset() as i32;
        if delta != 0 {
            t.scroll_display(crate::scroll::display_delta(offset, next));
            self.history_read(&mut t);
        }
        Some(delta)
    }
}

/// Most rows a prompt and the command typed at it are looked for in.
const ECHO: usize = 5;

/// The lines under the one that shows `command`. A shell may redraw its prompt
/// while the command arrives, so that line need not be the first. `whole`: the
/// first line given is the one it was typed on.
fn after_echo<'a>(lines: &'a [String], command: &str, whole: bool) -> &'a [String] {
    if !whole {
        return lines;
    }
    let echo = (lines.iter().take(ECHO)).position(|l| !command.is_empty() && l.contains(command));
    lines.get(echo.unwrap_or(0) + 1..).unwrap_or_default()
}

/// The last `max` lines of those grid rows, each with its row in the whole
/// history (`base` is that of the screen's first). A line the pane had to wrap
/// is one line.
fn whole_lines(
    t: &Term<EventProxy>,
    (first, last): (i32, i32),
    base: i64,
    max: usize,
) -> Vec<(u64, String)> {
    use alacritty_terminal::index::{Line, Point};
    let mut lines: Vec<(u64, String)> = Vec::new();
    // from the newest up: the first line listed is a whole one too
    let (mut low, last_column) = (last, t.last_column());
    while low >= first && lines.len() < max {
        let mut top = low;
        while top > first && t.grid()[Line(top - 1)].wrap_end().is_some() {
            top -= 1;
        }
        // read as a selection is: tabs, marks on letters, blanks at a wrap
        let (from, to) = (
            Point::new(Line(top), Column(0)),
            Point::new(Line(low), last_column),
        );
        let text = t.bounds_to_string(from, to).trim_end().to_string();
        lines.push(((base + top as i64) as u64, text));
        low = top - 1;
    }
    lines.reverse();
    lines
}

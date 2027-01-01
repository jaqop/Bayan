//! Drawing a frame, and waking up when a pane has output.

use crate::*;

impl App {
    /// Paint one frame.
    ///
    /// Callers enter this only while the window is showing. The minimized
    /// idle gate counts entries here and presents inside it, and requires
    /// both to stay at zero while a minimized window has a busy background
    /// tab. `RedrawRequested` checks first; do not add an early return in
    /// front of that count.
    pub(crate) fn redraw(&mut self) {
        self.sync_theme_preview();
        self.raise_waiting_reconnect();
        crate::prof::note_redraw();
        self.drew_at = Some(Instant::now());
        // a frame for a GPU that is gone would name textures it no longer has
        if self.gpu.as_ref().is_some_and(screen::Screen::is_dead) {
            self.replace_lost_gpu();
        }
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.forget_wait();
        }
        let _span = crate::prof::span(0);
        // One photograph per pane per frame: the active tab's panes get the
        // full frame (draw, screen reader, scrollbar); every other tab's
        // focused pane gets meta facts only (cockpit) — a background tab
        // must not pay for a grid it will not draw. Every consumer below
        // reads these values; none takes the session locks.
        let cell_px = self.renderer.as_ref().map(|r| {
            (
                r.cell_w.round().max(1.0) as u32,
                r.cell_h.round().max(1.0) as u32,
            )
        });
        // An administrator window loads no spell checker into itself.
        let spell_check = self.config.spell_check_on() && !self.elevated;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            for pane in &mut tab.panes {
                pane.session.fill_frame(&mut pane.frame, cell_px);
                claude_box::learn(&mut pane.frame);
                pane.frame.spell = if spell_check {
                    self.speller.marks(&pane.frame, || {
                        let proxy = self.proxy.clone();
                        spell::start(move |word, verdict| {
                            proxy.send_event(UserEvent::Spelled(word, verdict)).is_ok()
                        })
                    })
                } else {
                    Vec::new()
                };
            }
        }
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == self.active {
                continue;
            }
            if let Some(pane) = tab.panes.get_mut(tab.focused) {
                pane.session.fill_facts(&mut pane.frame);
            }
        }
        self.refresh_suggestions();
        self.refresh_branches();
        // Before a client, this is a flag check. After one, an unchanged
        // stamp does not walk the grid; a flood builds at about 10 Hz.
        self.publish_reader();
        // A scroll under a still pointer moves the link. Refresh only while
        // a hover is showing, and never during a drag: that path must not
        // redraw on every pixel.
        if self.link_hover.is_some() && !self.mouse.selecting && self.mouse.grabbed_pane().is_none()
        {
            let pos = self.cursor_pos;
            let _ = self.refresh_link_hover(pos);
        }
        // the bar's visibility is a per-frame fact (tab count × setting)
        let hide = self.config.hide_single_tab_on() && self.tabs.len() <= 1;
        let chip = self.group_chip();
        if let Some(r) = self.renderer.as_mut() {
            r.set_bar_hidden(hide);
            r.set_group_chip(chip);
        }
        // computed before the gpu/renderer borrows (they read &self broadly)
        let cockpit_entries = if self.cockpit {
            self.cockpit_entries()
        } else {
            Vec::new()
        };
        let side_width = self.side_width();
        if let Some(r) = self.renderer.as_mut() {
            r.wrap_side_sentence(side_width, &self.side.rows);
        }
        self.lay_diff();
        self.lay_compose();
        let side_geo = self.side_geo();
        let side_tabs = match side_geo {
            Some((_, side::Section::Tabs)) => self.cockpit_entries(),
            _ => Vec::new(),
        };
        if let Some(r) = self.renderer.as_mut() {
            r.side_open = side_geo.is_some();
            r.side_w = side_geo.map_or(0, |(geo, _)| geo.panel.2);
        }
        let settings_open = self.settings.is_some();
        // read before the renderer is borrowed below
        let settings_values: Vec<(Row, Value)> = if settings_open {
            Row::all()
                .map(|row| (row, self.setting_value(row)))
                .collect()
        } else {
            Vec::new()
        };
        let settings_menu_items: Vec<String> = match &self.settings_menu {
            Some((k, q, _, _)) => self.settings_menu_items(*k, q),
            None => Vec::new(),
        };
        self.measure_menu();
        let settings_menu_current = self
            .settings_menu
            .as_ref()
            .and_then(|(k, ..)| self.settings_menu_current(*k, &settings_menu_items));
        let cursor_style = self.config.cursor();
        let (cursor_on, _) = self.cursor_blink_state();
        self.blink_drawn_on = cursor_on;
        let shortcuts_view: Option<(Vec<render::ShortcutRow>, usize, bool, Option<String>)> =
            self.shortcuts.as_ref().map(|st| {
                let rows = self
                    .keymap
                    .iter()
                    .map(|(a, c)| render::ShortcutRow {
                        label: a.label().to_string(),
                        chord: c.display(),
                        custom: *c != a.default_chord(),
                    })
                    .collect();
                (rows, st.sel, st.capturing, st.flash.clone())
            });
        let posh_view: Option<PoshView> = self
            .posh
            .as_ref()
            .map(|p| (p.names.clone(), p.previews.clone(), p.sel));
        // computed before the renderer is borrowed, like close_msg above
        let themes = match self.palette {
            Some(_) => render::gallery(),
            None => Vec::new(),
        };
        let tab_color = self.tabs.get(self.active).and_then(|t| t.color);
        let palette_view = |p: &Palette| {
            // every built-in row shows its live shortcut, so the menu and the
            // palette teach the keys (a rebinding shows up here too)
            let listed = self.rows_of(p, &p.query);
            let shapes = menu::shapes(&listed, p.quick());
            let sel = chosen_row(&listed, p.sel);
            let rows: Vec<render::MenuRow> = listed
                .into_iter()
                .zip(shapes)
                .map(|((row, label), shape)| render::MenuRow {
                    quick: shape == menu::Shape::Quick,
                    // in the theme menu the swatch is the picture
                    icon: menu::icon(&row, tab_color).filter(|_| {
                        !matches!(p.mode, PaletteMode::SubMenu { .. })
                            || !matches!(row, PaletteRow::Theme(_))
                    }),
                    submenu: matches!(row, PaletteRow::Sub(_)),
                    aside: matches!(row, PaletteRow::CopyOutputLines(_)),
                    swatch: match &row {
                        PaletteRow::Theme(ThemePick::Named(i)) => {
                            themes.get(*i).map(|t| render::swatch(t.bg, &t.palette))
                        }
                        PaletteRow::Theme(ThemePick::Mode(c)) => {
                            let c = theme::pair(*c, self.config.system_apps_light);
                            Some(render::swatch(c.bg, &c.palette))
                        }
                        PaletteRow::TabColor(Some(c)) => menu::tab_color(*c).map(|c| [c; 5]),
                        _ => None,
                    },
                    hint: row_shortcut(&self.keymap, &row),
                    separator: matches!(row, PaletteRow::Separator),
                    destructive: p.mode.menu_anchor().is_some()
                        && matches!(
                            row,
                            PaletteRow::Builtin(keybinds::Action::ClosePane)
                                | PaletteRow::CloseTabs(menu::Closing::This)
                        ),
                    label,
                })
                .collect();
            let sel = menu_view_sel(sel, rows.len());
            PaletteView {
                query: p.query.clone(),
                rows,
                sel,
                first: p.first,
                width: p.width,
                anchor: p.mode.menu_anchor(),
                head: palette_head(p.mode),
            }
        };
        // a menu under another is drawn first
        let mut palette_views: Vec<PaletteView> = self
            .palette
            .iter()
            .flat_map(|p| p.chain())
            .map(palette_view)
            .collect();
        palette_views.reverse();
        let close_msg = self.pending_close.map(|target| self.close_message(target));
        let can_keep = self.card_can_keep();
        let tip_covered = self.tip_covered();
        let rects = self.pane_rects();
        let sb_content = self.content_rect();
        let sb_pad = self.padding_physical();
        let sb_width = self.scrollbar_width_px();
        let (divider_lines, room) = (self.divider_lines(), self.seam_room());
        // what the search finds in view, to mark all of it
        let search_all = match self.search_needle().filter(|n| !n.0.trim().is_empty()) {
            Some((query, regex)) => (self.session())
                .map_or_else(Vec::new, |session| session.search_in_view(&query, regex)),
            None => Vec::new(),
        };
        // the bar shows the active group's tabs only
        let timeout_now = Instant::now();
        let tab_infos: Vec<render::TabInfo> = self
            .visible_tabs()
            .0
            .into_iter()
            .map(|i| (i, &self.tabs[i]))
            .map(|(i, t)| {
                let title = match self.command_timeout_text(t, timeout_now) {
                    Some(left) => format!("{} · {left}", t.label()),
                    None => t.label(),
                };
                render::TabInfo {
                    title,
                    busy: t.busy(i == self.active),
                    attention: t.wants_you(i == self.active),
                    active: i == self.active,
                    icon: t.icon(),
                    progress: t.progress(),
                    // The colour picked in the tab's menu, then its profile's;
                    // `session_colors` colors any tab that has neither.
                    color: (t.color.and_then(menu::tab_color))
                        .or_else(|| t.profile.as_ref().and_then(|p| p.color))
                        .or_else(|| {
                            self.config
                                .session_color(t.name.as_deref().unwrap_or(&t.title))
                        }),
                }
            })
            .collect();
        let config_notice = self.config_notice.clone();
        let sticky_on = self.sticky_on();
        // Owned Arc so a later `request_redraw` can borrow `self` while
        // this handle is still used for the present and the first show.
        let Some(window) = self.window.clone() else {
            return;
        };
        let px = window.inner_size();
        if px.width == 0 || px.height == 0 {
            return;
        }
        // Reuse last frame's buffers: keep the capacity, drop the contents.
        // Both are put back below (every early return included) so a full
        // repaint never reallocates the vertex/image scratch.
        let mut verts = std::mem::take(&mut self.frame_verts);
        let mut sprites = std::mem::take(&mut self.frame_sprites);
        verts.clear();
        sprites.clear();
        self.end_sftp_out_of_sight();
        let ask_card = self.ask_visible();
        self.keep_ime_from(ask_card);
        match (self.renderer.as_mut(), self.tabs.get_mut(self.active)) {
            (Some(renderer), Some(tab)) if !rects.is_empty() => {
                if dev_hook("BAYAN_ATLAS_RESET").is_some() {
                    renderer.stress_reset_atlas();
                }
                renderer.begin_frame();
                let (fw, fh) = (px.width as i32, px.height as i32);
                let side = side_geo.as_ref().map_or(0, |(geo, _)| geo.panel.2);
                let sheet = renderer.sheet_rect(fw, fh, side);
                renderer.draw_frame(&mut verts, fw, fh, sheet);
                self.bars.begin_frame();
                let bordered = tab.panes.len() > 1 && !tab.zoomed;
                renderer.light_room = if bordered { sb_pad.min(room) } else { sb_pad };
                let focused = rects.get(tab.focused).filter(|_| bordered);
                let focused =
                    focused.map(|&(x, y, w, h)| (x - room, y - room, w + room * 2, h + room * 2));
                renderer.draw_dividers(&mut verts, &divider_lines, focused);
                let (auto_follow, claude_manual) = (self.auto_follow, self.claude_manual);
                term::set_claude_follow(auto_follow, claude_manual, self.config.bidi_mode());
                let mut focused_copy = false;
                for (pi, (pane, rect)) in tab.panes.iter_mut().zip(&rects).enumerate() {
                    if !rect_visible(rect) {
                        continue; // a pane zoomed away is not drawn
                    }
                    let focused = pi == tab.focused;
                    // The photograph was filled at the top of this redraw;
                    // every fact below reads it — no session locks here.
                    let frame = &pane.frame;
                    // Explicit BDSM suppresses reordering for the whole pane,
                    // Claude restoration included, and only while the command
                    // is running or the alt screen is up. honor_bdsm defaults on.
                    // The Arc is the frame's snapshot: cloning it does not copy
                    // the stamp list. alt_off also counts ?47 and ?1047.
                    let mode = frame
                        .bidi_reorder
                        .unwrap_or_else(|| self.config.bidi_mode());
                    let alt = mode.effective_alt(frame.alt_screen, frame.tracked_alt);
                    let (reorder, use_stamps) = frame.bidi.presentation(
                        mode,
                        self.config.honor_bdsm(),
                        !frame.running_cmd.is_empty(),
                        alt,
                    );
                    let claude_pane = reorder
                        && if !auto_follow {
                            claude_manual
                        } else {
                            frame.claude
                        };
                    // copy mode: a solid block that does not blink, so the
                    // cursor reads as the selection's, not the shell's
                    let copy_mode = frame.vi_mode;
                    if focused {
                        focused_copy = copy_mode;
                    }
                    let history = frame.history;
                    let off = frame.display_offset;
                    let line_dir: Vec<bidi_ctl::ParagraphDir> = if use_stamps {
                        (0..frame.rows)
                            .map(|li| {
                                frame.bidi.direction_at(bidi_ctl::viewport_line_abs(
                                    frame.evicted,
                                    history,
                                    off,
                                    li as u64,
                                ))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let peek_dir = if use_stamps {
                        frame.bidi.direction_at(bidi_ctl::peek_line_abs(
                            frame.evicted,
                            history,
                            off,
                        ))
                    } else {
                        bidi_ctl::ParagraphDir::Default
                    };
                    let (link_hover, link_tip) = match &self.link_hover {
                        Some(h) if h.pane_id == pane.id => {
                            let row = if h.row < 0 {
                                scroll::PEEK_ROW
                            } else {
                                h.row as usize
                            };
                            (Some((row, h.start_col, h.end_col)), Some(&h.target))
                        }
                        _ => (None, None),
                    };
                    let view = render::PaneView {
                        rect: *rect,
                        focused,
                        cursor: if copy_mode {
                            config::CursorStyle::Block
                        } else {
                            cursor_style
                        },
                        cursor_on: cursor_on || copy_mode,
                        bordered,
                        claude: claude_pane,
                        claude_from: if alt || !auto_follow {
                            None
                        } else {
                            frame.claude_from_grid
                        },
                        reorder,
                        bidi_mode: mode,
                        line_dir: &line_dir,
                        search_match: if focused {
                            self.search.as_ref().and_then(|s| s.hl.as_ref())
                        } else {
                            None
                        },
                        search_all: if focused { &search_all } else { &[] },
                        marks: &frame.marks,
                        link_hover,
                        link_tip,
                        peek_dir,
                        scroll_px: if alt || !self.config.smooth_scroll_on() {
                            0
                        } else {
                            let sub = self.smooth.get(&pane.id).map(|s| s.subline).unwrap_or(0.0);
                            scroll::offset_px(sub, renderer.cell_h)
                        },
                    };
                    // after the view: an image rides the same sub-line
                    // shift as the row it is anchored to
                    sprites.extend(render::image_sprites(
                        *rect,
                        renderer.cell_w,
                        renderer.cell_h,
                        frame.evicted.saturating_add(history),
                        off,
                        view.scroll_px,
                        &frame.images,
                        frame.columns,
                        &|line| {
                            let vrow = line as i64 - (frame.evicted.saturating_add(history)) as i64
                                + off as i64;
                            if vrow < 0 || vrow as usize >= frame.rows {
                                return false;
                            }
                            let span = frame.row_spans[vrow as usize].clone();
                            let text: String = frame.cells[span].iter().map(|c| c.c).collect();
                            crate::bidi::line_is_rtl_visual(&text)
                        },
                    ));
                    let rows = frame.rows;
                    let visual = pane.visual_selection(frame.selection.as_ref());
                    renderer.draw_pane_with_selection(&mut verts, &view, frame, visual);
                    if let Some(sticky) = frame.sticky.as_ref().filter(|_| sticky_on && !copy_mode)
                    {
                        renderer.draw_sticky(&mut verts, *rect, sticky);
                    }
                    // Smooth scroll's sub-line remainder is the fraction's
                    // unit: lines in [0, 1) added to display_offset. Zero on
                    // the alternate screen and with smooth scroll off.
                    let fraction = if view.scroll_px > 0 {
                        self.smooth.get(&pane.id).map_or(0.0, |s| s.subline)
                    } else {
                        0.0
                    };
                    let place = scrollbar::Place::new(history as usize + rows, rows, off as usize)
                        .with_fraction(fraction);
                    let side = self.config.scrollbar.side();
                    let width = sb_width;
                    let autohide = self.config.scrollbar.autohide_on();
                    let room = sb_content
                        .map(|c| scrollbar::room_px(pi, &rects, side, c, sb_pad))
                        .unwrap_or(0);
                    let now = Instant::now();
                    self.bars.observe(pane.id, off as usize, now);
                    let engaged = self.bars.hover == Some(pane.id) || self.bars.dragging(pane.id);
                    if scrollbar::shown(autohide, engaged, self.bars.last_of(pane.id), now) {
                        if let Some(geom) = scrollbar::layout(*rect, side, width, room, place, alt)
                        {
                            // clip to the gutter, so a quad cannot land on a cell
                            renderer.draw_scrollbar(
                                &mut verts, geom.track, geom.track, geom.thumb, engaged,
                            );
                            self.bars.mark_painted(pane.id);
                        }
                    }
                }
                renderer.use_ui_metrics(true);
                let hint = copy_mode_text(focused_copy, self.macros.recording());
                let find = match (&self.search, &hint) {
                    (Some(s), _) => Some(render::Corner::Find {
                        query: &s.query,
                        regex: s.regex,
                        count: search_tail(s.status),
                    }),
                    (None, Some(hint)) => Some(render::Corner::Hint(hint)),
                    (None, None) => None,
                };
                renderer.draw_chrome(
                    &mut verts,
                    px.width as usize,
                    px.height as usize,
                    &tab_infos,
                    find,
                    elevate::title_badge(self.elevated),
                );
                if let Some((geo, section)) = &side_geo {
                    renderer.draw_side(&mut verts, geo, *section, &self.side, &side_tabs);
                }
                let (fw, fh) = (px.width as usize, px.height as usize);
                if self.compose.open {
                    renderer.draw_compose(&mut verts, fw, fh, &self.compose);
                }
                if let Some(view) = &self.diff {
                    renderer.draw_diff(&mut verts, fw, fh, view);
                }
                if self.cockpit {
                    renderer.draw_cockpit(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &cockpit_entries,
                        self.cockpit_sel,
                    );
                }
                if settings_open {
                    let menu = self
                        .settings_menu
                        .as_ref()
                        .map(|(kind, query, sel, scroll)| render::settings::MenuView {
                            kind: *kind,
                            query,
                            sel: *sel,
                            current: settings_menu_current,
                            scroll: *scroll,
                            items: &settings_menu_items,
                        });
                    let value = |row: Row| {
                        let found = settings_values.iter().find(|(r, _)| *r == row);
                        found.map_or(Value::Pick(None), |(_, v)| v.clone())
                    };
                    renderer.draw_settings(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::settings::View {
                            value: &value,
                            query: &self.settings_query,
                            focus: self.settings_focus,
                            hover: self.settings_hover,
                            menu,
                        },
                    );
                }
                if let Some((rows, sel, capturing, flash)) = &shortcuts_view {
                    renderer.draw_shortcuts(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        rows,
                        *sel,
                        *capturing,
                        flash.as_deref(),
                    );
                }
                for view in &palette_views {
                    if let Some(anchor) = view.anchor {
                        renderer.draw_menu(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &view.rows,
                            view.sel,
                            view.first,
                            anchor,
                            view.width,
                            &view.query,
                        );
                    } else {
                        renderer.draw_palette(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &view.query,
                            &view.rows,
                            view.sel,
                            view.head,
                        );
                    }
                }
                if let Some((names, previews, sel)) = &posh_view {
                    renderer.draw_posh(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        names,
                        previews,
                        *sel,
                    );
                }
                // The cards come after the palette, as they do for the keys: a
                // failed SFTP step reopens the list and says why over it.
                renderer.clear_card_buttons();
                let link_card = self.blocked_link.is_some();
                let card = if link_card {
                    Some(input::CardKind::Link)
                } else if self.pending_paste.is_some() {
                    Some(input::CardKind::Paste)
                } else {
                    ask_card.then_some(input::CardKind::Ask)
                };
                let now = Instant::now();
                let was = self.card_shown;
                self.card_shown = input::card_shown(was, card, now);
                if card == Some(input::CardKind::Ask) && self.card_shown != was {
                    self.asks.wait_again(now); // only now can it be read
                }
                if let Some(p) = &self.pending_paste {
                    let (preview, heading, hint) = if p.editing {
                        // The edit cursor sits at the end: show the tail of
                        // the wrapped text so the change stays visible.
                        let mut rows = card_preview(PendingKind::Command, &p.text);
                        if rows.len() > LUA_CARD_ROWS {
                            rows = rows.split_off(rows.len() - LUA_CARD_ROWS);
                        }
                        if let Some(last) = rows.last_mut() {
                            last.push('▌');
                        }
                        (
                            rows,
                            Some(tr("تحرير قبل الإرسال", "Edit before sending")),
                            Some(tr(
                                "Enter إرسال · Esc رجوع · Shift+Enter سطر جديد",
                                "Enter send · Esc back · Shift+Enter new line",
                            )),
                        )
                    } else {
                        let all = card_preview(p.kind, &p.text);
                        let preview = if p.kind == PendingKind::ApproveLua {
                            lua_card_window(&all, p.scroll).0
                        } else {
                            all
                        };
                        let heading = p.kind.heading();
                        let hint = p.editable().then(|| {
                            tr(
                                "Enter تأكيد · Esc إلغاء · Ctrl+E تحرير",
                                "Enter confirm · Esc cancel · Ctrl+E edit",
                            )
                        });
                        (preview, heading, hint)
                    };
                    renderer.draw_paste_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::PasteCard {
                            lines: p.lines,
                            chars: p.chars,
                            reason: &p.reason,
                            preview: &preview,
                            heading,
                            hint,
                        },
                    );
                }
                if let Some(block) = &self.blocked_link {
                    // It covers a paste card, whose buttons are out of sight
                    renderer.clear_card_buttons();
                    if block.is_app_error {
                        renderer.draw_app_error(
                            &mut verts,
                            px.width as i32,
                            px.height as i32,
                            &block.reason,
                            &block.shown,
                        );
                    } else {
                        renderer.draw_link_block(
                            &mut verts,
                            px.width as usize,
                            px.height as usize,
                            &block.reason,
                            &block.shown,
                            block.confirm.is_some(),
                        );
                    }
                }
                if let Some(card) = self.asks.card().filter(|_| ask_card) {
                    // over the palette the SFTP browser is in
                    renderer.clear_card_buttons();
                    let (line, preview) = card.text();
                    renderer.draw_paste_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        &render::PasteCard {
                            lines: 0,
                            chars: 0,
                            reason: &line,
                            preview: &preview,
                            heading: Some(&card.title()),
                            hint: None,
                        },
                    );
                }
                if let Some(msg) = &close_msg {
                    renderer.draw_close_guard(
                        &mut verts,
                        px.width as usize,
                        px.height as usize,
                        msg,
                        can_keep,
                    );
                }
                // Phase 3: the hover tooltip is topmost — after every overlay.
                // Nothing may re-show it by itself: the pointer has not moved.
                if tip_covered {
                    renderer.tip = None;
                }
                renderer.draw_tip(&mut verts, px.width as usize, px.height as usize);
                renderer.use_ui_metrics(false);
            }
            // renderer still warming up on its thread: clear-only dark frame
            _ => {}
        }
        if let (Some(notice), Some(renderer)) = (&config_notice, self.renderer.as_mut()) {
            renderer.use_ui_metrics(true);
            renderer.draw_config_notice(
                &mut verts,
                px.width as i32,
                px.height as i32,
                &notice.text,
                notice.until.is_none(),
            );
            renderer.use_ui_metrics(false);
        }
        // the IME candidate window sits at the focused cursor. After the
        // IME context is rebuilt the same box has to be sent again.
        let spot = self.renderer.as_ref().and_then(|r| r.ime_spot);
        if let Some((x, y, w, h)) = keyroute::ime_area_due(self.ime_spot, spot, self.ime_area_reset)
        {
            window.set_ime_cursor_area(
                PhysicalPosition::new(x, y),
                winit::dpi::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32),
            );
            self.ime_spot = Some((x, y, w, h));
            self.ime_area_reset = false;
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.trail_frame_done();
        }
        let Some(gpu) = self.gpu.as_mut() else {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            return;
        };
        // During a Windows resize, the live client size can advance ahead of
        // Resized events. Use the same size for geometry and the swapchain.
        let surface_resized = gpu.resize(px.width, px.height);
        if surface_resized {
            self.last_frame_size = None;
        }
        // new glyphs were rasterized this frame: sync the atlas texture
        let mut heal = false;
        let mut atlas_changed = false;
        if let Some(renderer) = self.renderer.as_mut() {
            atlas_changed |= gpu.upload_atlas(&mut renderer.atlas);
            // an atlas reset mid-frame leaves earlier quads with stale uvs:
            // one more redraw re-emits everything from the fresh atlas
            heal = renderer.atlas.generation != self.atlas_generation;
            if heal {
                gpu.redraw_whole();
            }
            self.atlas_generation = renderer.atlas.generation;
        }
        // BAYAN_ATLAS_STRESS: shape a big spread of unique glyphs before the
        // first present, forcing a page grow — proves the array texture path
        // draws page-1 glyphs without corrupting page 0 (no input injection).
        if dev_hook("BAYAN_ATLAS_STRESS").is_some() {
            if let Some(r) = self.renderer.as_mut() {
                // persistent overlay (re-emitted every frame) so the second
                // atlas page's glyphs stay on screen for verification
                r.stress_atlas(&mut verts, px.width as usize, px.height as usize);
                atlas_changed |= gpu.upload_atlas(&mut r.atlas);
            }
        }
        // differential redraw: an identical quad set + unchanged atlas means
        // the frame is pixel-for-pixel the last one — skip the submit. (An
        // atlas upload this frame always redraws; so does a heal.)
        let frame_bytes = bytemuck::cast_slice::<gpu::Vertex, u8>(&verts);
        let mut extended = Vec::new();
        let frame_key: &[u8] = if sprites.is_empty() {
            frame_bytes
        } else {
            extended.extend_from_slice(frame_bytes);
            for sprite in &sprites {
                extended.extend_from_slice(&sprite.cookie.to_le_bytes());
                extended.extend_from_slice(bytemuck::cast_slice(&sprite.verts));
            }
            &extended
        };
        let unchanged = frame_unchanged(
            self.last_frame_size == Some(px),
            &self.last_frame,
            frame_key,
            atlas_changed || heal,
        );
        if unchanged {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            return;
        }
        // before the renderer the window is already the theme's colour
        let bg = self
            .renderer
            .as_ref()
            .map_or_else(|| render::resolved_colors(&self.config).bg, |r| r.bg);
        let quads: Vec<gpu::ImageQuad<'_>> = sprites
            .iter()
            .map(|sprite| gpu::ImageQuad {
                cookie: sprite.cookie,
                width: sprite.width,
                height: sprite.height,
                rgba: &sprite.rgba,
                verts: &sprite.verts,
            })
            .collect();
        // GDI has nowhere to draw while a window is hidden, so the first
        // picture needs the window shown first: cloaked, until it is there.
        #[cfg(windows)]
        let cloaked = if !self.first_frame && gpu.is_software() {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => {
                    let hwnd = h.hwnd.get() as _;
                    screen::cloak(hwnd, true);
                    window.set_visible(true);
                    Some(hwnd)
                }
                _ => None,
            }
        } else {
            None
        };
        let rendered = {
            let _span = crate::prof::span(1);
            gpu.render(
                &verts,
                &quads,
                self.renderer.as_ref().map_or(&[], |r| &r.atlas.pages),
                bg,
                self.renderer.as_ref().map_or(255, |r| r.content_alpha),
            )
        };
        // `quads` holds references into `sprites`; end that borrow before the
        // scratch buffers move back into `self`.
        drop(quads);
        #[cfg(windows)]
        if let Some(hwnd) = cloaked {
            screen::cloak(hwnd, false);
        }
        if self.gpu.as_ref().is_some_and(screen::Screen::is_dead) {
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            self.replace_lost_gpu();
            return;
        }
        if !rendered {
            // Retry once after reconfiguring, without spinning on occlusion.
            // `request_redraw` no-ops while the window is not showing, so a
            // surface that comes back occluded does not schedule another entry.
            self.last_frame_size = None;
            self.frame_verts = verts;
            self.frame_sprites = sprites;
            let lost = self.gpu.as_mut().is_some_and(|g| g.take_lost());
            if surface_resized || heal || lost {
                self.request_redraw();
            }
            return;
        }
        crate::prof::frame_presented();
        crate::prof::note_present();
        if let Some(screen::Screen::Gpu(gpu)) = self.gpu.as_ref() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            if dev_hook("BAYAN_LOSE_GPU").is_some() && !ONCE.is_completed() {
                ONCE.call_once(|| gpu.lose());
                self.request_redraw();
            }
        }
        if self.gpu.as_mut().is_some_and(|g| g.take_gpu_request()) {
            self.warm_gpu = Some(warm_gpu(self.proxy.clone()));
        }
        self.last_frame.clear();
        self.last_frame.extend_from_slice(frame_key);
        self.last_frame_size = Some(px);
        if heal {
            // this frame's early quads were stale; the next one replaces them
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.redraw_whole();
            }
        }
        self.frame_verts = verts;
        self.frame_sprites = sprites;
        if heal {
            self.request_redraw();
        }
        if !self.first_frame {
            self.first_frame = true;
            window.set_visible(true);
            // ShowWindow can deliver a paint before it returns. That paint
            // must not latch "hidden" from the pre-show visibility bit.
            self.hidden.set(false);
            // winit reapplies ITS OWN style flags on visibility changes,
            // wiping the layered bit — restore the configured alpha after
            self.apply_opacity();
            crate::prof::mark("first frame presented");
        }
    }

    /// How often a flooding pane is read (`pace::look_every`).
    pub(crate) fn look_every(&self, id: u64) -> std::time::Duration {
        let seen = self.shown() && self.pane_on_active_tab(id);
        let typed = self.typed_panes().contains(&id);
        crate::pace::look_every(seen, typed.then(|| self.last_input.elapsed()))
    }

    /// The panes a key goes to: the focused one, and the others of its tab
    /// that broadcast sends it to.
    fn typed_panes(&self) -> Vec<u64> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        std::iter::once(tab.focused)
            .chain(self.broadcast_targets())
            .filter_map(|pi| Some(tab.panes.get(pi)?.id))
            .collect()
    }

    /// Read the flooding panes whose time has come, or the pane `id` at once
    /// because it is about to report something that follows its output. Returns when
    /// the next is due.
    pub(crate) fn look_at_floods(&mut self, id: Option<u64>) -> Option<Instant> {
        let now = Instant::now();
        for id in self.typed_panes() {
            let every = self.look_every(id);
            if let Some((ti, pi)) = self.find_pane(id) {
                self.tabs[ti].panes[pi].session.look_sooner(now, every);
            }
        }
        let due: Vec<u64> = self
            .tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter(|p| match id {
                Some(id) => p.id == id && p.session.look_again_at().is_some(),
                None => p.session.look_again_at().is_some_and(|at| now >= at),
            })
            .map(|p| p.id)
            .collect();
        for id in due {
            let every = self.look_every(id);
            let Some((ti, pi)) = self.find_pane(id) else {
                continue;
            };
            if self.tabs[ti].panes[pi].session.look_again(now, every) {
                if let Some(fix) = self.spell_fix.as_mut().filter(|fix| fix.pane == id) {
                    fix.output(Instant::now());
                }
                self.bump_reader();
                self.wakeup(id);
            }
        }
        self.tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter_map(|p| p.session.look_again_at())
            .min()
    }

    /// New output on a pane. A live wheel or a touch still inside [`scroll::WHEEL_MS`]
    /// is kept; only a stale fraction at the bottom is dropped.
    pub(crate) fn wakeup(&mut self, id: u64) {
        self.link_cache.invalidate_pane(id);
        // The row that was hovered may have moved. Drop the tooltip
        // and the click target together, or they can disagree.
        if self.link_hover.as_ref().is_some_and(|h| h.pane_id == id) {
            self.clear_link_hover();
        }
        if !self.first_output {
            self.first_output = true;
            self.restart_blink();
            crate::prof::mark("first pty output");
        }
        if let Some((ti, pi)) = self.find_pane(id) {
            let now = Instant::now();
            self.tabs[ti].panes[pi].last_output = Some(now);
            self.last_pty = Some(now);
            if self.focused_pane_id() == Some(id) {
                self.side.output(now);
                if let Some(view) = self.diff.as_mut() {
                    view.output(now);
                }
            }
            // One read of the new lines feeds both captured build issues and
            // the notify-only triggers. The cursor advances even with no
            // triggers, so a later config reload starts at today's output.
            let pane = &mut self.tabs[ti].panes[pi];
            let new_text = pane.session.new_output();
            if issues::remember(&mut pane.issues, issues::capture(&new_text)) {
                self.request_redraw();
            }
            if !self.triggers.is_empty() {
                for (action, line) in self.triggers.fire_text(&new_text, now) {
                    match action {
                        trigger::TriggerAction::Toast => {
                            let body = link::preview(line.trim(), 200);
                            self.toast_from_pty(tr("بيان — مُشغِّل", "Bayan — trigger"), &body);
                        }
                        trigger::TriggerAction::Bell => {
                            let _ = self.proxy.send_event(UserEvent::Bell(id));
                        }
                    }
                }
            }
            let f = self.tabs[ti].panes[pi].session.scroll_facts();
            let (alt, following) = (f.alt, f.offset == 0);
            // The password prompt sits on the cursor's own line, which the
            // completed-lines scan above never returns. Alt-screen TUIs are
            // exempt: an editor showing "password:" is not a prompt.
            let locked = !alt
                && passlock::asks_password(&self.tabs[ti].panes[pi].session.cursor_line_text());
            if self.tabs[ti].panes[pi].pass_lock != locked {
                self.tabs[ti].panes[pi].pass_lock = locked;
                self.request_redraw();
            }
            let was_alt = self.alt_seen.insert(id, alt).unwrap_or(false);
            scroll::apply_alt_screen(&mut self.smooth, id, was_alt, alt);
            scroll::apply_output(&mut self.smooth, id, following, now);
            let ris = self.tabs[ti].panes[pi].session.take_ris();
            if ris {
                self.mouse.note_ris(id);
            }
        }
        // the chunk may have enabled focus reporting; tell the
        // program whether the window is looking at it
        self.sync_focus(None);
        // The grid is already updated. Paint only the tab that is on
        // screen, and not at all while the window itself is hidden:
        // a deferred frame is drawn once on restore. A background tab
        // while the window is up leaves the busy-dot pulse to repaint
        // the tab bar; this chunk does not.
        let on_screen = self.pane_on_active_tab(id);
        match gate_paint(self.shown(), on_screen) {
            // A frame that costs a lot here is followed by a rest; the
            // held-back one is drawn from `about_to_wait`.
            PaintGate::Redraw => {
                if self.pace.output(Instant::now(), self.last_input) {
                    self.request_redraw();
                }
            }
            PaintGate::Defer => {
                // The active tab is what the screen reader speaks. Publish
                // without entering `redraw`, so a hidden window still
                // announces and a minimized one does not present. The
                // restore path paints when the window is showing again.
                if on_screen {
                    self.publish_reader();
                }
            }
            PaintGate::Skip => {}
        }
    }
}

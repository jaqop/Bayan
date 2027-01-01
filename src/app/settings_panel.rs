//! The settings card and the shortcut editor: input, values, and saving config.json.

use crate::*;

impl App {
    /// Keyboard while the shortcuts editor is open: arrows select, Enter
    /// captures, Delete restores a default, Esc closes (or cancels a
    /// capture). A capture takes the next bindable chord.
    pub(crate) fn shortcuts_input(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        let _ = el;
        let Some(st) = self.shortcuts.as_mut() else {
            return;
        };
        let n = keybinds::Action::ALL.len();
        if st.capturing {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                st.capturing = false;
                self.request_redraw();
                return;
            }
            let (ctrl, shift, alt) = (
                self.modifiers.control_key(),
                self.modifiers.shift_key(),
                self.modifiers.alt_key(),
            );
            let Some(chord) = keybinds::chord_from(event.physical_key, ctrl, shift, alt) else {
                return; // a bare modifier — keep waiting for the real key
            };
            if !chord.is_bindable() {
                st.flash = Some(
                    tr(
                        "الاختصار يحتاج Ctrl أو Alt أو مفتاح F",
                        "A shortcut needs Ctrl, Alt or an F key",
                    )
                    .to_string(),
                );
                st.capturing = false;
                self.request_redraw();
                return;
            }
            let action = keybinds::Action::ALL[st.sel];
            if let Some(owner) = keybinds::lookup(&self.keymap, chord) {
                if owner != action {
                    st.flash = Some(lang::trf(
                        "«{name}» يستخدم هذا الاختصار",
                        "“{name}” already uses this shortcut",
                        &[("name", owner.label())],
                    ));
                    st.capturing = false;
                    self.request_redraw();
                    return;
                }
            }
            st.capturing = false;
            st.flash = None;
            self.set_binding(action, chord);
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.shortcuts = None;
                self.save_config();
                self.request_redraw();
            }
            Key::Named(
                key @ (NamedKey::ArrowUp
                | NamedKey::ArrowDown
                | NamedKey::PageUp
                | NamedKey::PageDown
                | NamedKey::Home
                | NamedKey::End),
            ) => {
                let to = match key {
                    NamedKey::ArrowUp => keyroute::cycle(st.sel, -1, n),
                    NamedKey::ArrowDown => keyroute::cycle(st.sel, 1, n),
                    NamedKey::PageUp => st.sel.saturating_sub(8),
                    NamedKey::PageDown => (st.sel + 8).min(n - 1),
                    NamedKey::Home => 0,
                    _ => n - 1,
                };
                self.select_shortcut(to);
            }
            Key::Named(NamedKey::Enter) => {
                st.capturing = true;
                let at = st.sel;
                self.select_shortcut(at);
            }
            Key::Named(NamedKey::Delete) | Key::Named(NamedKey::Backspace) => {
                let action = keybinds::Action::ALL[st.sel];
                st.flash = None;
                self.clear_binding(action);
            }
            _ => {}
        }
    }

    /// Put the shortcuts editor on row `i`, in sight.
    pub(crate) fn select_shortcut(&mut self, i: usize) {
        if let Some(st) = self.shortcuts.as_mut() {
            st.sel = i;
            st.flash = None;
        }
        if let Some((r, w)) = self.renderer.as_mut().zip(self.window.as_ref()) {
            let s = w.inner_size();
            let n = keybinds::Action::ALL.len();
            r.reveal_shortcut((s.width as usize, s.height as usize), n, i);
        }
        self.request_redraw();
    }

    /// Turn the wheel `rows` rows down over the shortcuts editor.
    pub(crate) fn scroll_shortcuts(&mut self, rows: i32) {
        if let Some((r, w)) = self.renderer.as_mut().zip(self.window.as_ref()) {
            let s = w.inner_size();
            let n = keybinds::Action::ALL.len();
            r.scroll_shortcuts((s.width as usize, s.height as usize), n, rows);
        }
        self.request_redraw();
    }

    pub(crate) fn open_shortcuts(&mut self) {
        self.shortcuts = Some(ShortcutsState::default());
        if let Some(r) = self.renderer.as_mut() {
            r.shortcuts_scroll = 0;
        }
        self.request_redraw();
    }

    /// Store a binding (pruned back out if it IS the default) and rebuild
    /// the live keymap.
    pub(crate) fn set_binding(&mut self, action: keybinds::Action, chord: keybinds::Chord) {
        let stored = if chord == action.default_chord() {
            None
        } else {
            Some(chord.to_config())
        };
        apply_shortcut(
            &mut self.json_config.keybinds,
            &mut self.config.keybinds,
            action.id(),
            stored,
        );
        self.keymap = keybinds::effective_map(&self.config);
        self.request_redraw();
    }

    pub(crate) fn clear_binding(&mut self, action: keybinds::Action) {
        apply_shortcut(
            &mut self.json_config.keybinds,
            &mut self.config.keybinds,
            action.id(),
            None,
        );
        self.keymap = keybinds::effective_map(&self.config);
        self.request_redraw();
    }

    /// A click while the shortcuts editor is open: a row selects and starts
    /// a capture; anywhere else closes (saving).
    pub(crate) fn shortcuts_click(&mut self, px: f64, py: f64) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        let n = keybinds::Action::ALL.len();
        let Some(lay) = self
            .renderer
            .as_ref()
            .map(|r| r.shortcuts_layout(fw, fh, n))
        else {
            return;
        };
        if !render::rect_hit(lay.card, px, py) {
            self.shortcuts = None;
            self.save_config();
            self.request_redraw();
            return;
        }
        if let Some(i) = lay.row_at(px, py) {
            if let Some(st) = self.shortcuts.as_mut() {
                st.sel = i;
                st.capturing = true;
                st.flash = None;
                self.request_redraw();
            }
        }
    }

    /// A panel edit lands in the runtime config and in the JSON document.
    /// Lua-only values stay on `config` and are not copied here.
    pub(crate) fn remember<T: Clone>(
        &mut self,
        value: T,
        write: impl Fn(&mut config::UserConfig, T),
    ) {
        write(&mut self.config, value.clone());
        write(&mut self.json_config, value);
    }

    pub(crate) fn save_config(&mut self) {
        if !elevate::may_write_bayan(self.elevated) {
            self.report_error(
                tr("نافذة مسؤول", "Administrator window"),
                tr(
                    "لا يُحفظ الإعداد من نافذة المسؤول.",
                    "Settings are not saved from an administrator window.",
                ),
            );
            return;
        }
        let bytes = match save_bytes(&self.config_load_error, &self.json_config) {
            Ok(bytes) => bytes,
            Err(error) => {
                if self.config_load_error.is_some() {
                    self.report_config_load_error();
                } else {
                    self.report_error(tr("تعذر حفظ الإعدادات", "Could not save settings"), &error);
                }
                return;
            }
        };
        // Arm the watcher before the rename, so the event that rename
        // produces is recognized as ours and not loaded back.
        self.config_watch.note_self_write(&bytes);
        if let Err(error) = config::write_bytes(&bytes) {
            self.config_watch.finish_self_write(false);
            self.report_error(
                tr("تعذر حفظ الإعدادات", "Could not save settings"),
                &error.to_string(),
            );
        } else {
            self.config_watch.finish_self_write(true);
        }
    }

    /// Apply a config.json change that did not come from the settings panel.
    ///
    /// Fields the file changed since the last load take the file's value.
    /// Every other field keeps the live panel value. The plan is
    /// `diff(live, merged)` via [`decide_reload`]. A bad file leaves
    /// `self.config` as it was. Font and color changes rebuild the renderer;
    /// when that renderer arrives, `relayout_active` resizes every PTY.
    /// Padding alone resizes with the metrics already on screen.
    pub(crate) fn apply_config_reload(&mut self, msg: config_watch::ReloadMsg) {
        // The merge runs on the JSON document, where panel edits also land.
        let decision = decide_reload(&self.json_config, self.settings.is_some(), msg);
        if let Some(error) = decision.load_error {
            self.config_load_error = Some(error.clone());
            self.config_notice = Some(ConfigNotice {
                text: config_watch::parse_error_notice(&error),
                until: None,
            });
            self.request_redraw();
            return;
        }
        self.config_load_error = None;
        // The running config also holds config.lua's overrides. A field the
        // file changed takes the file's value there too; every other field
        // keeps what is on screen. No script runs on a reload: a new hash in
        // `lua_approvals` is honoured by the confirm card or the next launch.
        let (runtime, _) =
            config_watch::merge_reload(&self.json_config, &self.config, &decision.config);
        let (plan, deferred) = plan_against_live(&self.config, &runtime);
        let decision = ReloadDecision {
            plan,
            deferred,
            ..decision
        };
        self.json_config = decision.config.clone();
        let language = decision.plan.language && runtime.lang() != self.config.lang();
        // the bar's side and width decide the gutter, so the grid moves
        let bar_moved = runtime.scrollbar != self.config.scrollbar
            || runtime.side_panel != self.config.side_panel;
        // renderer-stored appearance: a file edit rebuilds like a panel edit
        let appearance_changed = self.config.inactive_dim_alpha() != runtime.inactive_dim_alpha()
            || self.config.cursor_thickness_pct() != runtime.cursor_thickness_pct()
            || self.config.cursor_color_override() != runtime.cursor_color_override()
            || self.config.unfocused_cursor_hollow() != runtime.unfocused_cursor_hollow()
            || self.config.pane_border_px() != runtime.pane_border_px()
            || self.config.bold_as_bright_on() != runtime.bold_as_bright_on()
            || self.config.min_contrast() != runtime.min_contrast()
            || self.config.line_height() != runtime.line_height()
            || self.config.bold_weight() != runtime.bold_weight()
            || self.config.digit_shaping() != runtime.digit_shaping();
        let topmost_changed = self.config.always_on_top_on() != runtime.always_on_top_on();
        let title_mode_changed = self.config.tab_title_mode() != runtime.tab_title_mode();
        let (was, is) = (&self.config.side_panel, &runtime.side_panel);
        self.side.reconfigured(was, is, Instant::now());
        self.config = runtime;
        // #24: a title-mode change renames every tab from its focused pane.
        if title_mode_changed {
            for ti in 0..self.tabs.len() {
                self.refresh_tab_title(ti);
            }
        }
        // `profiles` is live: the picker, the palette and the next `-p`
        // lookup all read the rebuilt merged list. An elevated window never
        // merges custom profiles — their commands come from config.json.
        self.refresh_shell_profiles();
        self.reapply_image_limits();
        self.triggers = trigger::TriggerSet::compile(&self.config.triggers);
        new_lines::set_triggers(!self.triggers.is_empty());
        // a forward whose spec left the config stops with it
        let gone: Vec<forwards::Spec> = self
            .forwards
            .iter()
            .map(|r| r.spec.clone())
            .filter(|spec| !self.config.ssh_forwards.contains(spec))
            .collect();
        for spec in gone {
            self.stop_forward(&spec);
        }
        if language {
            lang::set(self.config.lang());
            self.apply_icon();
        }
        if decision.plan.keybinds {
            self.keymap = keybinds::effective_map(&self.config);
        }
        if decision.plan.opacity {
            self.apply_opacity();
        }
        if topmost_changed {
            self.apply_always_on_top();
        }
        let rebuild = decision.plan.font || decision.plan.colors || appearance_changed;
        if rebuild {
            self.rebuild_renderer();
        } else if decision.plan.padding || decision.plan.hide_bar || bar_moved {
            self.relayout_active();
        }
        self.config_notice = reload_notice(decision.replaced, &decision.deferred);
        self.serve_ctl();
        self.serve_agents();
        self.request_redraw();
    }

    /// Image caps are live. The shared budget and every open pane pick up
    /// the file's `images` block; placements already drawn stay, and the
    /// next Sixel or Kitty image is charged against the new caps.
    pub(crate) fn reapply_image_limits(&mut self) {
        let limits = self.config.images.limits();
        self.image_budget.set_limits(limits);
        let limits = self.image_budget.limits();
        for tab in &self.tabs {
            for pane in &tab.panes {
                pane.session.apply_image_limits(limits);
            }
        }
    }

    pub(crate) fn report_config_load_error(&mut self) {
        if let Some(error) = &self.config_load_error {
            let detail = format!(
                "{}\n{}",
                error,
                tr(
                    "أصلح ملف config.json. بيان يُبقي آخر إعدادات سليمة ويعيد التحميل عند إصلاح الملف.",
                    "Fix config.json. Bayan is keeping the last good settings and will reload when the file is valid.",
                )
            );
            self.report_error(
                tr("تعذّر تحميل الإعدادات", "Could not load settings"),
                &detail,
            );
        }
    }

    pub(crate) fn close_settings(&mut self) {
        self.settings = None;
        self.settings_menu = None;
        self.settings_hover = None;
        if let Some(r) = self.renderer.as_mut() {
            r.tip = None;
            r.settings_scroll = 0; // next open starts at the top
        }
        self.save_config(); // persist on close
        self.request_redraw();
    }

    /// UI/UX 3c/3d: installed monospace fonts, Arabic-capable families (with
    /// Auto), or shell profile names — filtered by the dropdown's query. Free
    /// so the draw path can call it while holding the renderer borrow.
    pub(crate) fn menu_choices(
        r: Option<&render::Renderer>,
        profiles: &[shells::Shell],
        kind: u8,
        query: &str,
    ) -> Vec<String> {
        let all: Vec<String> = match kind {
            0 => r.map(|r| r.font_choices()).unwrap_or_default(),
            1 => {
                let mut v = vec![tr("تلقائي", "Auto").to_string()];
                v.extend(r.map(|r| r.arabic_font_choices()).unwrap_or_default());
                v
            }
            _ => profiles.iter().map(|s| s.name.clone()).collect(),
        };
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|n| n.to_lowercase().contains(&q))
            .collect()
    }

    /// UI/UX 3c/3d: the filtered choice list for a dropdown kind.
    /// 3 = cursor colour presets, 4 = startup directory, 5 = language.
    pub(crate) fn settings_menu_items(&self, kind: u8, query: &str) -> Vec<String> {
        let all: Vec<String> = match kind {
            3 => config::CURSOR_COLOR_PRESETS
                .iter()
                .map(|(en, ar, _)| tr(ar, en).to_string())
                .collect(),
            4 => self.startup_dir_choices(),
            5 => return language_choices(query).into_iter().map(|c| c.1).collect(),
            _ => {
                return Self::menu_choices(
                    self.renderer.as_ref(),
                    &self.shell_profiles,
                    kind,
                    query,
                )
            }
        };
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            all
        } else {
            all.into_iter()
                .filter(|n| n.to_lowercase().contains(&q))
                .collect()
        }
    }

    /// The choice in force among `items` of the list `kind`.
    pub(crate) fn settings_menu_current(&self, kind: u8, items: &[String]) -> Option<usize> {
        let current = match kind {
            0 => self.config.font_family.clone().unwrap_or_else(|| {
                let r = self.renderer.as_ref();
                r.map(|r| r.family().to_string()).unwrap_or_default()
            }),
            1 => self
                .config
                .arabic_font
                .clone()
                .unwrap_or_else(|| tr("تلقائي", "Auto").into()),
            3 => self.cursor_color_label(),
            4 => self.startup_dir_label(),
            5 => language_choice_name(self.config.language.as_ref().map(|_| self.config.lang())),
            _ => self
                .shell_profiles
                .iter()
                .find(|s| s.command == self.config.shell_program())
                .map(|s| s.name.clone())
                .unwrap_or_default(),
        };
        items.iter().position(|n| *n == current)
    }

    pub(crate) fn open_settings_menu(&mut self, kind: u8) {
        let items = self.settings_menu_items(kind, "");
        let sel = self.settings_menu_current(kind, &items).unwrap_or(0);
        self.settings_menu = Some((
            kind,
            String::new(),
            sel,
            sel.saturating_sub(render::MENU_ROWS / 2)
                .min(items.len().saturating_sub(render::MENU_ROWS)),
        ));
        self.request_redraw();
    }

    pub(crate) fn apply_menu_choice(&mut self, name: &str) {
        let Some((kind, ..)) = self.settings_menu.clone() else {
            return;
        };
        match kind {
            0 => {
                self.remember(name.to_string(), |c, v| c.font_family = Some(v));
                self.rebuild_renderer();
            }
            1 => {
                self.remember(name.to_string(), |c, v| {
                    c.arabic_font = if v == tr("تلقائي", "Auto") {
                        None
                    } else {
                        Some(v)
                    }
                });
                self.rebuild_renderer();
            }
            3 => {
                if let Some((_, _, hex)) = config::CURSOR_COLOR_PRESETS
                    .iter()
                    .find(|(en, ar, _)| tr(ar, en) == name)
                {
                    self.remember(hex.map(str::to_string), |c, v| c.cursor_color = v);
                    self.rebuild_renderer();
                }
            }
            4 => {
                let value: Option<String> = if name == tr("افتراضي", "Default") {
                    None
                } else if name == tr("المنزل", "Home") {
                    std::env::var("USERPROFILE").ok()
                } else {
                    Some(name.to_string())
                };
                self.remember(value, |c, v| c.startup_dir = v);
            }
            5 => {
                if let Some((choice, _)) = language_choices("").into_iter().find(|(_, n)| n == name)
                {
                    self.set_language(choice);
                }
            }
            _ => {
                if let Some(p) = self.shell_profiles.iter().find(|s| s.name == name).cloned() {
                    self.remember(p.command.clone(), |c, v| c.shell = Some(v));
                }
            }
        }
        self.settings_menu = None;
        self.request_redraw();
    }

    /// Scroll an open dropdown by whole rows; the selection stays put.
    pub(crate) fn scroll_settings_menu(&mut self, rows: i32) {
        let Some((kind, query, ..)) = self.settings_menu.clone() else {
            return;
        };
        let n = self.settings_menu_items(kind, &query).len();
        if let Some(m) = self.settings_menu.as_mut() {
            m.3 =
                m.3.saturating_add_signed(rows as isize)
                    .min(n.saturating_sub(render::MENU_ROWS));
        }
        self.request_redraw();
    }

    /// Where the open list is, for clicks and for the pointer over it.
    pub(crate) fn settings_menu_box(&mut self, fw: usize, fh: usize) -> Option<MenuBox> {
        let (kind, query, _, scroll) = self.settings_menu.clone()?;
        let n = self.settings_menu_items(kind, &query).len();
        let r = self.renderer.as_mut()?;
        let lay = r.settings_layout(fw, fh, &self.settings_query);
        let anchor = render::Renderer::settings_menu_anchor(&lay, kind);
        Some(r.settings_menu_layout(fw, fh, anchor, n, scroll))
    }

    pub(crate) fn settings_menu_click(&mut self, px: f64, py: f64, fw: usize, fh: usize) {
        let Some(ml) = self.settings_menu_box(fw, fh) else {
            return;
        };
        if let Some(i) = ml.rows.iter().position(|&r| render::rect_hit(r, px, py)) {
            let Some((kind, query, ..)) = self.settings_menu.clone() else {
                return;
            };
            let items = self.settings_menu_items(kind, &query);
            if let Some(name) = items.get(ml.first + i) {
                self.apply_menu_choice(name);
            }
            return;
        }
        if !render::rect_hit(ml.card, px, py) {
            self.settings_menu = None;
            self.request_redraw();
        }
    }

    /// Text for the settings' search, or for the open list's.
    pub(crate) fn settings_type(&mut self, text: &str) {
        let Some((_, query, sel, scroll)) = self.settings_menu.as_mut() else {
            let query = format!("{}{text}", self.settings_query);
            self.search_settings(query);
            return;
        };
        let all = query.chars().chain(text.chars());
        *query = all.filter(|c| !c.is_control()).take(64).collect();
        (*sel, *scroll) = (0, 0);
        self.request_redraw();
    }

    pub(crate) fn settings_menu_input(&mut self, event: &KeyEvent) {
        let Some((kind, query, sel, scroll)) = self.settings_menu.clone() else {
            return;
        };
        let items = self.settings_menu_items(kind, &query);
        let n = items.len();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.settings_menu = None;
                self.request_redraw();
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(name) = items.get(sel).cloned() {
                    self.apply_menu_choice(&name);
                }
            }
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::ArrowUp) => {
                if n == 0 {
                    return;
                }
                let down = matches!(event.logical_key, Key::Named(NamedKey::ArrowDown));
                let sel = if down {
                    (sel + 1).min(n - 1)
                } else {
                    sel.saturating_sub(1)
                };
                let scroll = if sel < scroll {
                    sel
                } else if sel >= scroll + render::MENU_ROWS {
                    sel + 1 - render::MENU_ROWS
                } else {
                    scroll
                };
                if let Some(m) = self.settings_menu.as_mut() {
                    m.2 = sel;
                    m.3 = scroll.min(n.saturating_sub(render::MENU_ROWS));
                }
                self.request_redraw();
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(m) = self.settings_menu.as_mut() {
                    m.1.pop();
                    m.2 = 0;
                    m.3 = 0;
                }
                self.request_redraw();
            }
            Key::Character(c) => self.settings_type(c),
            _ => {}
        }
    }

    /// What a row of the settings shows now.
    pub(crate) fn setting_value(&self, row: Row) -> Value {
        let c = &self.config;
        let text = |v: String| Value::Text(v);
        let pick = |i: usize| Value::Pick(Some(i));
        fn place<T: PartialEq>(all: &[T], one: T) -> Value {
            Value::Pick(all.iter().position(|v| *v == one))
        }
        match row {
            Row::SystemTheme => Value::Pick(
                theme::appearance_highlight(c)
                    .and_then(|on| theme::APPEARANCE_SEGMENTS.iter().position(|v| *v == on)),
            ),
            Row::Theme => Value::Pick(self.active_theme()),
            Row::Opacity => text(format!("{}%", (c.opacity_level() * 100.0).round() as i32)),
            Row::Padding => text(c.padding_px().to_string()),
            // the family in use, not the one asked for
            Row::Font => text(
                self.renderer
                    .as_ref()
                    .map(|r| r.family().to_string())
                    .unwrap_or_default(),
            ),
            Row::FontSize => {
                let size = c.font_size.unwrap_or(render::DEFAULT_FONT_SIZE);
                text((size as i32).to_string())
            }
            Row::ArabicFont => text(
                self.renderer
                    .as_ref()
                    .and_then(|r| r.arabic_family().map(str::to_string))
                    .unwrap_or_else(|| tr("تلقائي", "Auto").to_string()),
            ),
            Row::LineHeight => text(format!("{}%", (c.line_height() * 100.0).round() as u32)),
            Row::BoldWeight => text(c.bold_weight().to_string()),
            Row::BoldBright => Value::On(c.bold_as_bright_on()),
            Row::Contrast => text(format!("{:.1}:1", c.min_contrast())),
            Row::Ligatures => Value::On(c.ligatures.unwrap_or(true)),
            Row::Digits => pick(c.digit_shaping() as usize),
            Row::Cursor => place(&config::CursorStyle::ALL, c.cursor()),
            Row::CursorColor => text(self.cursor_color_label()),
            Row::CursorThickness => text(format!("{}%", c.cursor_thickness_pct())),
            Row::CursorBlink => Value::On(c.cursor_blink_on()),
            Row::CursorTrail => Value::On(c.cursor_trail_on()),
            Row::CursorUnfocused => pick(usize::from(c.unfocused_cursor_hollow())),
            Row::NewTab => pick(usize::from(c.new_tab_after_current())),
            Row::TabTitle => pick(c.tab_title_mode() as usize),
            Row::HideBar => Value::On(c.hide_single_tab_on()),
            Row::DimPanes => text(c.inactive_dim_alpha().to_string()),
            Row::PaneBorder => text(c.pane_border_px().to_string()),
            Row::FocusMouse => Value::On(c.focus_follows_mouse_on()),
            Row::CopySelect => Value::On(c.copy_on_select_on()),
            Row::CopyTrim => Value::On(c.copy_trim_trailing_on()),
            Row::MiddlePaste => Value::On(c.middle_click_paste_on()),
            Row::PasteWarn => text(c.paste_warn_chars().to_string()),
            Row::WheelSpeed => text(format!(
                "{}%",
                (c.wheel_multiplier() * 100.0).round() as i32
            )),
            Row::AltScroll => Value::On(c.alt_screen_scroll_on()),
            Row::Scrollback => text(c.scrollback_lines().to_string()),
            Row::HideMouse => Value::On(c.hide_mouse_on_typing_on()),
            Row::OnClose => place(&keep::OnClose::ALL, c.on_close()),
            Row::ConfirmClose => Value::On(c.confirm_close_on()),
            Row::CmdTab => Value::On(c.tab_completion_on()),
            Row::CmdBranch => Value::On(c.git_branch_on()),
            Row::AgentTabs => Value::On(c.agent_tabs_on()),
            Row::Bell => place(&render::BELL_SEGMENTS, c.bell_mode()),
            Row::Notify => Value::On(c.notifications_on()),
            Row::Shell => {
                text(shells::label_for(&self.shell_profiles, &c.shell_program()).to_string())
            }
            Row::StartDir => text(self.startup_dir_label()),
            Row::StartMode => place(&config::StartupMode::ALL, c.startup_mode()),
            Row::StartCols => text(c.startup_cols.unwrap_or(110).to_string()),
            Row::StartRows => text(c.startup_rows.unwrap_or(32).to_string()),
            Row::Topmost => Value::On(c.always_on_top_on()),
            Row::Fast => Value::On(c.fast_screen()),
        }
    }

    pub(crate) fn toggle_tab_completion(&mut self) {
        let on = !self.config.tab_completion_on();
        self.remember(on, |c, v| c.tab_completion = Some(v));
        self.save_config();
    }

    pub(crate) fn toggle_git_branch(&mut self) {
        let on = !self.config.git_branch_on();
        self.remember(on, |c, v| c.git_branch = Some(v));
        self.save_config();
    }

    /// Press part `part` of a row: a segment or a tile picks it, a stepper
    /// goes down (0) or up (1), a switch turns, a choice opens its list.
    pub(crate) fn change_setting(&mut self, row: Row, part: usize) {
        let dir = if part == 0 { -1 } else { 1 };
        match row {
            Row::SystemTheme => self.set_appearance(theme::APPEARANCE_SEGMENTS[part]),
            Row::Theme => self.apply_theme(part),
            Row::Opacity => self.change_opacity(dir),
            Row::Padding => self.change_padding(dir),
            Row::Font => self.open_settings_menu(0),
            Row::FontSize => self.change_font_size(dir),
            Row::ArabicFont => self.open_settings_menu(1),
            Row::LineHeight => self.change_line_height(dir),
            Row::BoldWeight => self.change_bold_weight(dir),
            Row::BoldBright => self.toggle_bold_as_bright(),
            Row::Contrast => self.change_min_contrast(dir),
            Row::Ligatures => self.toggle_ligatures(),
            Row::Digits => self.set_digit_shaping(part),
            Row::Cursor => self.set_cursor_style(config::CursorStyle::ALL[part]),
            Row::CursorColor => self.open_settings_menu(3),
            Row::CursorThickness => self.change_cursor_thickness(dir),
            Row::CursorBlink => self.toggle_blink(),
            Row::CursorTrail => {
                let on = !self.config.cursor_trail_on();
                self.remember(on, |c, v| c.cursor_trail = Some(v));
                if let Some(r) = self.renderer.as_mut() {
                    r.cursor_trail = on;
                }
            }
            Row::CursorUnfocused => self.set_unfocused_cursor(part == 1),
            Row::NewTab => self.set_new_tab_position(part == 1),
            Row::TabTitle => self.set_tab_title_mode(part),
            Row::HideBar => self.toggle_hide_bar(),
            Row::DimPanes => self.change_inactive_dim(dir),
            Row::PaneBorder => self.change_pane_border(dir),
            Row::FocusMouse => self.toggle_focus_follows_mouse(),
            Row::CopySelect => self.toggle_copy_on_select(),
            Row::CopyTrim => self.toggle_copy_trim_trailing(),
            Row::MiddlePaste => self.toggle_middle_click_paste(),
            Row::PasteWarn => self.change_paste_warn(dir),
            Row::WheelSpeed => self.change_wheel_speed(dir),
            Row::AltScroll => self.toggle_alt_screen_scroll(),
            Row::Scrollback => self.change_scrollback(dir),
            Row::HideMouse => self.toggle_hide_mouse_on_typing(),
            Row::OnClose => self.set_on_close(keep::OnClose::ALL[part]),
            Row::ConfirmClose => self.toggle_confirm_close(),
            Row::CmdTab => self.toggle_tab_completion(),
            Row::CmdBranch => self.toggle_git_branch(),
            Row::AgentTabs => self.toggle_agent_tabs(),
            Row::Bell => self.set_bell(render::BELL_SEGMENTS[part]),
            Row::Notify => self.toggle_notifications(),
            Row::Shell => self.open_settings_menu(2),
            Row::StartDir => self.open_settings_menu(4),
            Row::StartMode => self.set_startup_mode(config::StartupMode::ALL[part]),
            Row::StartCols => self.change_startup_cols(dir),
            Row::StartRows => self.change_startup_rows(dir),
            Row::Topmost => self.toggle_always_on_top(),
            Row::Fast => self.toggle_fast_screen(),
        }
        self.request_redraw();
    }

    /// Open `page` of the settings from its top. A search ends there.
    pub(crate) fn open_settings_page(&mut self, page: usize) {
        self.settings_query.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.settings_page = page;
            r.settings_scroll = 0;
        }
        self.request_redraw();
    }

    /// Press what is at `spot` of the settings card.
    pub(crate) fn press_setting(&mut self, spot: Spot) {
        match spot {
            Spot::Outside | Spot::Close => self.close_settings(),
            Spot::Card | Spot::Search => {}
            Spot::Page(page) => self.open_settings_page(page),
            Spot::Language => self.open_settings_menu(5),
            Spot::Shortcuts => {
                // the shortcuts editor takes the stage; the settings save first
                self.close_settings();
                self.open_shortcuts();
            }
            Spot::Part(row, part) => self.change_setting(row, part),
        }
    }

    /// A click at (px, py) while the settings are open.
    pub(crate) fn settings_click(&mut self, px: f64, py: f64) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        if self.settings_menu.is_some() {
            self.settings_menu_click(px, py, fw, fh);
            return;
        }
        let Some(lay) = self
            .renderer
            .as_mut()
            .map(|r| r.settings_layout(fw, fh, &self.settings_query))
        else {
            return;
        };
        self.settings_focus = None; // the ring is the keyboard's
        self.press_setting(lay.hit(px, py));
    }

    /// Keyboard while the settings are open. Tab goes through the rows of the
    /// page and then the column of pages, up and down stay in one of the two,
    /// left and right change the row, Enter and Space press it, and typing
    /// searches. Esc only closes: every change is already live.
    pub(crate) fn settings_input(&mut self, event: &KeyEvent) {
        let Some((fw, fh)) = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        }) else {
            return;
        };
        if self.settings_menu.is_some() {
            self.settings_menu_input(event);
            return;
        }
        let Some((lay, page)) = self.renderer.as_mut().map(|r| {
            (
                r.settings_layout(fw, fh, &self.settings_query),
                r.settings_page,
            )
        }) else {
            return;
        };
        let Key::Named(key) = &event.logical_key else {
            if let Key::Character(c) = &event.logical_key {
                self.settings_type(c);
            }
            return;
        };
        let focus = self.settings_focus;
        match key {
            // the search first, then the card
            NamedKey::Escape if !self.settings_query.is_empty() => {
                self.search_settings(String::new());
            }
            NamedKey::Escape => self.close_settings(),
            NamedKey::PageDown => self.scroll_settings_page(1),
            NamedKey::PageUp => self.scroll_settings_page(-1),
            NamedKey::Home => self.scroll_settings_to(0),
            NamedKey::End => self.scroll_settings_to(i32::MAX),
            NamedKey::Tab | NamedKey::ArrowDown | NamedKey::ArrowUp => {
                let tab = *key == NamedKey::Tab;
                let back = *key == NamedKey::ArrowUp || (tab && self.modifiers.shift_key());
                let stops = if tab {
                    lay.stops(page)
                } else {
                    render::settings::arrow_stops(&lay, focus)
                };
                // up and down walk the themes before they leave them
                let step = if back { TileStep::Up } else { TileStep::Down };
                let next = match self.tile_focus(&lay, step).filter(|_| !tab) {
                    None => render::settings::next_stop(&stops, focus, back)
                        .map(|spot| self.entered(spot)),
                    tile => tile,
                };
                self.settings_focus = next;
                match next {
                    Some(Spot::Part(row, part)) => {
                        let query = &self.settings_query;
                        if let Some(r) = self.renderer.as_mut() {
                            if row.control() == Control::Tiles {
                                r.settings_reveal_part((fw, fh), query, row, part);
                            } else {
                                r.settings_reveal(fw, fh, query, row);
                            }
                        }
                    }
                    // walking the column shows each page
                    Some(Spot::Page(to)) if !tab => self.open_settings_page(to),
                    _ => {}
                }
                self.request_redraw();
            }
            NamedKey::ArrowLeft | NamedKey::ArrowRight => {
                let right = *key == NamedKey::ArrowRight;
                let onward = right != lang::rtl();
                match focus {
                    Some(Spot::Part(row, _)) if row.control() == Control::Tiles => {
                        let step = if onward {
                            TileStep::Onward
                        } else {
                            TileStep::Back
                        };
                        if let Some(Spot::Part(_, part)) = self.tile_focus(&lay, step) {
                            self.settings_focus = Some(Spot::Part(row, part));
                            if let Some(r) = self.renderer.as_mut() {
                                let query = &self.settings_query;
                                r.settings_reveal_part((fw, fh), query, row, part);
                            }
                        }
                    }
                    Some(Spot::Part(row, _)) => {
                        let value = self.setting_value(row);
                        let parts = lay.line(row).map_or(0, |l| l.parts.len());
                        if let Some(part) =
                            render::settings::arrow_part(row, &value, parts, right, onward)
                        {
                            self.change_setting(row, part);
                            if let Some(r) = self.renderer.as_mut() {
                                let query = &self.settings_query;
                                r.settings_reveal_part((fw, fh), query, row, part);
                            }
                        }
                    }
                    Some(Spot::Page(_)) if onward => {
                        let first = lay.lines.first().map(|l| Spot::Part(l.row, 0));
                        self.settings_focus = first.map(|spot| self.entered(spot));
                    }
                    _ => {}
                }
                self.request_redraw();
            }
            NamedKey::Enter | NamedKey::Space => match focus {
                // the theme the ring is on
                Some(Spot::Part(row, part)) if row.control() == Control::Tiles => {
                    self.change_setting(row, part);
                }
                Some(Spot::Part(row, _)) => {
                    let value = self.setting_value(row);
                    let parts = lay.line(row).map_or(0, |l| l.parts.len());
                    if let Some(part) = render::settings::enter_part(row, &value, parts) {
                        self.change_setting(row, part);
                    }
                }
                Some(Spot::Page(_)) => {
                    let first = lay.lines.first().map(|l| Spot::Part(l.row, 0));
                    self.settings_focus = first.map(|spot| self.entered(spot));
                    self.request_redraw();
                }
                Some(spot) => self.press_setting(spot),
                None if *key == NamedKey::Space => {
                    let query = format!("{} ", self.settings_query);
                    self.search_settings(query);
                }
                None => {}
            },
            NamedKey::Backspace => {
                let mut query = self.settings_query.clone();
                query.pop();
                self.search_settings(query);
            }
            _ => {}
        }
    }

    /// Look for `query` among the names of every setting, from the top.
    pub(crate) fn search_settings(&mut self, query: String) {
        self.settings_query = query.chars().filter(|c| !c.is_control()).take(64).collect();
        self.settings_focus = None;
        if let Some(r) = self.renderer.as_mut() {
            r.settings_scroll = 0;
        }
        self.request_redraw();
    }
}

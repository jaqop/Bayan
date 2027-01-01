//! The settings that change while the program runs, one small method each.

use crate::*;

impl App {
    // ---- settings panel ----

    /// Index of the active named theme in the gallery order (built-ins, then
    /// plugin themes). `None` while the user is on system/dark/light, so a
    /// mode word does not light a tile it does not name.
    pub(crate) fn active_theme(&self) -> Option<usize> {
        let name = self.config.theme.as_deref()?;
        if let Some(i) = render::THEMES.iter().position(|t| t.name == name) {
            return Some(i);
        }
        plugins::registry()
            .themes
            .iter()
            .position(|t| t.name == name)
            .map(|i| render::THEMES.len() + i)
    }

    /// Apply theme `idx` (copy its colors into the config), live.
    pub(crate) fn apply_theme(&mut self, idx: usize) {
        // one index into one list: built-ins first, then plugin themes. The
        // gallery draws from the same order, so tile N and theme N agree.
        let all = render::gallery();
        if let Some(t) = all.get(idx) {
            let builtin = render::THEMES.len();
            let name = if idx < builtin {
                render::THEMES[idx].name.to_string()
            } else {
                plugins::registry().themes[idx - builtin].name.clone()
            };
            self.remember(name, |c, v| c.theme = Some(v));
            self.remember(hex(t.bg), |c, v| c.bg = Some(v));
            self.remember(hex(t.fg), |c, v| c.fg = Some(v));
            self.remember(
                t.palette.iter().map(|&c| hex(c)).collect::<Vec<_>>(),
                |c, v| c.palette = Some(v),
            );
            self.push_colors();
        }
    }

    /// النظام / داكن / فاتح. Clears a named scheme and hand-set colours so
    /// the pair can show; that clear is the user's new choice.
    pub(crate) fn set_appearance(&mut self, choice: theme::ThemeChoice) {
        let theme = match choice {
            theme::ThemeChoice::System => None,
            theme::ThemeChoice::Dark => Some("dark".to_string()),
            theme::ThemeChoice::Light => Some("light".to_string()),
        };
        self.remember(theme, |c, v| {
            c.bg = None;
            c.fg = None;
            c.palette = None;
            c.theme = v;
        });
        self.push_colors();
    }

    /// Paint the colours `resolved_colors` names, and match the caption to them.
    pub(crate) fn push_colors(&mut self) {
        let colors = render::resolved_colors(&self.config);
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(colors.bg, colors.fg, colors.palette);
        }
        self.publish_colors();
        #[cfg(windows)]
        self.set_title_bar_dark(colors.title_bar_dark);
        self.request_redraw();
    }

    /// OSC 10/11 answer with what is on screen now, and a program that asked
    /// for it (mode 2031) hears that dark became light, or light dark.
    pub(crate) fn publish_colors(&mut self) {
        let Some(r) = &self.renderer else { return };
        let Some(notice) = term::set_query_colors(r.query_colors()) else {
            return;
        };
        for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            if pane
                .session
                .mode_flags()
                .contains(TermMode::COLOR_SCHEME_UPDATES)
            {
                pane.session.write(notice.as_bytes());
            }
        }
    }

    pub(crate) fn theme_surface(&self) -> theme::ThemeSurface {
        theme::ThemeSurface {
            colors: render::resolved_colors(&self.config),
            follows_system: render::follows_system_theme(&self.config),
        }
    }

    /// `ThemeChanged` while the preferred theme is unset. The registry
    /// DWORD wins; winit's light/dark is the fallback when the read fails.
    pub(crate) fn on_theme_changed(&mut self, winit_light: bool, registry: Option<u32>) {
        self.on_system_theme(theme_event_from(winit_light, registry));
    }

    /// A Windows theme signal. The tested `apply_event` decides the palette
    /// and the caption flag; an explicit scheme comes back unchanged.
    pub(crate) fn on_system_theme(&mut self, event: theme::SystemThemeEvent) {
        let after = self.theme_surface().apply_event(event);
        // a runtime sample: both documents carry it, neither writes it
        self.remember(Some(event.is_light()), |c, v| c.system_apps_light = v);
        if let Some(r) = self.renderer.as_mut() {
            r.set_colors(after.colors.bg, after.colors.fg, after.colors.palette);
        }
        self.publish_colors();
        #[cfg(windows)]
        self.set_title_bar_dark(after.colors.title_bar_dark);
        self.request_redraw();
    }

    pub(crate) fn change_font_size(&mut self, delta: i32) {
        let s = render::clamp_font_points(
            self.config.font_size.unwrap_or(render::DEFAULT_FONT_SIZE) + delta as f32,
        );
        self.remember(s, |c, v| c.font_size = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    pub(crate) fn toggle_ligatures(&mut self) {
        let v = !self.config.ligatures.unwrap_or(true);
        self.remember(v, |c, v| c.ligatures = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    pub(crate) fn set_cursor_style(&mut self, s: config::CursorStyle) {
        self.remember(s.as_str().to_string(), |c, v| c.cursor_style = Some(v));
        self.request_redraw(); // read per-frame; no rebuild needed
    }

    pub(crate) fn toggle_blink(&mut self) {
        let on = !self.config.cursor_blink_on();
        self.remember(on, |c, v| c.cursor_blink = Some(v));
        self.last_input = Instant::now(); // preview the blink right away
        self.request_redraw();
    }

    /// Walk the scrollback presets. Applies to new tabs only (the universal
    /// terminal convention — live sessions keep their buffer).
    pub(crate) fn change_scrollback(&mut self, dir: i32) {
        let cur = self.config.scrollback_lines();
        let n = step_preset(&config::SCROLLBACK_STEPS, cur, dir) as u32;
        self.remember(n, |c, v| c.scrollback = Some(v));
        self.request_redraw();
    }

    pub(crate) fn toggle_copy_on_select(&mut self) {
        let on = !self.config.copy_on_select_on();
        self.remember(on, |c, v| c.copy_on_select = Some(v));
        self.request_redraw();
    }

    pub(crate) fn set_bell(&mut self, mode: config::BellMode) {
        self.remember(mode.as_str().to_string(), |c, v| c.bell = Some(v));
        if mode == config::BellMode::Sound {
            beep(); // preview the mode you just picked
        }
        self.request_redraw();
    }

    pub(crate) fn change_padding(&mut self, dir: i32) {
        let cur = self.config.padding_px() as u32;
        let n = step_preset(&config::PADDING_STEPS, cur, dir);
        self.remember(n, |c, v| c.padding = Some(v));
        self.relayout_active(); // pane rects (and PTY sizes) follow the inset
        self.request_redraw();
    }

    pub(crate) fn change_opacity(&mut self, dir: i32) {
        let cur = (self.config.opacity_level() * 100.0).round() as u32;
        let n = step_preset(&config::OPACITY_STEPS, cur, dir) as f32 / 100.0;
        self.remember(n, |c, v| c.opacity = Some(v));
        self.apply_opacity();
        self.request_redraw();
    }

    /// Wheel speed presets (percent of the historical three lines a notch).
    /// Read per wheel event, so no rebuild — the next notch already uses it.
    pub(crate) fn change_wheel_speed(&mut self, dir: i32) {
        let cur = (self.config.wheel_multiplier() * 100.0).round() as u32;
        let n = step_preset(&config::WHEEL_SPEED_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.scroll.wheel_multiplier = Some(v));
        self.request_redraw();
    }

    /// Trim trailing whitespace on copy, independent of `copy.clean`.
    pub(crate) fn toggle_copy_trim_trailing(&mut self) {
        let on = !self.config.copy_trim_trailing_on();
        self.remember(on, |c, v| c.copy_trim_trailing = Some(v));
        self.request_redraw();
    }

    /// The paste confirm-card character limit. Read per paste, so no rebuild.
    pub(crate) fn change_paste_warn(&mut self, dir: i32) {
        let cur = self.config.paste_warn_chars() as u32;
        let n = step_preset(&config::PASTE_WARN_STEPS, cur, dir);
        self.remember(n, |c, v| c.paste_warn_chars = Some(v));
        self.request_redraw();
    }

    /// Inactive-pane dim strength. The renderer stores it, so a change
    /// rebuilds (the same path ligatures and the cursor trail use).
    pub(crate) fn change_inactive_dim(&mut self, dir: i32) {
        let cur = self.config.inactive_dim_alpha();
        let n = step_preset(&config::INACTIVE_DIM_STEPS, cur, dir);
        self.remember(n, |c, v| c.inactive_dim = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Where a new tab lands: after the current tab, or appended at the end.
    pub(crate) fn set_new_tab_position(&mut self, after_current: bool) {
        let v = if after_current {
            "after_current"
        } else {
            "end"
        };
        self.remember(v.to_string(), |c, v| c.new_tab_position = Some(v));
        self.request_redraw();
    }

    /// Keep the window topmost. Applied live through SetWindowPos; never
    /// touches opacity or the layered window.
    pub(crate) fn toggle_always_on_top(&mut self) {
        let on = !self.config.always_on_top_on();
        self.remember(on, |c, v| c.always_on_top = Some(v));
        self.apply_always_on_top();
        self.request_redraw();
    }

    /// How the first window opens. Read once at creation, so this saves the
    /// choice for the next launch (F11 still toggles fullscreen live).
    pub(crate) fn set_on_close(&mut self, on: keep::OnClose) {
        self.remember(on.as_str().to_string(), |c, v| c.on_close = Some(v));
        self.request_redraw();
    }

    pub(crate) fn set_startup_mode(&mut self, mode: config::StartupMode) {
        self.remember(mode.as_str().to_string(), |c, v| c.startup_mode = Some(v));
        self.request_redraw();
    }

    /// Bar/underline cursor thickness percent. Renderer-stored, so rebuild.
    pub(crate) fn change_cursor_thickness(&mut self, dir: i32) {
        let cur = self.config.cursor_thickness_pct();
        let n = step_preset(&config::CURSOR_THICK_STEPS, cur, dir);
        self.remember(n, |c, v| c.cursor_thickness = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Split-pane border thickness. Renderer-stored, so a change rebuilds.
    pub(crate) fn change_pane_border(&mut self, dir: i32) {
        let cur = self.config.pane_border_px();
        let n = step_preset(&config::PANE_BORDER_STEPS, cur, dir);
        self.remember(n, |c, v| c.pane_border = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// The unfocused-pane cursor: a hollow outline, or nothing (the default).
    /// Renderer-stored, so a change rebuilds.
    pub(crate) fn set_unfocused_cursor(&mut self, hollow: bool) {
        let v = if hollow { "hollow" } else { "none" };
        self.remember(v.to_string(), |c, v| c.unfocused_cursor = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Middle-click paste: read live from config by the input path.
    pub(crate) fn toggle_middle_click_paste(&mut self) {
        let on = !self.config.middle_click_paste_on();
        self.remember(on, |c, v| c.middle_click_paste = Some(v));
        self.request_redraw();
    }

    /// Hide-mouse-on-typing: read live from config by the input path.
    pub(crate) fn toggle_hide_mouse_on_typing(&mut self) {
        let on = !self.config.hide_mouse_on_typing_on();
        self.remember(on, |c, v| c.hide_mouse_on_typing = Some(v));
        // turning it off brings a hidden pointer back immediately
        if !on {
            if let Some(w) = self.window.as_ref() {
                w.set_cursor_visible(true);
            }
        }
        self.request_redraw();
    }

    /// The fast route to the desktop. A window keeps the route it opened with
    /// (`screen::Card`), so the switch says when it applies.
    pub(crate) fn toggle_fast_screen(&mut self) {
        let on = !self.config.fast_screen();
        self.remember(on, |c, v| c.renderer = v.then(|| "fast".to_string()));
        #[cfg(windows)]
        if let Some(h) = self.hwnd() {
            toast::show(
                h,
                tr("كتابة أسرع، ذاكرة أكثر", "Faster typing, more memory"),
                tr("يُطبَّق بعد إعادة التشغيل", "Applies after restart"),
            );
        }
        self.request_redraw();
    }

    /// Bold-as-bright: renderer-stored, so a change rebuilds.
    pub(crate) fn toggle_bold_as_bright(&mut self) {
        let on = !self.config.bold_as_bright_on();
        self.remember(on, |c, v| c.bold_as_bright = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Minimum contrast ratio. Stepped as ratio × 100 presets; renderer-stored,
    /// so a change rebuilds (and the contrast cache starts fresh).
    pub(crate) fn change_min_contrast(&mut self, dir: i32) {
        let cur = (self.config.min_contrast() * 100.0).round() as u32;
        let n = step_preset(&config::MIN_CONTRAST_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.min_contrast = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Alt-screen wheel scrolls the buffer; read live by the wheel router.
    pub(crate) fn toggle_alt_screen_scroll(&mut self) {
        let on = !self.config.alt_screen_scroll_on();
        self.remember(on, |c, v| c.alt_screen_scroll = Some(v));
        self.request_redraw();
    }

    /// Focus follows mouse; read live by the hover path.
    pub(crate) fn toggle_focus_follows_mouse(&mut self) {
        let on = !self.config.focus_follows_mouse_on();
        self.remember(on, |c, v| c.focus_follows_mouse = Some(v));
        self.request_redraw();
    }

    /// Startup grid columns. Applies to the next fresh launch (the window is
    /// already sized); no live resize.
    pub(crate) fn change_startup_cols(&mut self, dir: i32) {
        let cur = self.config.startup_cols.unwrap_or(110) as u32;
        let n = step_preset(&config::STARTUP_COLS_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.startup_cols = Some(v));
        self.request_redraw();
    }

    /// Startup grid rows. Applies to the next fresh launch.
    pub(crate) fn change_startup_rows(&mut self, dir: i32) {
        let cur = self.config.startup_rows.unwrap_or(32) as u32;
        let n = step_preset(&config::STARTUP_ROWS_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.startup_rows = Some(v));
        self.request_redraw();
    }

    /// Tab title mode segment: 0 folder, 1 command, 2 shell. Renames every tab.
    pub(crate) fn set_tab_title_mode(&mut self, idx: usize) {
        let v = match idx {
            1 => "command",
            2 => "shell",
            _ => "dir",
        };
        self.remember(v.to_string(), |c, v| c.tab_title_mode = Some(v));
        for ti in 0..self.tabs.len() {
            self.refresh_tab_title(ti);
        }
        self.request_redraw();
    }

    /// Terminal line-height multiplier, stepped as percent presets.
    /// Renderer-stored, so a change rebuilds (the grid re-snaps to the new row height).
    pub(crate) fn change_line_height(&mut self, dir: i32) {
        let cur = (self.config.line_height() * 100.0).round() as u32;
        let n = step_preset(&config::LINE_HEIGHT_STEPS, cur, dir);
        self.remember(n as f32 / 100.0, |c, v| c.line_height = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// CSS-style bold weight. Renderer-stored, so a change rebuilds (the
    /// shaped-run cache starts fresh and re-shapes bold at the new weight).
    pub(crate) fn change_bold_weight(&mut self, dir: i32) {
        let cur = self.config.bold_weight() as u32;
        let n = step_preset(&config::BOLD_WEIGHT_STEPS, cur, dir);
        self.remember(n as u16, |c, v| c.bold_weight = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Digit shaping segment: 0 none, 1 arabic, 2 context. Renderer-stored,
    /// so a change rebuilds (display-only; the grid keeps logical digits).
    pub(crate) fn set_digit_shaping(&mut self, idx: usize) {
        let v = match idx {
            1 => "arabic",
            2 => "context",
            _ => "none",
        };
        self.remember(v.to_string(), |c, v| c.digit_shaping = Some(v));
        self.rebuild_renderer();
        self.request_redraw();
    }

    /// Scroll the open settings page by a screenful (dir = +1 down, -1 up).
    pub(crate) fn scroll_settings_page(&mut self, dir: i32) {
        if let Some(r) = self.renderer.as_mut() {
            let page = (r.settings_view_h - r.settings_rowh).max(r.settings_rowh);
            r.settings_scroll = (r.settings_scroll + dir * page).clamp(0, r.settings_scroll_max);
        }
        self.request_redraw();
    }

    /// Jump the settings row region to an absolute offset (clamped). Home
    /// passes 0; End passes i32::MAX to land on the last row.
    pub(crate) fn scroll_settings_to(&mut self, offset: i32) {
        if let Some(r) = self.renderer.as_mut() {
            r.settings_scroll = offset.clamp(0, r.settings_scroll_max);
        }
        self.request_redraw();
    }

    /// The cursor colour's display name: a preset's localized name, the
    /// theme default, or the raw hex for a hand-set colour.
    pub(crate) fn cursor_color_label(&self) -> String {
        let Some(rgb) = self.config.cursor_color_override() else {
            return tr("افتراضي", "Default").to_string();
        };
        let hex = format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2);
        config::CURSOR_COLOR_PRESETS
            .iter()
            .find(|(_, _, h)| h.is_some_and(|p| p.eq_ignore_ascii_case(&hex)))
            .map(|(en, ar, _)| tr(ar, en).to_string())
            .unwrap_or(hex)
    }

    /// The startup directory's display name: Default, Home, or the path.
    pub(crate) fn startup_dir_label(&self) -> String {
        match self.config.startup_dir.as_deref() {
            None => tr("افتراضي", "Default").to_string(),
            Some(p) => {
                if std::env::var("USERPROFILE").ok().as_deref() == Some(p) {
                    tr("المنزل", "Home").to_string()
                } else {
                    p.to_string()
                }
            }
        }
    }

    /// The startup-directory dropdown: Default, Home, the recent folders,
    /// and the current value if it is not already among them.
    pub(crate) fn startup_dir_choices(&self) -> Vec<String> {
        let mut v = vec![
            tr("افتراضي", "Default").to_string(),
            tr("المنزل", "Home").to_string(),
        ];
        for path in self.frecency.top(unix_now(), 12) {
            if !v.contains(&path) {
                v.push(path);
            }
        }
        if let Some(cur) = self.config.startup_dir.clone() {
            if !v.contains(&cur) {
                v.push(cur);
            }
        }
        v
    }

    pub(crate) fn toggle_hide_bar(&mut self) {
        let on = !self.config.hide_single_tab_on();
        self.remember(on, |c, v| c.hide_single_tab = Some(v));
        self.relayout_active(); // the content area gains/loses the bar strip
        self.request_redraw();
    }

    pub(crate) fn toggle_confirm_close(&mut self) {
        let on = !self.config.confirm_close_on();
        self.remember(on, |c, v| c.confirm_close = Some(v));
        self.request_redraw();
    }

    pub(crate) fn toggle_notifications(&mut self) {
        let on = !self.config.notifications_on();
        self.remember(on, |c, v| c.notifications = Some(v));
        if on {
            // preview the toast you just turned on
            #[cfg(windows)]
            if let Some(h) = self.hwnd() {
                toast::show(
                    h,
                    tr("الإشعارات مفعّلة", "Notifications on"),
                    tr(
                        "هكذا يبدو إشعار اكتمال الأمر",
                        "This is how a finished-command notification looks",
                    ),
                );
            }
        }
        self.request_redraw();
    }

    /// The language list's choice: the first entry follows Windows, the rest
    /// are saved by id. Every label is read from `lang` each frame, so the
    /// next frame is wholly in the new language; the settings panel stays
    /// open, mirrored when the direction changes.
    pub(crate) fn set_language(&mut self, choice: Option<lang::Lang>) {
        self.remember(choice.map(|l| l.id().to_string()), |c, v| c.language = v);
        lang::set(self.config.lang());
        self.apply_icon();
        if let Some(r) = self.renderer.as_mut() {
            r.language_changed();
        }
        self.save_config();
        self.request_redraw();
    }
}

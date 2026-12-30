//! Panes that live in the mux server: detach, list, reattach, kill.

use crate::*;

impl App {
    /// `mux.enabled` is the only way here. While it is false this returns
    /// before any pipe probe or `bayan --mux-server` spawn, the same branch
    /// `connect_if_enabled` tests.
    pub(crate) fn ensure_mux(&mut self) -> bool {
        if !mux::mux_may_run(self.config.mux_enabled(), elevate::process_is_elevated()) {
            return false;
        }
        if self.mux_client.as_ref().is_some_and(|c| c.is_alive()) {
            return true;
        }
        self.mux_client = mux::connect_or_spawn(true).ok();
        self.mux_client.as_ref().is_some_and(|c| c.is_alive())
    }

    /// Start `launch` inside the mux server and attach a tab to it.
    /// False means the server was not used; the caller starts a local tab.
    pub(crate) fn spawn_mux_command(
        &mut self,
        cwd: Option<String>,
        launch: &ssh::SshLaunch,
    ) -> bool {
        if !self.ensure_mux() {
            return false;
        }
        let Some(client) = self.mux_client.clone() else {
            return false;
        };
        let spec = mux::SpawnSpec {
            title: launch.title.clone(),
            cwd: cwd.clone().unwrap_or_default(),
            program: launch.program.display().to_string(),
            args: launch.args.clone(),
            cols: self.size.cols.max(1) as u16,
            rows: self.size.rows.max(1) as u16,
        };
        let attached = match client.spawn(spec) {
            Ok(attached) => attached,
            Err(error) => {
                eprintln!("bayan: mux spawn failed: {error}");
                return false;
            }
        };
        let title = launch.title.clone();
        let command = launch.command_line.clone();
        let Some(pane) = self.pane_from_attached(attached, &command) else {
            return false;
        };
        self.adopt_tab(cwd, pane, Some(title));
        true
    }

    /// A session over streams that are not a console of ours.
    pub(crate) fn session_from_io(
        &self,
        id: u64,
        command: &str,
        io: term::SessionIo,
    ) -> Result<Session, Box<dyn std::error::Error>> {
        Session::from_parts(term::SessionArgs {
            size: self.size,
            proxy: self.proxy.clone(),
            id,
            scrollback: self.config.scrollback_lines(),
            shell: command.to_string(),
            kitty_protocol: self.config.kitty_protocol_on(),
            prompt_nonce: term::NONCE_OFF.to_string(),
            images: Arc::clone(&self.image_budget),
            // the scripts, if any, belong to a mux server's process
            integration: shellint::IntegrationDir(None),
            io,
        })
    }

    pub(crate) fn pane_from_attached(
        &mut self,
        attached: mux::Attached,
        command: &str,
    ) -> Option<Pane> {
        let id = self.next_id;
        self.next_id += 1;
        let remote = attached.id;
        let armed = std::sync::Arc::clone(&attached.armed);
        let io = term::SessionIo {
            reader: attached.reader,
            writer: attached.writer,
            master: None,
            child: None,
            on_resize: Some(attached.on_resize),
            on_kill: Some(attached.on_kill),
        };
        let session = self
            .session_from_io(id, command, io)
            .map_err(|error| {
                eprintln!("bayan: mux pane failed: {error}");
                error
            })
            .ok()?;
        session.skip_output();
        Some(Pane {
            mux: Some(MuxBind { id: remote, armed }),
            ..Pane::new(id, session, command)
        })
    }

    pub(crate) fn focused_is_mux(&self) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
            .is_some_and(|p| p.mux.is_some())
    }

    pub(crate) fn detach_focused(&mut self, el: &ActiveEventLoop) {
        if !self.ensure_mux() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(pane) = tab.panes.get_mut(tab.focused) else {
            return;
        };
        let Some(bind) = pane.mux.as_ref() else {
            return;
        };
        bind.armed
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let remote = bind.id;
        let pi = tab.focused;
        if let Some(client) = &self.mux_client {
            let _ = client.detach(remote);
        }
        self.remove_pane(self.active, pi, el);
    }

    pub(crate) fn open_detached_menu(&mut self) {
        if !self.ensure_mux() {
            return;
        }
        let sessions = self
            .mux_client
            .as_ref()
            .and_then(|c| c.list().ok())
            .unwrap_or_default();
        if sessions.is_empty() {
            let title = tr("لا جلسات مفصولة", "No detached sessions");
            self.report_error(title, "");
            return;
        }
        let rows = sessions
            .into_iter()
            .flat_map(|s| {
                let title = if s.title.is_empty() {
                    s.command.clone()
                } else {
                    s.title.clone()
                };
                [
                    (
                        PaletteRow::Reattach(s.id),
                        format!("{} — {title}", mux::label_reattach()),
                    ),
                    (
                        PaletteRow::KillSession(s.id),
                        format!("{} — {title}", mux::label_kill()),
                    ),
                ]
            })
            .collect();
        self.open_palette_rows(PaletteMode::Detached, String::new(), rows);
    }

    pub(crate) fn reattach_session(&mut self, id: u64) {
        if !self.ensure_mux() {
            return;
        }
        let Some(client) = self.mux_client.clone() else {
            return;
        };
        let attached = match client.reattach(id) {
            Ok(attached) => attached,
            Err(error) => {
                eprintln!("bayan: reattach failed: {error}");
                return;
            }
        };
        let title = attached.title.clone();
        let command = attached.command.clone();
        if let Some(pane) = self.pane_from_attached(attached, &command) {
            pane.session.rejoined();
            self.adopt_tab(None, pane, Some(title));
        }
    }

    pub(crate) fn kill_detached(&mut self, id: u64) {
        if let Some(client) = &self.mux_client {
            client.kill_remote(id);
        }
    }
}

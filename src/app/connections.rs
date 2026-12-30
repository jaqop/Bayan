//! SSH hosts, telnet, port forwards, and the card that answers ssh.

use crate::*;

impl App {
    pub(crate) fn forward_running(&self, spec: &forwards::Spec) -> bool {
        self.forwards.iter().any(|r| &r.spec == spec)
    }

    /// Start one forward as a contained `ssh -N` child. A watcher thread
    /// polls its exit (the child is shared behind a mutex so a manual stop
    /// can kill it without racing the watcher) and reports an unexpected
    /// end as a UserEvent.
    pub(crate) fn start_forward(&mut self, spec: &forwards::Spec) {
        if self.forward_running(spec) {
            return;
        }
        if forwards::validate(spec).is_err() {
            self.report_error(
                tr("مواصفات التحويل مرفوضة", "That forward was rejected"),
                &forwards::label(spec),
            );
            return;
        }
        let Some(exe) = ssh::resolve_openssh(win32::system32_dir().as_deref(), |p| p.is_file())
        else {
            self.report_error(
                tr(
                    "تعذر العثور على عميل الاتصال",
                    "Could not find the OpenSSH client",
                ),
                tr(
                    "العميل يأتي من مجلد النظام",
                    "The client comes from the system directory",
                ),
            );
            return;
        };
        let mut cmd = std::process::Command::new(&exe);
        let ask = self.ask_run(&mut cmd, &spec.host, None);
        let args = match forwards::forward_args(spec, self.ssh_identity.path(), ask.is_some()) {
            Ok(args) => args,
            Err(_) => {
                self.report_error(
                    tr("مواصفات التحويل مرفوضة", "That forward was rejected"),
                    &forwards::label(spec),
                );
                return;
            }
        };
        cmd.args(&args);
        let Some((mut child, job)) = process::spawn_contained(cmd) else {
            self.report_error(
                tr("تعذر بدء التحويل", "Could not start the forward"),
                &forwards::label(spec),
            );
            return;
        };
        // What ssh says goes to the toast that tells of its end.
        let said = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let said = std::sync::Arc::clone(&said);
            let _ = std::thread::Builder::new()
                .name("bayan-forward-err".into())
                .spawn(move || {
                    use std::io::Read;
                    let mut buf = [0u8; 1024];
                    while let Ok(n @ 1..) = stderr.read(&mut buf) {
                        let Ok(mut said) = said.lock() else { return };
                        said.extend_from_slice(&buf[..n]);
                        let old = said.len().saturating_sub(4096);
                        said.drain(..old);
                    }
                });
        }
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let watcher = std::sync::Arc::clone(&child);
        let proxy = self.proxy.clone();
        // the child, not its spec: the same forward can have been stopped and
        // started again before this is read
        let gone = std::sync::Arc::downgrade(&child);
        let wanted = spec.clone();
        let spawned = std::thread::Builder::new()
            .name("bayan-forward".into())
            .spawn(move || loop {
                let taken = said
                    .lock()
                    .is_ok_and(|s| forwards::port_taken(&wanted, &String::from_utf8_lossy(&s)));
                let status = watcher.lock().ok().and_then(|mut c| {
                    if taken {
                        let _ = c.kill();
                    }
                    c.try_wait().ok().flatten()
                });
                if status.is_some() {
                    // its last words may still be in the pipe
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let said = said
                        .lock()
                        .map(|s| String::from_utf8_lossy(&s).into_owned())
                        .unwrap_or_default();
                    let _ = proxy.send_event(UserEvent::ForwardExit(gone.clone(), said));
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            });
        if spawned.is_err() {
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
            self.report_error(
                tr("تعذر بدء التحويل", "Could not start the forward"),
                &forwards::label(spec),
            );
            return;
        }
        self.forwards.push(ForwardRun {
            spec: spec.clone(),
            child,
            _job: job,
            ask,
        });
        self.request_redraw();
    }

    /// Let `cmd`, a connection to `host`, ask the user through the card.
    /// `None` leaves it with keys and the agent.
    pub(crate) fn ask_run(
        &mut self,
        cmd: &mut std::process::Command,
        host: &str,
        kept: Option<&askpass::Kept>,
    ) -> Option<askpass::Run> {
        if self.ask_server.is_none() {
            let proxy = self.proxy.clone();
            self.ask_server = askpass::Server::start(move |question| {
                // a window that is gone drops the question, which is "no"
                let _ = proxy.send_event(UserEvent::Ask(question));
            })
            .ok();
        }
        let run = self.ask_server.as_mut()?.run()?;
        run.arm(cmd).ok()?;
        self.asks.begin(run.id, host, kept);
        Some(run)
    }

    /// The question card is on screen: it waits behind every other card.
    pub(crate) fn ask_visible(&self) -> bool {
        self.asks.card().is_some()
            && self.pending_close.is_none()
            && self.pending_paste.is_none()
            && self.blocked_link.is_none()
    }

    /// The card that is up has been drawn, and long enough ago to be read. A
    /// card drawn before it does not count for ssh's question.
    pub(crate) fn card_read(&self, now: Instant) -> bool {
        let ask = self.ask_visible();
        let shown = self.card_shown;
        let same = |s: &input::CardShown| (s.kind == input::CardKind::Ask) == ask;
        input::card_click_counts(shown.filter(same), now)
    }

    /// Enter or Esc on that card, from the keyboard or from its buttons.
    pub(crate) fn answer_ask(&mut self, yes: bool) {
        let now = Instant::now();
        if yes {
            self.asks.accept(now);
        } else if let Some(run) = self.asks.refuse(now) {
            self.stop_connection(run);
        }
        self.card_shown = None;
        self.request_redraw();
    }

    /// End a connection the user said no to. ssh would go on, and send the
    /// server an empty password for every "no".
    pub(crate) fn stop_connection(&mut self, run: u64) {
        if let Some(server) = &self.ask_server {
            server.stop(run); // an SFTP batch looks at this
        }
        for forward in &self.forwards {
            if forward.ask.as_ref().is_some_and(|a| a.id == run) {
                if let Ok(mut child) = forward.child.lock() {
                    let _ = child.kill();
                }
            }
        }
    }

    /// A connection ended, and its card with it. True when the user had said
    /// no to it.
    pub(crate) fn end_ask(&mut self, run: u64, logged_in: bool) -> bool {
        if self.asks.card().is_some_and(|c| c.run == run) {
            self.card_shown = None; // the next card has not been read yet
        }
        self.request_redraw();
        self.asks.end(run, logged_in, Instant::now())
    }

    /// A password is not composed: an input method shows what is typed.
    pub(crate) fn keep_ime_from(&mut self, ask_card: bool) {
        if self.ime_off != ask_card {
            self.ime_off = ask_card;
            if let Some(w) = &self.window {
                w.set_ime_allowed(!ask_card);
            }
            if let Some(r) = self.renderer.as_mut() {
                r.preedit = None;
            }
            self.ime_area_reset = true;
        }
    }

    pub(crate) fn stop_forward(&mut self, spec: &forwards::Spec) {
        if let Some(pos) = self.forwards.iter().position(|r| &r.spec == spec) {
            let run = self.forwards.remove(pos);
            let ask = run.ask.as_ref().map_or(0, |a| a.id);
            if let Ok(mut child) = run.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
            // the job closes and the tree dies, before its question does: ssh
            // would answer "no" with an empty password
            drop(run);
            self.end_ask(ask, false);
            self.request_redraw();
        }
    }

    /// The forward manager: one toggle row per valid spec, then the way to
    /// the config file that defines them. Structured lists live in
    /// config.json, the same as snippets and triggers.
    pub(crate) fn open_forwards_menu(&mut self) {
        let mut rows: Vec<(PaletteRow, String)> = Vec::new();
        for (i, spec) in self.config.ssh_forwards.iter().enumerate() {
            if forwards::validate(spec).is_err() {
                continue;
            }
            let glyph = if self.forward_running(spec) {
                "⏹"
            } else {
                "▶"
            };
            rows.push((
                PaletteRow::ForwardToggle(i),
                format!("{glyph} {}", forwards::label(spec)),
            ));
        }
        rows.push((
            PaletteRow::OpenSshHostsConfig,
            tr(
                "تحرير التحويلات في ملف الإعداد",
                "Edit forwards in config.json",
            )
            .to_string(),
        ));
        self.open_palette_rows(PaletteMode::Forwards, String::new(), rows);
    }

    pub(crate) fn open_ssh_menu(&mut self) {
        let hosts = ssh::host_list(&self.config.ssh_hosts, &ssh::read_user_config());
        if hosts.is_empty() {
            // Not a card: the list is empty, but the palette still opens with
            // a way to add a host and both files that can hold one. The user
            // is never sent away to edit a path by hand.
            let mut rows = ssh_empty_rows();
            rows.push((
                PaletteRow::OpenSshIdentity,
                ssh_identity_label(&self.ssh_identity),
            ));
            rows.push((PaletteRow::OpenSftp, sftp_label_open().to_string()));
            rows.push((PaletteRow::OpenForwards, forwards_label_open().to_string()));
            self.open_palette_rows(PaletteMode::SshHosts, String::new(), rows);
            return;
        }
        let mut rows = ssh_host_rows(hosts);
        rows.push((
            PaletteRow::OpenSshIdentity,
            ssh_identity_label(&self.ssh_identity),
        ));
        rows.push((PaletteRow::OpenSftp, sftp_label_open().to_string()));
        rows.push((PaletteRow::OpenForwards, forwards_label_open().to_string()));
        self.open_palette_rows(PaletteMode::SshHosts, String::new(), rows);
    }

    /// The add-host input. Typing filters to one connect row; Enter saves the
    /// host into config.json and opens it in a tab.
    pub(crate) fn open_add_ssh_host(&mut self) {
        self.open_palette_rows(PaletteMode::AddSshHost, String::new(), Vec::new());
    }

    /// Save a host from the palette, then connect. The in-memory config takes
    /// it even if the write fails (an elevated window), so the connection the
    /// user just asked for still happens.
    pub(crate) fn add_ssh_host(&mut self, token: &str) {
        if !self.config.ssh_hosts.iter().any(|host| host == token) {
            // onto each list by itself: config.lua may have replaced the one
            // in use, and the file keeps its own
            self.remember(token.to_string(), |config, value| {
                if !config.ssh_hosts.contains(&value) {
                    config.ssh_hosts.push(value);
                }
            });
            self.save_config();
        }
        self.open_ssh_host(token);
    }

    /// Create `~/.ssh/config` when it is missing, then open it in the editor.
    /// The created file is comments only: a click does not invent a Host the
    /// user did not type.
    pub(crate) fn open_ssh_config_file(&mut self) {
        let Some(path) = ssh::ssh_dir().map(|dir| dir.join("config")) else {
            self.report_error(
                tr("تعذر إيجاد مجلد المستخدم", "Could not find the home folder"),
                "",
            );
            return;
        };
        if let Err(error) = ssh::ensure_config_at(&path) {
            self.report_error(
                tr(
                    "تعذر إنشاء ملف إعداد SSH",
                    "Could not create the SSH config file",
                ),
                &error.to_string(),
            );
            return;
        }
        self.edit_local_file(&path);
    }

    /// The identity picker: the default (agent / config) plus every private
    /// key whose `.pub` sibling exists in `~/.ssh`. Choosing a row only records
    /// the path; `open_ssh_host` passes it as `-i` to the next connection.
    pub(crate) fn open_ssh_identity_menu(&mut self) {
        let items = ssh::ssh_dir()
            .map(|dir| ssh::identity_files(&dir))
            .unwrap_or_default();
        let rows = identity_menu_rows(items, &self.ssh_identity);
        self.open_palette_rows(PaletteMode::SshIdentity, String::new(), rows);
    }

    pub(crate) fn open_ssh_host(&mut self, token: &str) {
        if let Some(path) = ssh::missing_identity(&self.ssh_identity, |p| p.is_file()) {
            let title = tr("ملف الهوية غير موجود", "The identity file is missing");
            self.report_error(title, &path.display().to_string());
            return;
        }
        let dir = win32::system32_dir();
        let launch = match ssh::prepare_launch(
            dir.as_deref(),
            |p| p.is_file(),
            token,
            self.ssh_identity.path(),
        ) {
            Ok(launch) => launch,
            Err(ssh::SshError::NoClient) => {
                let title = tr(
                    "تعذر العثور على عميل الاتصال",
                    "Could not find the OpenSSH client",
                );
                self.report_error(
                    title,
                    tr(
                        "العميل يأتي من مجلد النظام",
                        "The client comes from the system directory",
                    ),
                );
                return;
            }
            Err(ssh::SshError::BadHost) => {
                let title = tr("اسم المضيف مرفوض", "That host name was rejected");
                self.report_error(title, "");
                return;
            }
            Err(ssh::SshError::BadIdentity) => {
                let title = tr("مسار الهوية مرفوض", "That identity path was rejected");
                self.report_error(title, "");
                return;
            }
        };
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        if self.config.mux_enabled() && self.spawn_mux_command(cwd.clone(), &launch) {
            return;
        }
        let before = self.tabs.len();
        // The resolved argv is the process: System32's ssh.exe and its
        // arguments, with no shell wrapper and no second split.
        let argv: Vec<String> = std::iter::once(launch.program.to_string_lossy().into_owned())
            .chain(launch.args.iter().cloned())
            .collect();
        self.spawn_tab_named(cwd, &launch.command_line, Some(&argv), Some(launch.title));
        if self.tabs.len() == before && self.blocked_link.is_none() {
            let title = tr("تعذر تشغيل الاتصال", "Could not start the connection");
            self.report_error(title, &launch.command_line);
        }
    }

    /// The card a dropped SSH pane gets when the automatic budget is spent
    /// or off. The dead pane stays open under it: Enter respawns, Esc closes.
    pub(crate) fn raise_ssh_reconnect_card(&mut self, id: u64, command: String) {
        let host = shellintel::ssh_destination(&command)
            .map(|(_, host)| host)
            .unwrap_or_default();
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::Reconnect,
            pane: Some(id),
            lines: 1,
            chars: command.chars().count(),
            text: command,
            reason: format!("{} — {host}", tr("انقطع الاتصال", "The connection dropped")),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.request_redraw();
    }

    /// Put up the reconnect card of the pane in front, if it waits for one
    /// and nothing else is up. Several connections can drop at once, and the
    /// card is one: each waits here until its pane is looked at.
    pub(crate) fn raise_waiting_reconnect(&mut self) {
        let waiting = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.focused))
            .filter(|p| p.ended == Some(Ended::Reconnect))
            .map(|p| (p.id, p.command.clone()));
        if let Some((id, command)) = waiting {
            if !self.overlay_blocks_mouse() {
                self.raise_ssh_reconnect_card(id, command);
            }
        }
    }

    /// Telnet as a tab. `spawn_pane_launch` answers its command line itself
    /// (`telnet::pane_target`): no process starts.
    pub(crate) fn spawn_telnet(&mut self, host: &str, port: u16) {
        let line = telnet::command(host, port);
        let cwd = self.session().and_then(|s| s.spawn_cwd());
        self.spawn_tab_named(cwd, &line, None, Some(format!("telnet {host}")));
    }

    /// Enter on the reconnect card: the same command again, in the same
    /// pane. A manual retry starts a fresh automatic budget.
    pub(crate) fn confirm_ssh_reconnect(&mut self, p: &PendingPaste) {
        self.ssh_reconnects.remove(&p.text);
        if let Some((ti, pi)) = p.pane.and_then(|id| self.find_pane(id)) {
            self.respawn_in_place(ti, pi);
        }
    }
}

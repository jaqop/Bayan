//! The SFTP browser's side of the window.

use crate::*;

impl App {
    /// The SFTP host picker: the same hosts the SSH menu lists, but a
    /// selection browses files instead of opening a tab.
    pub(crate) fn open_sftp_hosts(&mut self) {
        let hosts = ssh::host_list(&self.config.ssh_hosts, &ssh::read_user_config());
        if hosts.is_empty() {
            let title = tr("لا مضيفين محفوظين", "No saved hosts");
            self.report_error(
                title,
                tr(
                    "أضف مضيفًا من قائمة SSH أولًا",
                    "Add a host in the SSH menu first",
                ),
            );
            return;
        }
        let rows = ssh_host_rows(hosts)
            .into_iter()
            .map(|(row, label)| match row {
                PaletteRow::SshHost(token) => {
                    let label = format!("SFTP — {token}");
                    (PaletteRow::SftpHost(token), label)
                }
                other => (other, label),
            })
            .collect();
        self.open_palette_rows(PaletteMode::SftpHosts, String::new(), rows);
    }

    /// Start browsing one host. The identity is the SSH menu's choice;
    /// What ssh cannot answer from a key or the agent, the card asks for.
    pub(crate) fn start_sftp_browser(&mut self, token: &str) {
        if ssh::target_from_token(token).is_err() {
            self.report_error(tr("اسم المضيف مرفوض", "That host name was rejected"), "");
            return;
        }
        if let Some(path) = ssh::missing_identity(&self.ssh_identity, |p| p.is_file()) {
            self.report_error(
                tr("ملف الهوية غير موجود", "The identity file is missing"),
                &link::preview(&path.display().to_string(), 240),
            );
            return;
        }
        self.close_sftp();
        self.sftp = Some(SftpBrowser {
            token: token.to_string(),
            identity: self.ssh_identity.clone(),
            cwd: String::new(),
            entries: Vec::new(),
            names: Vec::new(),
            busy: false,
            answers: askpass::Kept::default(),
            listing: None,
        });
        self.sftp_list(None);
    }

    /// The browser's rows: navigation first, then directories, then files.
    /// While a batch runs there is one status line and nothing to select.
    pub(crate) fn sftp_rows(&self) -> Vec<(PaletteRow, String)> {
        let Some(b) = &self.sftp else {
            return Vec::new();
        };
        if b.busy {
            return vec![(
                PaletteRow::SftpStatus(tr("…جارٍ التنفيذ", "…working").to_string()),
                format!("SFTP — {} {}", b.token, tr("…جارٍ التنفيذ", "…working")),
            )];
        }
        let mut rows = vec![
            (PaletteRow::SftpUp, tr(".. (الأعلى)", ".. (up)").to_string()),
            (PaletteRow::SftpRefresh, tr("تحديث", "Refresh").to_string()),
        ];
        // not into a folder whose names are not known yet
        if !b.cwd.is_empty() {
            rows.push((
                PaletteRow::SftpUpload,
                tr("رفع ملف…", "Upload file…").to_string(),
            ));
        }
        for e in &b.entries {
            if e.dir {
                rows.push((
                    PaletteRow::SftpDir(e.name.clone()),
                    format!("📁 {}", sftp::shown_name(&e.name)),
                ));
            } else {
                rows.push((
                    PaletteRow::SftpFile(e.name.clone()),
                    format!("{} — {} B", sftp::shown_name(&e.name), e.size),
                ));
            }
        }
        rows
    }

    /// Show the browser as it is now: over nothing, or in place of its own
    /// earlier rows. Not when the user moved on to another palette or ended
    /// the browser while a batch ran.
    pub(crate) fn reopen_sftp_palette(&mut self) {
        let other = self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode != PaletteMode::Sftp);
        if other || self.sftp.is_none() {
            return;
        }
        let rows = self.sftp_rows();
        self.open_palette_rows(PaletteMode::Sftp, String::new(), rows);
    }

    /// Close the browser and a listing under way, which could still ask for a
    /// password. A transfer goes on.
    pub(crate) fn close_sftp(&mut self) {
        self.sftp_gen += 1;
        if let Some(run) = self.sftp.take().and_then(|b| b.listing) {
            self.asks.refuse_run(run, Instant::now());
            self.stop_connection(run);
        }
    }

    /// A browser that is no longer on screen cannot come back, so it goes, and
    /// the password it kept with it. A batch still running brings it up again.
    pub(crate) fn end_sftp_out_of_sight(&mut self) {
        let shown = self.palette.as_ref().is_some_and(|p| {
            matches!(
                p.mode,
                PaletteMode::Sftp | PaletteMode::SftpUpload | PaletteMode::SftpHosts
            )
        });
        if !shown && self.sftp.as_ref().is_some_and(|b| !b.busy) {
            self.sftp = None;
        }
    }

    /// Where a download lands: the focused pane's folder, else the launch
    /// folder, else the profile root. Never a server-chosen path.
    pub(crate) fn sftp_local_dir(&self) -> Option<std::path::PathBuf> {
        self.session()
            .and_then(|s| s.spawn_cwd())
            .or_else(|| self.start_dir.clone())
            .or_else(|| std::env::var("USERPROFILE").ok())
            .map(std::path::PathBuf::from)
    }

    pub(crate) fn sftp_download(&mut self, name: &str) {
        let Some(dir) = self.sftp_local_dir() else {
            self.report_error(
                tr("لا مجلد محلي معروف", "No local folder known"),
                tr(
                    "افتح مجلدًا في اللوحة أولًا",
                    "Open a folder in the pane first",
                ),
            );
            return;
        };
        // A server's name for the file, and never over a file of the user's.
        let to = sftp::safe_local_name(name).map(|name| {
            dir.join(sftp::free_name(&name, |n| {
                let to = dir.join(n);
                to.exists() || sftp::partial_path(&to).exists()
            }))
        });
        let batch = to
            .as_ref()
            .and_then(|to| sftp::get_batch(&self.sftp_cwd(), name, &sftp::partial_path(to)));
        let (Some(to), Some(batch)) = (to, batch) else {
            self.report_error(
                tr("اسم الملف مرفوض", "That file name was rejected"),
                &link::preview(name, 240),
            );
            return;
        };
        let name = name.to_string();
        self.sftp_run(sftp::Op::Get { name, to }, batch);
    }

    /// The remote folder on screen; empty before the first listing.
    pub(crate) fn sftp_cwd(&self) -> String {
        self.sftp
            .as_ref()
            .map(|b| b.cwd.clone())
            .unwrap_or_default()
    }

    /// List the folder on screen, or the one a `step` away from it.
    pub(crate) fn sftp_list(&mut self, step: Option<&str>) {
        if let Some(batch) = sftp::list_batch(&self.sftp_cwd(), step) {
            self.sftp_run(sftp::Op::List, batch);
        }
    }

    pub(crate) fn sftp_upload(&mut self, raw: &str) {
        if self.sftp_cwd().is_empty() {
            self.reopen_sftp_palette();
            return;
        }
        let path = std::path::PathBuf::from(raw.trim());
        if !path.is_file() {
            self.report_error(
                tr("الملف غير موجود", "That file does not exist"),
                &link::preview(raw, 240),
            );
            self.reopen_sftp_palette();
            return;
        }
        let name = path.file_name().and_then(|n| n.to_str()).map(|name| {
            sftp::free_name(name, |n| {
                self.sftp
                    .as_ref()
                    .is_some_and(|b| sftp::is_taken(&b.names, n))
            })
        });
        let batch = name
            .as_ref()
            .and_then(|name| sftp::put_batch(&self.sftp_cwd(), &path, name));
        let (Some(name), Some(batch)) = (name, batch) else {
            self.report_error(
                tr("اسم الملف مرفوض", "That file name was rejected"),
                &link::preview(raw, 240),
            );
            self.reopen_sftp_palette();
            return;
        };
        // taken from here on, even if the listing after it fails
        if let Some(b) = self.sftp.as_mut() {
            b.names.push(name.clone());
        }
        self.sftp_run(sftp::Op::Put(name), batch);
    }

    /// One bounded background batch. The UI thread never waits on the
    /// network; the reply arrives as a UserEvent with this generation.
    pub(crate) fn sftp_run(&mut self, op: sftp::Op, batch: String) {
        let Some(browser) = self.sftp.as_ref() else {
            return;
        };
        if browser.busy {
            return;
        }
        let token = browser.token.clone();
        let identity = browser.identity.clone();
        let Some(exe) = sftp::resolve_sftp(win32::system32_dir().as_deref(), |p| p.is_file())
        else {
            self.report_error(
                tr(
                    "تعذر العثور على عميل SFTP",
                    "Could not find the SFTP client",
                ),
                tr(
                    "العميل يأتي من مجلد النظام",
                    "The client comes from the system directory",
                ),
            );
            return;
        };
        let mut cmd = std::process::Command::new(&exe);
        let answers = std::sync::Arc::clone(&browser.answers);
        let ask = self.ask_run(&mut cmd, &token, Some(&answers));
        let args = match sftp::build_sftp_args(&token, identity.path(), ask.is_some()) {
            Ok(args) => args,
            Err(_) => {
                self.report_error(tr("اسم المضيف مرفوض", "That host name was rejected"), "");
                return;
            }
        };
        self.sftp_gen += 1;
        let gen = self.sftp_gen;
        if let Some(b) = self.sftp.as_mut() {
            b.busy = true;
            let listing = ask.as_ref().filter(|_| op == sftp::Op::List);
            b.listing = listing.map(|a| a.id);
        }
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("bayan-sftp".into())
            .spawn(move || {
                cmd.args(&args);
                let limit = op.limit();
                let run = ask.as_ref().map_or(0, |a| a.id);
                let paused = || {
                    ask.as_ref()
                        .map_or(Some(std::time::Duration::ZERO), |a| a.waited.total())
                };
                let done = process::run_with_stdin(cmd, batch.into_bytes(), limit, &paused);
                let mut reply = match done {
                    Some(out) => SftpReply {
                        gen,
                        run,
                        logged_in: !matches!(out.status.code(), Some(255 | -1)),
                        op,
                        ok: out.status.success(),
                        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    },
                    None => SftpReply {
                        gen,
                        run,
                        logged_in: true,
                        op,
                        ok: false,
                        stdout: String::new(),
                        stderr: tr("انتهت المهلة (30 ثانية)", "Timed out (30 s)").to_string(),
                    },
                };
                if let sftp::Op::Get { to, .. } = &mut reply.op {
                    let partial = sftp::partial_path(to);
                    if !reply.ok {
                        let _ = std::fs::remove_file(&partial);
                    } else {
                        match sftp::finish_download(&partial, to) {
                            Ok(landed) => *to = landed,
                            Err(error) => {
                                reply.ok = false;
                                reply.stderr = error.to_string();
                            }
                        }
                    }
                }
                let _ = proxy.send_event(UserEvent::Sftp(reply));
            });
        if spawned.is_err() {
            if let Some(b) = self.sftp.as_mut() {
                b.busy = false;
            }
            self.report_error(
                tr("تعذر بدء عملية SFTP", "Could not start the SFTP run"),
                "",
            );
        }
        self.reopen_sftp_palette();
    }

    /// A batch finished: update the listing, toast a transfer, or raise
    /// the failure. A stale generation (browser ended, newer run began)
    /// leaves the browser alone, but the end of a transfer is still told:
    /// Esc puts the browser away, not the copy.
    pub(crate) fn sftp_reply(&mut self, mut reply: SftpReply) {
        if reply.op == sftp::Op::List && sftp::listing_refused(&reply.stdout, &reply.stderr) {
            reply.ok = false;
        }
        let title = tr("بيان — SFTP", "Bayan — SFTP");
        let refused = self.end_ask(reply.run, reply.logged_in) && !reply.ok;
        match &reply.op {
            sftp::Op::Get { name, to } if reply.ok => self.toast_from_pty(
                title,
                &format!("{}: {name} → {}", tr("نُزل", "Downloaded"), to.display()),
            ),
            sftp::Op::Put(name) if reply.ok => {
                self.toast_from_pty(title, &format!("{}: {name}", tr("رُفع", "Uploaded")))
            }
            _ => {}
        }
        if reply.gen != self.sftp_gen || self.sftp.is_none() {
            if !reply.ok && !refused && reply.op != sftp::Op::List {
                let why = sftp::reason(&reply.stderr, &reply.stdout)
                    .unwrap_or(tr("فشل الاتصال", "The connection failed"));
                let text = format!("{}: {}", tr("تعذّر SFTP", "SFTP failed"), why);
                self.toast_from_pty(title, &link::preview(&text, 200));
            }
            return;
        }
        if let Some(b) = self.sftp.as_mut() {
            b.busy = false;
            b.listing = None;
            // what a failed upload left is its own, for the next try to replace
            if let (sftp::Op::Put(name), false) = (&reply.op, reply.ok) {
                b.names.retain(|n| n != name);
            }
        }
        if refused {
            // Esc on the card: back to the listing, or out if there is none
            if self.sftp_cwd().is_empty() {
                self.sftp = None;
                self.palette = self.palette.take().filter(|p| p.mode != PaletteMode::Sftp);
            } else {
                self.reopen_sftp_palette();
            }
            return;
        }
        if !reply.ok {
            let shown = sftp::reason(&reply.stderr, &reply.stdout)
                .unwrap_or(tr("فشل الاتصال", "The connection failed"));
            self.report_error(tr("تعذّر SFTP", "SFTP failed"), shown);
            self.reopen_sftp_palette();
            return;
        }
        match reply.op {
            sftp::Op::List => {
                let cwd = sftp::parse_pwd(&reply.stdout);
                let listing = sftp::parse_listing(&reply.stdout);
                if let Some(b) = self.sftp.as_mut() {
                    // a list without its folder's name is of no known folder
                    b.cwd = cwd.unwrap_or_default();
                    b.entries = listing.entries;
                    b.names = listing.names;
                }
                self.reopen_sftp_palette();
            }
            sftp::Op::Get { .. } => self.reopen_sftp_palette(),
            // show the uploaded file in the listing
            sftp::Op::Put(_) => self.sftp_list(None),
        }
    }
}

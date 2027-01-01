//! The project's tasks, the ports in use, and the running containers: the lists behind them and what a chosen row does.

use crate::*;

impl App {
    /// The tasks of the project the focused pane stands in. The files are read
    /// on a thread, so a slow disk never holds the window.
    pub(crate) fn open_tasks(&mut self) {
        let Some(folder) = self.session().and_then(|s| s.spawn_cwd()) else {
            self.report_error(
                tr("لا مجلد محلي معروف", "No local folder known"),
                tr("افتح لوحة في مجلد أولًا", "Open a pane in a folder first"),
            );
            return;
        };
        let wait = tr("يبحث…", "Searching…").to_string();
        let rows = vec![(PaletteRow::SftpStatus(wait.clone()), wait)];
        self.open_palette_rows(PaletteMode::Tasks, String::new(), rows);
        // every list that opens ends the searches of the one before it
        let gen = self.project_gen;
        let proxy = self.proxy.clone();
        let started = std::thread::Builder::new()
            .name("bayan-tasks".into())
            .spawn(move || {
                let tasks = tasks::read(&folder);
                let _ = proxy.send_event(UserEvent::Tasks { gen, tasks });
            });
        if started.is_err() {
            self.show_tasks(gen, Vec::new());
        }
    }

    pub(crate) fn show_tasks(&mut self, gen: u64, tasks: Vec<tasks::Task>) {
        if gen != self.project_gen {
            return;
        }
        let list = self.palette.as_mut();
        let Some(list) = list.filter(|p| p.mode == PaletteMode::Tasks) else {
            return;
        };
        list.extras = task_rows(tasks);
        list.pressed = None;
        self.bump_reader();
        self.request_redraw();
    }

    /// Write the task's command at the prompt. Enter stays the user's. A pane
    /// that is busy, or stands in another folder, is left as it is, and the
    /// command waits in a new tab.
    pub(crate) fn write_task(&mut self, task: &tasks::Task) {
        self.write_at_prompt(Some(&task.folder), |shell| match shell {
            shellint::ShellKind::PowerShell => tasks::for_powershell(&task.command),
            _ => task.command.clone(),
        });
    }

    /// Write a command at a free prompt of this PC without Enter: in the
    /// focused pane if it stands in `folder` (`None`: any), else in a new tab.
    pub(crate) fn write_at_prompt(
        &mut self,
        folder: Option<&str>,
        command: impl Fn(shellint::ShellKind) -> String,
    ) {
        let ready = self.session().is_some_and(|s| {
            let here = |folder: &str| {
                s.spawn_cwd()
                    .is_some_and(|at| at.eq_ignore_ascii_case(folder))
            };
            s.work() == awake::Work::Idle && !s.is_remote() && folder.is_none_or(here)
        });
        if !ready {
            if let Some(folder) = folder.filter(|folder| !term::usable_spawn_dir(folder)) {
                self.report_error(tr("لا مجلد محلي معروف", "No local folder known"), folder);
                return;
            }
            let before = self.tabs.len();
            self.spawn_tab(folder.map(str::to_string));
            if self.tabs.len() == before {
                return;
            }
        }
        let shell = self.session().map_or(shellint::ShellKind::Unknown, |s| {
            shellint::shell_kind(s.shell())
        });
        // to this pane only, also while typing goes to all of them
        self.arm_pending(PendingKind::Command, command(shell), None);
    }

    pub(crate) fn open_ports(&mut self) {
        let rows = ports::list(&self.shells())
            .into_iter()
            .map(|listener| {
                let tab = listener.pane.and_then(|pane| self.find_pane(pane));
                let tab = tab.map(|(ti, _)| self.tabs[ti].label());
                let label = port_label(&listener, tab.as_deref());
                (PaletteRow::Port(listener), label)
            })
            .collect();
        self.open_palette_rows(PaletteMode::Ports, String::new(), or_nothing(rows));
    }

    /// What can be done about one port.
    pub(crate) fn open_port(&mut self, listener: ports::Listener) {
        let rows = port_rows(&listener, self.elevated);
        self.open_palette_rows(PaletteMode::Port, String::new(), rows);
    }

    /// Open a server of this PC in the browser, by the way of any link.
    pub(crate) fn browse_port(&mut self, listener: &ports::Listener) {
        let span = link::LinkSpan {
            start_col: 0,
            end_col: 0,
            kind: link::LinkKind::Url {
                uri: format!("http://{}", listener.address()),
            },
        };
        let editor = elevate::configured_editor(self.elevated, self.config.editor.as_deref());
        match span.activate(None, editor) {
            _ if self.elevated => {
                let reason = link::RefuseReason::PrivilegedOpen;
                self.refuse_link(reason, &listener.address());
            }
            link::Action::Refuse { reason, shown } => self.refuse_link(reason, &shown),
            other => self.spawn_link_open(other),
        }
    }

    pub(crate) fn stop_port(&mut self, listener: &ports::Listener) {
        if listener.may_stop(self.elevated) && ports::stop(listener) {
            self.open_ports();
        } else {
            self.report_error(
                tr("تعذر إيقاف البرنامج", "Could not stop the program"),
                &port_label(listener, None),
            );
        }
    }

    pub(crate) fn show_pane(&mut self, id: u64) {
        if let Some((tab, pane)) = self.find_pane(id) {
            self.switch_tab(tab);
            self.focus_pane_at(pane);
            self.sync_focus(None);
        }
    }

    /// A list of shells opened: ask the container engines, one time at once.
    pub(crate) fn ask_containers(&mut self) {
        if self.elevated || self.asking_containers {
            return;
        }
        let proxy = self.proxy.clone();
        let started = std::thread::Builder::new()
            .name("bayan-containers".into())
            .spawn(move || {
                let _ = proxy.send_event(UserEvent::Containers(containers::running()));
            });
        self.asking_containers = started.is_ok();
    }

    /// The answer, put into the list if it is still open.
    pub(crate) fn set_containers(&mut self, found: Vec<shells::Shell>) {
        self.asking_containers = false;
        if self.containers == found {
            return;
        }
        let rows = container_rows(&found);
        let gone = std::mem::replace(&mut self.containers, found);
        let is_old = |row: &PaletteRow| matches!(row, PaletteRow::Shell(c) if gone.iter().any(|s| s.command == *c));
        if let Some(menu) = self.palette.as_mut() {
            let shells = |(row, _): &(PaletteRow, String)| *row == PaletteRow::OpenSsh;
            menu.pressed = None;
            if matches!(menu.mode, PaletteMode::SubMenu { .. }) && menu.extras.iter().any(shells) {
                menu.extras.retain(|(row, _)| !is_old(row));
                menu.extras.extend(rows);
            }
        }
        self.measure_menu();
        self.bump_reader();
        self.request_redraw();
    }
}

fn task_rows(tasks: Vec<tasks::Task>) -> Vec<(PaletteRow, String)> {
    let rows = tasks.into_iter().map(|task| {
        let title = lang::part(&chrome_text(&task.title));
        let label = if task.detail.is_empty() {
            title
        } else {
            format!("{title} — {}", lang::part(&chrome_text(&task.detail)))
        };
        (PaletteRow::Task(task), lang::keys_line(&label))
    });
    let rows: Vec<_> = rows.collect();
    if rows.is_empty() {
        let none = tr("لا مهام في هذا المجلد", "No tasks in this folder").to_string();
        return vec![(PaletteRow::SftpStatus(none.clone()), none)];
    }
    rows
}

fn or_nothing(rows: Vec<(PaletteRow, String)>) -> Vec<(PaletteRow, String)> {
    if rows.is_empty() {
        let none = tr("لا نتائج", "No matches").to_string();
        return vec![(PaletteRow::SftpStatus(none.clone()), none)];
    }
    rows
}

fn port_label(listener: &ports::Listener, tab: Option<&str>) -> String {
    let mut label = format!(
        "{} · {}",
        lang::part(&listener.port.to_string()),
        lang::part(&chrome_text(listener.name()))
    );
    if let Some(tab) = tab {
        label.push_str(&format!(" — {}", lang::part(&chrome_text(tab))));
    }
    lang::keys_line(&label)
}

fn port_rows(listener: &ports::Listener, elevated: bool) -> Vec<(PaletteRow, String)> {
    let address = listener.address();
    let with = |what: &str, of: &str| lang::keys_line(&format!("{what} — {}", lang::part(of)));
    let mut rows = vec![(
        PaletteRow::PortBrowse(listener.clone()),
        with(tr("فتح في المتصفح", "Open in the browser"), &address),
    )];
    if let Some(pane) = listener.pane {
        let label = tr("الانتقال إلى التبويب", "Go to the tab");
        rows.push((PaletteRow::ShowPane(pane), label.to_string()));
    }
    rows.push((
        PaletteRow::CopyText(address.clone()),
        with(tr("نسخ", "Copy"), &address),
    ));
    if listener.may_stop(elevated) {
        let name = lang::part(&chrome_text(listener.name()));
        let label = lang::trf("إيقاف {program}", "Stop {program}", &[("program", &name)]);
        rows.push((PaletteRow::PortStop(listener.clone()), label));
    }
    rows
}

/// The running containers, for the end of a list of shells.
pub(crate) fn container_rows(found: &[shells::Shell]) -> Vec<(PaletteRow, String)> {
    (found.iter())
        .map(|s| (PaletteRow::Shell(s.command.clone()), s.name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_offers_the_browser_first_and_stopping_last() {
        let mut server = ports::Listener {
            port: 5173,
            pid: 900,
            program: "node.exe".into(),
            host: "localhost".into(),
            pane: Some(3),
        };
        let kinds = |l: &ports::Listener| {
            let rows = port_rows(l, false);
            assert!(rows[0].1.contains("localhost:5173"));
            assert!(matches!(rows[0].0, PaletteRow::PortBrowse(_)));
            let stop = matches!(rows.last(), Some((PaletteRow::PortStop(_), _)));
            (rows.len(), stop)
        };
        assert_eq!(kinds(&server), (4, true));
        server.program = "svchost.exe".into();
        server.pane = None;
        assert_eq!(kinds(&server), (2, false));
    }

    #[test]
    fn an_empty_list_says_so_and_runs_nothing() {
        for rows in [task_rows(Vec::new()), or_nothing(Vec::new())] {
            assert!(matches!(rows[..], [(PaletteRow::SftpStatus(_), _)]));
        }
    }
}

//! The "New terminal" list: one shell and one folder, then where they open.

use crate::*;

/// What the next terminal will be. Kept while the list is open.
#[derive(Clone, Default)]
pub(crate) struct NewTerminal {
    /// A `PaletteRow::Shell` token.
    shell: String,
    folder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    PickShell,
    PickFolder,
    Shell(String),
    Folder(String),
    Open(Place),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Tab,
    Beside,
    Below,
    Window,
    /// A window of its own: one window never mixes the two rights.
    Administrator,
}

/// The row a fresh list stands on, so Enter alone opens a tab.
const FIRST_PLACE: usize = 2;

impl App {
    pub(crate) fn open_new_terminal(&mut self) {
        let folder = self.session().and_then(|s| s.spawn_cwd());
        self.new_terminal = NewTerminal {
            shell: self.spawn_shell(),
            folder: folder.or_else(|| self.config.startup_dir()).or_else(home),
        };
        self.show_new_terminal();
        self.ask_containers();
    }

    pub(crate) fn show_new_terminal(&mut self) {
        let rows = self.new_terminal_rows();
        self.open_palette_rows(PaletteMode::NewTerminal, String::new(), rows);
        if let Some(list) = self.palette.as_mut() {
            list.sel = FIRST_PLACE;
        }
    }

    /// The installed shells changed under the open list. What was typed in it
    /// and the chosen row stay.
    pub(crate) fn refresh_new_terminal(&mut self) {
        let rows = self.new_terminal_rows();
        if let Some(list) = self.palette.as_mut() {
            if list.mode == PaletteMode::NewTerminal {
                list.extras = rows;
            }
        }
    }

    pub(crate) fn new_terminal_step(&mut self, step: Step) {
        match step {
            Step::PickShell => {
                let rows = self.shell_rows().into_iter().filter_map(|(row, label)| {
                    let PaletteRow::Shell(token) = row else {
                        return None;
                    };
                    Some((PaletteRow::NewTerminal(Step::Shell(token)), label))
                });
                let rows = rows.collect();
                self.open_palette_rows(PaletteMode::NewTerminalShell, String::new(), rows);
            }
            Step::PickFolder => {
                let rows = folder_rows(self.known_folders());
                self.open_palette_rows(PaletteMode::NewTerminalFolder, String::new(), rows);
            }
            Step::Shell(token) => {
                // a profile with a folder of its own brings it
                if let Some(folder) = self.shell_of(&token).and_then(|s| s.cwd) {
                    self.new_terminal.folder = Some(folder);
                }
                self.new_terminal.shell = token;
                self.show_new_terminal();
            }
            Step::Folder(folder) => {
                if term::usable_spawn_dir(&folder) {
                    self.new_terminal.folder = Some(folder);
                    self.show_new_terminal();
                } else {
                    let title = tr("لا مجلد محلي معروف", "No local folder known");
                    self.report_error(title, &folder);
                }
            }
            Step::Open(place) => self.open_terminal_at(place),
        }
    }

    /// The installed shell, profile or container behind a row's token.
    pub(crate) fn shell_of(&self, token: &str) -> Option<shells::Shell> {
        shells::find_profile(&self.shell_profiles, token)
            .or_else(|| self.containers.iter().find(|s| s.command == token))
            .cloned()
    }

    fn open_terminal_at(&mut self, place: Place) {
        let NewTerminal { shell, folder } = self.new_terminal.clone();
        let profile = self.shell_of(&shell);
        let command = profile.as_ref().map_or(&shell, |p| &p.command).clone();
        match place {
            Place::Tab => {
                // a tab of a container has its name, as from the other lists
                let container = self.containers.iter().find(|s| s.command == shell);
                let name = container.map(|s| s.name.clone());
                self.spawn_tab_profile(folder, &command, None, name, profile);
            }
            Place::Beside | Place::Below => {
                let side = match place {
                    Place::Beside => Orientation::Row,
                    _ => Orientation::Column,
                };
                let folder = folder.and_then(|f| term::accept_local_cwd(&f));
                self.split_with(side, |app| {
                    app.spawn_pane_launch(folder.as_deref(), &command, None, profile.as_ref())
                });
            }
            Place::Window | Place::Administrator => {
                let name = profile.map_or(shell, |p| if p.custom { p.token() } else { p.name });
                let admin = self.elevated || place == Place::Administrator;
                self.start_window(&window_args(admin, &name, folder.as_deref()));
            }
        }
    }

    fn new_terminal_rows(&self) -> Vec<(PaletteRow, String)> {
        let NewTerminal { shell, folder } = &self.new_terminal;
        let profile = self.shell_of(shell);
        let name = profile
            .as_ref()
            .map_or_else(|| shell.clone(), shells::Shell::display_label);
        let named = |what: &str, of: &str| {
            lang::keys_line(&format!("{what}: {}", lang::part(&chrome_text(of))))
        };
        let mut rows = vec![
            (Step::PickShell, named(tr("الصدفة", "Shell"), &name)),
            (
                Step::PickFolder,
                named(tr("المجلد", "Folder"), folder.as_deref().unwrap_or("—")),
            ),
        ];
        let installed = shells::find_profile(&self.shell_profiles, shell);
        let places = places(installed, self.elevated);
        rows.extend(
            places
                .into_iter()
                .map(|p| (Step::Open(p), p.label().into())),
        );
        rows.into_iter()
            .map(|(step, label)| (PaletteRow::NewTerminal(step), label))
            .collect()
    }

    /// The folders of every open pane, this one's first, then the usual ones.
    fn known_folders(&self) -> Vec<String> {
        let here = self.session().and_then(|s| s.spawn_cwd());
        let panes = self.tabs.iter().flat_map(|tab| &tab.panes);
        let open = panes.filter_map(|pane| pane.session.spawn_cwd());
        let usual = [self.config.startup_dir(), home()];
        let mut found: Vec<String> = Vec::new();
        for folder in here
            .into_iter()
            .chain(open)
            .chain(usual.into_iter().flatten())
        {
            if !found.iter().any(|f| f.eq_ignore_ascii_case(&folder)) {
                found.push(folder);
            }
        }
        found
    }
}

impl Place {
    fn label(self) -> &'static str {
        match self {
            Self::Tab => tr("تبويب جديد", "New tab"),
            Self::Beside => keybinds::Action::SplitH.label(),
            Self::Below => keybinds::Action::SplitV.label(),
            Self::Window => tr("نافذة جديدة", "New window"),
            Self::Administrator => tr("تشغيل كمسؤول", "Run as administrator"),
        }
    }
}

/// Where this shell can open. Another window looks its shell up by name, so a
/// container cannot go there, and an administrator window knows only the
/// shells it finds itself.
fn places(installed: Option<&shells::Shell>, elevated: bool) -> Vec<Place> {
    let mut places = vec![Place::Tab, Place::Beside, Place::Below];
    let Some(profile) = installed else {
        return places;
    };
    let admin = !profile.custom && elevate::elevation_profile_name(&profile.name).is_ok();
    if !elevated || admin {
        places.push(Place::Window);
    }
    if !elevated && admin {
        places.push(Place::Administrator);
    }
    places
}

/// Argv of the other window. An administrator one is told the shell's name and
/// nothing else, so the folder stays behind.
fn window_args(admin: bool, name: &str, folder: Option<&str>) -> Vec<String> {
    let mut args = vec![
        if admin { "--elevated" } else { "--new-window" },
        "-p",
        name,
    ];
    if let Some(folder) = folder.filter(|_| !admin) {
        args.extend(["-d", folder]);
    }
    args.into_iter().map(String::from).collect()
}

fn folder_rows(folders: Vec<String>) -> Vec<(PaletteRow, String)> {
    (folders.into_iter())
        .map(|f| {
            let label = lang::part(&chrome_text(&f));
            (PaletteRow::NewTerminal(Step::Folder(f)), label)
        })
        .collect()
}

/// The folders that match, and the typed one first when it is a whole path.
/// Its disk is not asked before it is chosen.
pub(crate) fn typed_folder_rows(
    known: Vec<(PaletteRow, String)>,
    query: &str,
) -> Vec<(PaletteRow, String)> {
    let typed = query.trim().trim_matches('"');
    let whole = typed.get(1..3).is_some_and(|s| s == ":\\" || s == ":/");
    let typed = whole.then(|| term::accept_local_cwd(typed)).flatten();
    let mut rows = folder_rows(typed.into_iter().collect());
    let mut known = filter_palette_rows(known, query);
    known.retain(|known| !rows.contains(known));
    rows.extend(known);
    rows
}

fn home() -> Option<String> {
    std::env::var("USERPROFILE").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(name: &str, command: &str, custom: bool) -> shells::Shell {
        shells::Shell {
            name: name.into(),
            command: command.into(),
            custom,
            ..shells::Shell::default()
        }
    }

    #[test]
    fn another_window_is_offered_only_a_shell_it_can_find() {
        use Place::*;
        let cmd = shell("Command Prompt", "cmd.exe", false);
        assert_eq!(
            places(Some(&cmd), false),
            [Tab, Beside, Below, Window, Administrator]
        );
        assert_eq!(places(Some(&cmd), true), [Tab, Beside, Below, Window]);
        let own = shell("work", "cmd.exe", true);
        assert_eq!(places(Some(&own), false), [Tab, Beside, Below, Window]);
        assert_eq!(places(Some(&own), true), [Tab, Beside, Below]);
        // a running container
        assert_eq!(places(None, false), [Tab, Beside, Below]);
    }

    #[test]
    fn an_administrator_window_gets_a_name_and_no_folder() {
        let args = window_args(true, "Command Prompt", Some("C:\\work"));
        assert_eq!(args, ["--elevated", "-p", "Command Prompt"]);
        let args = window_args(false, "Command Prompt", Some("C:\\my work"));
        let Ok(cli::CliAction::Launch(launch)) = cli::parse(args) else {
            panic!("the other window understands its arguments");
        };
        assert!(launch.new_window && !launch.elevated);
        assert_eq!(launch.profile.as_deref(), Some("Command Prompt"));
        assert_eq!(launch.directory.as_deref(), Some("C:\\my work"));
    }

    #[test]
    fn a_typed_folder_comes_first_and_only_as_a_whole_local_path() {
        let known = || folder_rows(vec!["C:\\work".into(), "D:\\games".into()]);
        let folders = |query: &str| -> Vec<String> {
            (typed_folder_rows(known(), query).into_iter())
                .map(|(row, _)| match row {
                    PaletteRow::NewTerminal(Step::Folder(f)) => f,
                    _ => unreachable!(),
                })
                .collect()
        };
        assert_eq!(folders(""), ["C:\\work", "D:\\games"]);
        assert_eq!(folders("games"), ["D:\\games"]);
        assert_eq!(folders("\"C:\\work\\new\""), ["C:\\work\\new"]);
        assert_eq!(folders("C:\\work"), ["C:\\work"]);
        assert!(folders("\\\\server\\share").is_empty());
    }
}

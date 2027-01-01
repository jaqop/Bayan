//! Menus that open menus: which ones there are, where a child card goes, when
//! the pointer is on its way into it, and the icon each row wears.

use crate::app::new_terminal::{Place as NewPlace, Step as NewStep};
use crate::icons;
use crate::keybinds::Action;
use crate::lang::tr;
use crate::render::Rect;
use crate::PaletteRow;

/// A row of the right-click menu that opens a menu of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sub {
    /// a new tab with one of the installed shells
    Shells,
    /// the colour themes, shown live under the pointer
    Themes,
    /// what is done with the pane's output and history
    History,
    /// the colours a tab can wear
    TabColors,
    /// the groups a tab can move to
    Groups,
}

/// Which tabs a row of the tab menu closes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Closing {
    This,
    /// every other tab in its group
    Others,
    /// the tabs after it in its group
    After,
}

/// The colours of a tab, in the order of [`color_rows`]. A tab keeps the
/// index, so an entry must not move.
pub(crate) const TAB_COLORS: [(u8, u8, u8); 7] = [
    (0xe5, 0x53, 0x4b),
    (0xe0, 0x82, 0x3d),
    (0xd4, 0xa7, 0x2c),
    (0x46, 0xa7, 0x58),
    (0x2a, 0xa5, 0xa0),
    (0x4c, 0x8d, 0xf6),
    (0xc0, 0x68, 0xd8),
];

pub(crate) fn tab_color(i: u8) -> Option<(u8, u8, u8)> {
    TAB_COLORS.get(usize::from(i)).copied()
}

/// The rows of [`Sub::TabColors`].
pub(crate) fn color_rows() -> Vec<(PaletteRow, String)> {
    let names = [
        tr("أحمر", "Red"),
        tr("برتقالي", "Orange"),
        tr("أصفر", "Yellow"),
        tr("أخضر", "Green"),
        tr("سماوي", "Cyan"),
        tr("أزرق", "Blue"),
        tr("أرجواني", "Magenta"),
    ];
    let none = (PaletteRow::TabColor(None), tr("بلا", "None").to_string());
    let named = (0..).zip(names);
    std::iter::once(none)
        .chain(named.map(|(i, name)| (PaletteRow::TabColor(Some(i)), name.to_string())))
        .collect()
}

/// A tab's own menu. `folder`: its folder is known; `others` and `after`:
/// there are tabs in its group to close beside it.
pub(crate) fn tab_rows(folder: bool, others: bool, after: bool) -> Vec<(PaletteRow, String)> {
    let action = |a: Action| (PaletteRow::Builtin(a), a.label().to_string());
    let line = || (PaletteRow::Separator, String::new());
    let close = |which, label: &str| (PaletteRow::CloseTabs(which), label.to_string());
    let mut rows = vec![
        action(Action::RenameTab),
        (
            PaletteRow::Sub(Sub::TabColors),
            tr("لون التبويب", "Tab color").to_string(),
        ),
        (
            PaletteRow::Sub(Sub::Groups),
            tr("نقل إلى مجموعة", "Move to group").to_string(),
        ),
        line(),
        action(Action::DuplicateTab),
        action(Action::ReopenTab),
        (
            PaletteRow::Sub(Sub::Shells),
            tr("تبويب جديد بطرفية…", "New tab with shell…")
                .trim_end_matches('…')
                .to_string(),
        ),
    ];
    if folder {
        rows.push((
            PaletteRow::CopyFolder,
            tr("نسخ مسار المجلد", "Copy folder path").to_string(),
        ));
    }
    rows.push(line());
    if others {
        let label = tr("إغلاق التبويبات الأخرى", "Close other tabs");
        rows.push(close(Closing::Others, label));
    }
    if after {
        let label = tr("إغلاق ما بعده", "Close tabs after this one");
        rows.push(close(Closing::After, label));
    }
    rows.push(close(Closing::This, tr("إغلاق التبويب", "Close tab")));
    rows
}

/// How a row of a menu is laid out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shape {
    Row,
    /// A thin line between two groups.
    Rule,
    /// One of the first few actions, side by side on one line.
    Quick,
}

/// The actions that share the first line of the right-click menu.
pub(crate) fn is_quick(row: &PaletteRow) -> bool {
    use Action::{Copy, Paste, Search, SelectAll};
    matches!(row, PaletteRow::Builtin(Copy | Paste | Search | SelectAll))
}

/// The shapes of `rows`. Quick ones count only at the head of a menu under
/// the pointer: a filtered list, or the palette, is rows from top to bottom.
pub(crate) fn shapes(rows: &[(PaletteRow, String)], quick: bool) -> Vec<Shape> {
    let head = rows
        .iter()
        .take_while(|(r, _)| quick && is_quick(r))
        .count();
    rows.iter()
        .enumerate()
        .map(|(i, (row, _))| match row {
            PaletteRow::Separator => Shape::Rule,
            _ if i < head => Shape::Quick,
            _ => Shape::Row,
        })
        .collect()
}

/// Up and down take the line of quick actions as one row: down leaves it from
/// any of them, and up enters it at its first. Returns how many there are and
/// the row to step from.
pub(crate) fn quick_line(shapes: &[Shape], from: usize, step: i32) -> (usize, usize) {
    let quick = shapes.iter().take_while(|s| **s == Shape::Quick).count();
    let start = match from < quick {
        true if step > 0 => quick - 1,
        true => 0,
        false => from,
    };
    (quick, start)
}

/// Left and right along the line of quick actions, `None` off it.
pub(crate) fn along_quick(shapes: &[Shape], sel: usize, forward: bool) -> Option<usize> {
    let quick = shapes.iter().take_while(|s| **s == Shape::Quick).count();
    (sel < quick).then(|| {
        if forward {
            (sel + 1).min(quick - 1)
        } else {
            sel.saturating_sub(1)
        }
    })
}

/// The icon of a tab: what its focused pane runs.
pub(crate) fn tab_icon(shell: &str, claude: bool) -> char {
    if claude {
        icons::CLAUDE
    } else if shell.contains("ssh") {
        icons::SERVER
    } else {
        shell_icon(shell)
    }
}

/// The rows of [`Sub::History`].
pub(crate) const HISTORY: [Action; 9] = [
    Action::CopyLastOutput,
    Action::CopyMode,
    Action::HintJump,
    Action::PromptPrev,
    Action::PromptNext,
    Action::PauseOutput,
    Action::ExportHistory,
    Action::ExportHistoryTimed,
    Action::ClearScrollback,
];

/// Top left corner of a child `size` big, beside the `parent` card and level
/// with the `row` that opened it: on the reading side, on the other one when
/// there is no room, and inside the frame either way.
pub(crate) fn beside(
    parent: Rect,
    row: Rect,
    size: (i32, i32),
    frame: (i32, i32),
    rtl: bool,
) -> (i32, i32) {
    let (left, right) = (parent.0 - size.0 + 1, parent.0 + parent.2 - 1);
    let x = match (rtl, left >= 0, right + size.0 <= frame.0) {
        (true, true, _) | (false, true, false) => left,
        (false, _, true) | (true, false, true) => right,
        (_, false, false) => {
            if rtl {
                left
            } else {
                right
            }
        }
    };
    // the child's first row, not its edge, is level with the parent's row
    let y = row.1 - (row.1 - parent.1).min(6);
    (
        x.clamp(0, (frame.0 - size.0).max(0)),
        y.clamp(0, (frame.1 - size.1).max(0)),
    )
}

/// Is the pointer, over the parent card, on its way into the `child`? A
/// straight line from a row to the far end of its child crosses the rows
/// between, and those must not take the child away.
pub(crate) fn heading_in(from: (f64, f64), to: (f64, f64), parent: Rect, child: Rect) -> bool {
    let toward = if child.0 > parent.0 { 1.0 } else { -1.0 };
    let along = (to.0 - from.0) * toward;
    along > 0.0 && (to.1 - from.1).abs() <= along * 2.0
}

/// Which rows of a long menu the window has room for. The quick actions share
/// one line, so a list starts at the first of them or after the last.
pub(crate) struct Fit<'a> {
    pub shapes: &'a [Shape],
    pub quick: usize,
    pub quick_h: i32,
    pub row_h: i32,
    pub rule_h: i32,
    pub room: i32,
}

impl Fit<'_> {
    /// The height a row adds. The first quick action counts for its line.
    pub fn height(&self, i: usize) -> i32 {
        match self.shapes[i] {
            Shape::Quick if i == 0 => self.quick_h,
            Shape::Quick => 0,
            Shape::Rule => self.rule_h,
            Shape::Row => self.row_h,
        }
    }

    /// The line a list that starts at row `first` starts at.
    pub fn line(&self, first: usize) -> usize {
        match first {
            0 => 0,
            _ => (first + 1).saturating_sub(self.quick.max(1)),
        }
    }

    /// The row a line starts with.
    pub fn at(&self, line: usize) -> usize {
        match line {
            0 => 0,
            _ => line + self.quick.max(1) - 1,
        }
    }

    /// The last row the list may start at and still fill the menu.
    pub fn last(&self) -> usize {
        let mut last = self.shapes.len();
        let mut used = 0;
        while last > 0 && used + self.height(last - 1) <= self.room {
            last -= 1;
            used += self.height(last);
        }
        self.whole(last)
    }

    /// `first`, moved off the middle of the quick actions.
    fn whole(&self, first: usize) -> usize {
        match first {
            0 => 0,
            _ => first.max(self.quick),
        }
    }

    pub fn first(&self, first: usize) -> usize {
        self.whole(first).min(self.last())
    }

    /// How many rows are shown from `first` on, and how high they are.
    pub fn shown(&self, first: usize) -> (usize, i32) {
        let (mut rows, mut used) = (0, 0);
        while first + rows < self.shapes.len() && used + self.height(first + rows) <= self.room {
            used += self.height(first + rows);
            rows += 1;
        }
        (rows, used)
    }

    /// Where the list starts so that `sel` is in it. It moves only as far as
    /// it has to.
    pub fn reveal(&self, first: usize, sel: usize) -> usize {
        let mut first = self.first(first);
        if sel >= self.shapes.len() {
            return first;
        }
        first = first.min(if sel < self.quick { 0 } else { sel });
        while first < self.last() && sel >= first + self.shown(first).0 {
            first = self.at(self.line(first) + 1);
        }
        first
    }
}

/// The icon of a row, from the bundled symbol font; `None` for a row whose
/// text says it all. `worn` is the active tab's colour, which has a check.
pub(crate) fn icon(row: &PaletteRow, worn: Option<u8>) -> Option<char> {
    Some(match row {
        PaletteRow::Builtin(a) => action_icon(*a),
        PaletteRow::Plugin(_) => icons::PLUGIN,
        PaletteRow::Shell(command) => shell_icon(command),
        PaletteRow::Sub(Sub::Shells) => icons::TERMINAL,
        PaletteRow::Sub(Sub::Themes) | PaletteRow::Theme(_) => icons::PALETTE,
        PaletteRow::Sub(Sub::History) => icons::HISTORY,
        PaletteRow::QuickTab(..) | PaletteRow::PinnedTab(_) => icons::TERMINAL,
        PaletteRow::GlobalHit(..)
        | PaletteRow::ProjectHit { .. }
        | PaletteRow::OpenProjectSearch => icons::SEARCH,
        PaletteRow::OpenOutputLines => icons::OUTPUT,
        PaletteRow::OpenNewTerminal => icons::TERMINAL,
        PaletteRow::NewTerminal(step) => match step {
            NewStep::PickShell => icons::TERMINAL,
            NewStep::Shell(command) => shell_icon(command),
            NewStep::PickFolder | NewStep::Folder(_) => icons::FOLDER,
            NewStep::Open(NewPlace::Tab) => action_icon(Action::NewTab),
            NewStep::Open(NewPlace::Beside) => action_icon(Action::SplitH),
            NewStep::Open(NewPlace::Below) => action_icon(Action::SplitV),
            NewStep::Open(NewPlace::Window) => action_icon(Action::NewWindow),
            NewStep::Open(NewPlace::Administrator) => icons::KEY,
        },
        PaletteRow::SaveSettingsAs | PaletteRow::OpenSettingsFrom => icons::SETTINGS,
        PaletteRow::OpenTasks | PaletteRow::Task(_) => icons::LIST,
        PaletteRow::OpenPorts | PaletteRow::Port(_) => icons::SERVER,
        PaletteRow::PortBrowse(_) => icons::LINK,
        PaletteRow::PortStop(_) => icons::CLOSE,
        PaletteRow::ShowPane(_) => icons::TERMINAL,
        PaletteRow::KeepAwake => icons::MONITOR,
        PaletteRow::Sub(Sub::TabColors) => icons::PALETTE,
        PaletteRow::Sub(Sub::Groups) => icons::FOLDER,
        PaletteRow::TabColor(color) if *color == worn => icons::CHECK,
        PaletteRow::CloseTabs(_) => icons::CLOSE,
        PaletteRow::CopyText(_) | PaletteRow::CopyFolder | PaletteRow::CopyOutputLines(_) => {
            icons::COPY
        }
        PaletteRow::InsertCommand(_) => icons::CLAUDE,
        PaletteRow::HistoryCommand(_) => icons::HISTORY,
        PaletteRow::OpenPath(_) => icons::FOLDER,
        PaletteRow::OpenSsh | PaletteRow::SshHost(_) => icons::SERVER,
        PaletteRow::OpenSshIdentity | PaletteRow::SshIdentity(_) => icons::KEY,
        PaletteRow::OpenTelnet => icons::TELNET,
        PaletteRow::OpenSnippets | PaletteRow::Snippet(_) => icons::SNIPPET,
        PaletteRow::OpenPasteHistory | PaletteRow::PasteHistoryEntry(_) => icons::PASTE,
        PaletteRow::OpenPasteTransform | PaletteRow::PasteTransform(_) => icons::TRANSFORM,
        PaletteRow::OpenLayouts | PaletteRow::LayoutApply(_) => icons::LAYOUT,
        PaletteRow::OpenSessionFile => icons::GO,
        PaletteRow::MoreCommands => icons::LIST,
        PaletteRow::ShowGroup(_) | PaletteRow::MoveToGroup(_) => icons::FOLDER,
        PaletteRow::OpenRenameGroup | PaletteRow::RenameGroup(_) => icons::RENAME,
        PaletteRow::SpellToggle | PaletteRow::SpellLearn(_) => icons::SPELL,
        _ => return None,
    })
}

/// The side panel's button in the tab bar, and its row in a menu.
pub(crate) const SIDEBAR: char = icons::SIDEBAR;

fn action_icon(a: Action) -> char {
    match a {
        Action::NewTab => icons::PLUS,
        Action::ClosePane => icons::CLOSE,
        Action::Search => icons::SEARCH,
        Action::SearchRegex => icons::REGEX,
        Action::GlobalSearch => icons::SEARCH_ALL,
        Action::ExportHistory | Action::ExportHistoryTimed => icons::EXPORT,
        Action::LogOutput => icons::FILE,
        Action::Settings => icons::SETTINGS,
        Action::Copy | Action::CopyClean => icons::COPY,
        Action::SelectAll => icons::SELECT,
        Action::Paste => icons::PASTE,
        Action::SplitH => icons::SPLIT_BESIDE,
        Action::SplitV => icons::SPLIT_BELOW,
        Action::Cockpit => icons::OVERVIEW,
        Action::PromptPrev => icons::UP,
        Action::PromptNext => icons::DOWN,
        Action::ClaudeToggle => icons::CLAUDE,
        Action::BidiToggle => icons::TEXT_DIR,
        Action::ResetKeyboard | Action::ResetTerminal => icons::RESET,
        Action::RenameTab => icons::RENAME,
        Action::Broadcast => icons::BROADCAST,
        Action::ZoomPane | Action::Fullscreen => icons::ZOOM,
        Action::ArrangePanes => icons::LAYOUT,
        Action::CopyLastOutput => icons::OUTPUT,
        Action::PauseOutput => icons::PAUSE,
        Action::QuickOpen => icons::GO,
        Action::NewGroup => icons::NEW_GROUP,
        Action::NextGroup | Action::PrevGroup => icons::FOLDER,
        Action::CopyMode => icons::COPY_MODE,
        Action::ClearScrollback => icons::CLEAR,
        Action::NewWindow => icons::WINDOW,
        Action::DuplicateTab => icons::DUPLICATE,
        Action::ReopenTab => icons::HISTORY,
        Action::MoveTabBack => icons::LEFT,
        Action::MoveTabForward => icons::RIGHT,
        Action::HintJump => icons::LINK,
        Action::SidePanel | Action::FocusSidePanel => SIDEBAR,
        Action::Changes => icons::CHANGES,
        Action::Compose => icons::RENAME,
        Action::PromptStyle => icons::PALETTE,
    }
}

/// `command` is a shell's command line, or the name of a user's profile.
fn shell_icon(command: &str) -> char {
    let c = command.to_lowercase();
    if c.contains(" exec -it ") {
        // a shell inside a container
        icons::SERVER
    } else if c.contains("powershell") || c.contains("pwsh") {
        icons::POWERSHELL
    } else if c.contains("wsl") {
        icons::LINUX
    } else if c.contains("bash") {
        icons::BASH
    } else if c.contains("cmd") {
        icons::CMD
    } else {
        icons::TERMINAL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quick_line_is_one_row_for_up_and_down_and_a_row_of_buttons_across() {
        use Shape::{Quick, Row, Rule};
        let shapes = [Quick, Quick, Quick, Rule, Row];
        assert_eq!(quick_line(&shapes, 1, 1), (3, 2));
        assert_eq!(quick_line(&shapes, 1, -1), (3, 0));
        assert_eq!(quick_line(&shapes, 4, -1), (3, 4));
        assert_eq!(along_quick(&shapes, 0, true), Some(1));
        assert_eq!(along_quick(&shapes, 2, true), Some(2));
        assert_eq!(along_quick(&shapes, 0, false), Some(0));
        assert_eq!(along_quick(&shapes, 4, true), None);
        // only the head of the list, and only where the menu asks for it
        let action = |a| (PaletteRow::Builtin(a), String::new());
        let rows = [Action::Copy, Action::NewTab, Action::Paste].map(action);
        assert_eq!(super::shapes(&rows, true), [Quick, Row, Row]);
        assert_eq!(super::shapes(&rows, false), [Row, Row, Row]);
    }

    #[test]
    fn a_child_opens_on_the_reading_side_and_flips_without_room() {
        let (row, size, frame) = ((106, 140, 188, 30), (150, 300), (1000, 600));
        let parent = |x| (x, 100, 200, 400);
        assert_eq!(beside(parent(400), row, size, frame, false), (599, 134));
        assert_eq!(beside(parent(400), row, size, frame, true), (251, 134));
        assert_eq!(beside(parent(800), row, size, frame, false).0, 651);
        assert_eq!(beside(parent(0), row, size, frame, true).0, 199);
        // never past the bottom, and never off a frame too small for both
        let low = (106, 480, 188, 30);
        assert_eq!(beside(parent(400), low, size, frame, false).1, 300);
        for rtl in [false, true] {
            let (x, y) = beside((10, 0, 200, 100), row, size, (220, 90), rtl);
            assert!((0..=70).contains(&x) && y == 0, "{x} {y}");
        }
    }

    #[test]
    fn the_child_stays_while_the_pointer_travels_to_it() {
        let (parent, right, left) = ((400, 0, 200, 400), (599, 0, 150, 300), (251, 0, 150, 300));
        assert!(heading_in((450.0, 50.0), (458.0, 60.0), parent, right));
        assert!(!heading_in((450.0, 50.0), (458.0, 60.0), parent, left));
        assert!(heading_in((450.0, 50.0), (442.0, 60.0), parent, left));
        // straight down the list is a new choice
        assert!(!heading_in((450.0, 50.0), (451.0, 60.0), parent, right));
    }

    #[test]
    fn a_long_menu_moves_only_as_far_as_the_selection_needs() {
        let shapes = [Shape::Row; 20];
        let mut fit = Fit {
            shapes: &shapes,
            quick: 0,
            quick_h: 0,
            row_h: 10,
            rule_h: 4,
            room: 50,
        };
        assert_eq!(fit.reveal(0, 4), 0);
        assert_eq!(fit.reveal(0, 5), 1);
        assert_eq!(fit.reveal(8, 9), 8, "in view: nothing moves");
        assert_eq!(fit.reveal(8, 3), 3);
        assert_eq!(fit.reveal(3, usize::MAX), 3, "nothing chosen");
        assert_eq!(fit.reveal(18, 19), 15);
        fit.shapes = &shapes[..3];
        assert_eq!(fit.reveal(4, 2), 0, "everything fits");
        // the quick actions are one line: no list starts between them
        let mut mixed = vec![Shape::Quick; 4];
        mixed.extend([Shape::Row; 6]);
        (fit.shapes, fit.quick, fit.quick_h) = (&mixed, 4, 30);
        assert_eq!((fit.first(1), fit.first(0)), (4, 0));
        assert_eq!((fit.line(4), fit.line(5), fit.at(2)), (1, 2, 5));
        assert_eq!(fit.reveal(0, 9), 5);
        assert_eq!(fit.reveal(5, 2), 0);
    }
}

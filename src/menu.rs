//! Menus that open menus: which ones there are, where a child card goes, when
//! the pointer is on its way into it, and the icon each row wears.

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

/// The first row a menu of `count` shows, `shown` at a time, so that `sel` is
/// among them. It moves only as far as it has to.
pub(crate) fn first_in_view(first: usize, sel: usize, shown: usize, count: usize) -> usize {
    let last = count.saturating_sub(shown);
    if sel >= count {
        return first.min(last);
    }
    first.clamp((sel + 1).saturating_sub(shown), sel).min(last)
}

/// The icon of a row, from the bundled symbol font; `None` for a row whose
/// text says it all. `worn` is the active tab's colour, which has a check.
pub(crate) fn icon(row: &PaletteRow, worn: Option<u8>) -> Option<char> {
    Some(match row {
        PaletteRow::Builtin(a) => action_icon(*a),
        PaletteRow::Plugin(_) => '\u{eae6}',
        PaletteRow::Shell(command) => shell_icon(command),
        PaletteRow::Sub(Sub::Shells) => '\u{ea85}',
        PaletteRow::Sub(Sub::Themes) | PaletteRow::Theme(_) => '\u{eac6}',
        PaletteRow::Sub(Sub::History) => '\u{ea82}',
        PaletteRow::QuickTab(..) | PaletteRow::PinnedTab(_) => '\u{ea85}',
        PaletteRow::GlobalHit(..)
        | PaletteRow::ProjectHit { .. }
        | PaletteRow::OpenProjectSearch => '\u{ea6d}',
        PaletteRow::Sub(Sub::TabColors) => '\u{eb5c}',
        PaletteRow::Sub(Sub::Groups) => '\u{ea83}',
        PaletteRow::TabColor(color) if *color == worn => '\u{eab2}',
        PaletteRow::CloseTabs(_) => '\u{ea76}',
        PaletteRow::CopyText(_) | PaletteRow::CopyFolder => '\u{ebcc}',
        PaletteRow::InsertCommand(_) => '\u{ec10}',
        PaletteRow::HistoryCommand(_) => '\u{ea82}',
        PaletteRow::OpenPath(_) => '\u{ea83}',
        PaletteRow::OpenSsh | PaletteRow::SshHost(_) => '\u{eb3a}',
        PaletteRow::OpenSshIdentity | PaletteRow::SshIdentity(_) => '\u{eb11}',
        PaletteRow::OpenTelnet => '\u{eb01}',
        PaletteRow::OpenSnippets | PaletteRow::Snippet(_) => '\u{eb66}',
        PaletteRow::OpenPasteHistory | PaletteRow::PasteHistoryEntry(_) => '\u{eac0}',
        PaletteRow::OpenPasteTransform | PaletteRow::PasteTransform(_) => '\u{eb64}',
        PaletteRow::OpenLayouts | PaletteRow::LayoutApply(_) => '\u{ebeb}',
        PaletteRow::OpenSessionFile => '\u{ea94}',
        PaletteRow::MoreCommands => '\u{eb17}',
        PaletteRow::ShowGroup(_) | PaletteRow::MoveToGroup(_) => '\u{ea83}',
        PaletteRow::OpenRenameGroup | PaletteRow::RenameGroup(_) => '\u{ea73}',
        PaletteRow::SpellToggle | PaletteRow::SpellLearn(_) => '\u{eaa4}',
        _ => return None,
    })
}

/// The side panel's button in the tab bar, and its row in a menu.
pub(crate) const SIDEBAR: char = '\u{ebf3}';

fn action_icon(a: Action) -> char {
    match a {
        Action::NewTab => '\u{ea60}',
        Action::ClosePane => '\u{ea76}',
        Action::Search => '\u{ea6d}',
        Action::SearchRegex => '\u{eb38}',
        Action::GlobalSearch => '\u{ec0d}',
        Action::ExportHistory | Action::ExportHistoryTimed => '\u{ebac}',
        Action::LogOutput => '\u{eba7}',
        Action::Settings => '\u{eaf8}',
        Action::Copy | Action::CopyClean => '\u{ebcc}',
        Action::SelectAll => '\u{eb7e}',
        Action::Paste => '\u{eac0}',
        Action::SplitH => '\u{eb56}',
        Action::SplitV => '\u{eb57}',
        Action::Cockpit => '\u{eacd}',
        Action::PromptPrev => '\u{eaa1}',
        Action::PromptNext => '\u{ea9a}',
        Action::ClaudeToggle => '\u{ec10}',
        Action::BidiToggle => '\u{eb69}',
        Action::ResetKeyboard | Action::ResetTerminal => '\u{eb37}',
        Action::RenameTab => '\u{ea73}',
        Action::Broadcast => '\u{eaad}',
        Action::ZoomPane | Action::Fullscreen => '\u{eb4c}',
        Action::ArrangePanes => '\u{ebeb}',
        Action::CopyLastOutput => '\u{eb9d}',
        Action::PauseOutput => '\u{ead1}',
        Action::QuickOpen => '\u{ea94}',
        Action::NewGroup => '\u{ea80}',
        Action::NextGroup | Action::PrevGroup => '\u{ea83}',
        Action::CopyMode => '\u{ea70}',
        Action::ClearScrollback => '\u{eabf}',
        Action::NewWindow => '\u{eb23}',
        Action::DuplicateTab => '\u{eaf0}',
        Action::ReopenTab => '\u{eae2}',
        Action::MoveTabBack => '\u{ea9b}',
        Action::MoveTabForward => '\u{ea9c}',
        Action::HintJump => '\u{eb15}',
        Action::SidePanel | Action::FocusSidePanel => SIDEBAR,
        Action::PromptStyle => '\u{eb5c}',
    }
}

/// `command` is a shell's command line, or the name of a user's profile.
fn shell_icon(command: &str) -> char {
    let c = command.to_lowercase();
    if c.contains("powershell") || c.contains("pwsh") {
        '\u{ebc7}'
    } else if c.contains("wsl") {
        '\u{ebc6}'
    } else if c.contains("bash") {
        '\u{ebca}'
    } else if c.contains("cmd") {
        '\u{ebc4}'
    } else {
        '\u{ea85}'
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(first_in_view(0, 4, 5, 20), 0);
        assert_eq!(first_in_view(0, 5, 5, 20), 1);
        assert_eq!(first_in_view(8, 9, 5, 20), 8, "in view: nothing moves");
        assert_eq!(first_in_view(8, 3, 5, 20), 3);
        assert_eq!(first_in_view(3, usize::MAX, 5, 20), 3, "nothing chosen");
        assert_eq!(first_in_view(18, 19, 5, 20), 15);
        assert_eq!(first_in_view(4, 2, 9, 3), 0, "everything fits");
    }
}

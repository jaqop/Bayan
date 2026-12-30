//! The settings card: the pages in a column where reading starts, and the
//! rows of the open page beside it in groups, each with its control at the far
//! edge. What a row is called, which page it is on and what kind of control it
//! has stand in one table here. [`Renderer::settings_layout`] places them,
//! drawing and clicking both go by that layout, and `main.rs` only says what a
//! row's value is and what changing it does.

use super::*;
use crate::icons;
use crate::lang::{lead_x, pick, rtl, tr, trail_x, Lang};
use crate::skin::Rgb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    SystemTheme,
    Theme,
    Opacity,
    Padding,
    Font,
    FontSize,
    ArabicFont,
    LineHeight,
    BoldWeight,
    BoldBright,
    Contrast,
    Ligatures,
    Digits,
    Cursor,
    CursorColor,
    CursorThickness,
    CursorBlink,
    CursorTrail,
    CursorUnfocused,
    NewTab,
    TabTitle,
    HideBar,
    DimPanes,
    PaneBorder,
    FocusMouse,
    CopySelect,
    CopyTrim,
    MiddlePaste,
    PasteWarn,
    WheelSpeed,
    AltScroll,
    Scrollback,
    HideMouse,
    OnClose,
    ConfirmClose,
    Bell,
    Notify,
    Shell,
    StartDir,
    StartMode,
    StartCols,
    StartRows,
    Topmost,
    Fast,
}

/// The pages in order, each in groups of rows that belong together.
const PAGES: [&[&[Row]]; 7] = {
    use Row::*;
    [
        &[&[SystemTheme, Opacity, Padding], &[Theme]],
        &[
            &[Font, FontSize, ArabicFont],
            &[LineHeight, BoldWeight, BoldBright, Contrast],
            &[Ligatures, Digits],
        ],
        &[
            &[Cursor, CursorColor, CursorThickness],
            &[CursorBlink, CursorTrail, CursorUnfocused],
        ],
        &[
            &[NewTab, TabTitle, HideBar],
            &[DimPanes, PaneBorder, FocusMouse],
        ],
        &[
            &[CopySelect, CopyTrim, MiddlePaste, PasteWarn],
            &[WheelSpeed, AltScroll, Scrollback, HideMouse],
            &[OnClose, ConfirmClose],
        ],
        &[&[Bell, Notify]],
        &[
            &[Shell, StartDir],
            &[StartMode, StartCols, StartRows, Topmost],
            &[Fast],
        ],
    ]
};

<<<<<<< HEAD
=======
/// The size of a row's note against its name.
const NOTE: f32 = 0.86;

>>>>>>> next
pub const PAGE_COUNT: usize = PAGES.len();

/// What a screen reader says the keyboard is on: a row with its value, a page,
/// or another part of the card.
pub fn spoken(spot: Spot, value: impl Fn(Row) -> Value) -> String {
    let (row, part) = match spot {
        Spot::Part(row, part) => (row, part),
        Spot::Page(page) => return page_label(page).to_string(),
        Spot::Search => return tr("بحث", "Search").to_string(),
        Spot::Shortcuts => return tr("الاختصارات", "Shortcuts").to_string(),
        Spot::Language => return crate::lang::get().native_name().to_string(),
        Spot::Outside | Spot::Card | Spot::Close => return String::new(),
    };
    let now = match value(row) {
        Value::Text(text) => text,
        Value::On(true) => "✓".to_string(),
        Value::On(false) => tr("إيقاف", "off").to_string(),
        // the keyboard walks the themes before it picks one
        Value::Pick(chosen) if row == Row::Theme => {
            let theme = super::gallery().into_iter().nth(part);
            let name = theme.map_or("", |t| t.label());
            let mark = if chosen == Some(part) { " ✓" } else { "" };
            format!("{name}{mark}")
        }
        Value::Pick(None) => String::new(),
        Value::Pick(Some(i)) => row.segments().get(i).map_or("", |s| s).to_string(),
    };
<<<<<<< HEAD
    format!("{}: {now}", row.label())
=======
    match row.note_in(crate::lang::get()) {
        Some(note) => format!("{}: {now}. {note}", row.label()),
        None => format!("{}: {now}", row.label()),
    }
>>>>>>> next
}

fn page_label(page: usize) -> &'static str {
    match page {
        0 => tr("المظهر", "Appearance"),
        1 => tr("الخطّ", "Font"),
        2 => tr("المؤشّر", "Cursor"),
        3 => tr("التبويبات", "Tabs"),
        4 => tr("السلوك", "Behavior"),
        5 => tr("الإشعارات", "Notifications"),
        _ => tr("النظام", "System"),
    }
}

const PAGE_ICONS: [char; PAGE_COUNT] = [
    icons::PALETTE,
    icons::TYPE,
    icons::CURSOR,
    icons::TABS,
    icons::MOUSE,
    icons::BELL,
    icons::MONITOR,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// A picture of each theme.
    Tiles,
    /// Every option in view, one of them chosen.
    Segments(usize),
    /// Less, the value, more.
    Stepper,
    Toggle,
    /// The value, opening a list.
    Choice,
}

/// What a row shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    On(bool),
    Pick(Option<usize>),
}

impl Row {
    /// Every row, in the order the pages show them.
    pub fn all() -> impl Iterator<Item = Row> {
        PAGES
            .iter()
            .flat_map(|p| p.iter())
            .flat_map(|g| g.iter())
            .copied()
    }

    pub fn control(self) -> Control {
        use Row::*;
        match self {
            Theme => Control::Tiles,
            NewTab | CursorUnfocused => Control::Segments(2),
            SystemTheme | Digits | Cursor | TabTitle | OnClose | Bell | StartMode => {
                Control::Segments(3)
            }
            Opacity | Padding | FontSize | LineHeight | BoldWeight | Contrast | CursorThickness
            | DimPanes | PaneBorder | PasteWarn | WheelSpeed | Scrollback | StartCols
            | StartRows => Control::Stepper,
            Font | ArabicFont | CursorColor | Shell | StartDir => Control::Choice,
            BoldBright | Ligatures | CursorBlink | CursorTrail | HideBar | FocusMouse
            | CopySelect | CopyTrim | MiddlePaste | AltScroll | HideMouse | ConfirmClose
            | Notify | Topmost | Fast => Control::Toggle,
        }
    }

    /// The names of a row's segments. The cursor's three are drawn, not named.
    fn segments(self) -> [&'static str; 3] {
        match self {
            Row::SystemTheme => crate::theme::APPEARANCE_SEGMENTS.map(|mode| mode.label()),
            Row::NewTab => [tr("النهاية", "End"), tr("بعد الحالي", "After current"), ""],
            Row::CursorUnfocused => [tr("بلا", "None"), tr("مفرّغ", "Hollow"), ""],
            Row::Digits => [
                tr("بلا", "None"),
                tr("عربي", "Arabic"),
                tr("سياق", "Context"),
            ],
            Row::TabTitle => [
                tr("مجلد", "Folder"),
                tr("أمر", "Command"),
                tr("صدفة", "Shell"),
            ],
            Row::OnClose => [
                tr("اسألني", "Ask"),
                tr("إبقاؤها تعمل", "Keep running"),
                tr("إيقافها", "Stop"),
            ],
            Row::Bell => [
                tr("صامت", "Silent"),
                tr("صوت", "Sound"),
                tr("تنبيه", "Alert"),
            ],
            Row::StartMode => [
                tr("عادي", "Normal"),
                tr("مكبّر", "Maximized"),
                tr("ملء الشاشة", "Fullscreen"),
            ],
            _ => [""; 3],
        }
    }

    /// The one name of a row: drawn beside its control and searched, in every
    /// language.
    pub fn label_in(self, lang: Lang) -> &'static str {
        use Row::*;
        match self {
<<<<<<< HEAD
            Theme => pick(lang, "المظهر", "Theme"),
=======
            Theme => pick(lang, "السمة", "Theme"),
>>>>>>> next
            SystemTheme => pick(lang, "سمة النظام", "System theme"),
            Font => pick(lang, "الخطّ", "Font"),
            FontSize => pick(lang, "حجم الخطّ", "Font size"),
            ArabicFont => pick(lang, "خط العربية", "Arabic font"),
            Cursor => pick(lang, "المؤشّر", "Cursor"),
            CursorBlink => pick(lang, "وميض المؤشّر", "Cursor blink"),
            CursorTrail => pick(lang, "أثر المؤشّر", "Cursor trail"),
            Scrollback => pick(
                lang,
                "سجلّ التمرير (التبويبات الجديدة)",
                "Scrollback (new tabs)",
            ),
            Padding => pick(lang, "الحواشي", "Padding"),
            Opacity => pick(lang, "شفافية النافذة", "Window opacity"),
            CopySelect => pick(lang, "النسخ عند التحديد", "Copy on select"),
            Ligatures => pick(lang, "الأربطة", "Ligatures"),
            Bell => pick(lang, "الجرس", "Bell"),
            Notify => pick(
                lang,
                "إشعار عند اكتمال الأوامر",
                "Notify when commands finish",
            ),
            Shell => pick(lang, "الصدفة (التبويبات الجديدة)", "Shell (new tabs)"),
            HideBar => pick(
                lang,
                "إخفاء الشريط مع تبويب واحد",
                "Hide the bar with one tab",
            ),
            ConfirmClose => pick(
                lang,
                "تأكيد الإغلاق أثناء أمر جارٍ",
                "Confirm close while a command runs",
            ),
            OnClose => pick(lang, "عند إغلاق النافذة", "When the window closes"),
            WheelSpeed => pick(lang, "سرعة التمرير", "Scroll speed"),
            CopyTrim => pick(
                lang,
                "تشذيب المسافات عند النسخ",
                "Trim trailing space on copy",
            ),
            PasteWarn => pick(lang, "حدّ تحذير اللصق الكبير", "Large-paste warn limit"),
            NewTab => pick(lang, "موضع التبويب الجديد", "New tab position"),
            StartMode => pick(lang, "وضع بدء التشغيل", "Startup mode"),
            Topmost => pick(lang, "دائمًا في المقدّمة", "Always on top"),
            DimPanes => pick(lang, "تعتيم اللوحات غير النشطة", "Dim inactive panes"),
            CursorThickness => pick(lang, "سماكة المؤشّر", "Cursor thickness"),
            CursorColor => pick(lang, "لون المؤشّر", "Cursor color"),
            CursorUnfocused => pick(lang, "مؤشّر اللوحة غير النشطة", "Unfocused cursor"),
            PaneBorder => pick(lang, "سماكة حدود اللوحات", "Pane border thickness"),
            StartDir => pick(lang, "دليل بدء التشغيل", "Startup directory"),
            MiddlePaste => pick(lang, "لصق بالزر الأوسط", "Middle-click paste"),
            HideMouse => pick(
                lang,
                "إخفاء المؤشر أثناء الكتابة",
                "Hide mouse while typing",
            ),
            BoldBright => pick(lang, "العريض بألوان ساطعة", "Bold as bright"),
            Contrast => pick(lang, "حدّ التباين الأدنى", "Minimum contrast"),
            AltScroll => pick(lang, "تمرير الشاشة البديلة", "Alt-screen scroll"),
            FocusMouse => pick(lang, "التركيز يتبع الفأرة", "Focus follows mouse"),
            StartCols => pick(lang, "أعمدة بدء التشغيل", "Startup columns"),
            StartRows => pick(lang, "صفوف بدء التشغيل", "Startup rows"),
            TabTitle => pick(lang, "عنوان التبويب", "Tab title"),
            LineHeight => pick(lang, "ارتفاع السطر", "Line height"),
            BoldWeight => pick(lang, "وزن الخط العريض", "Bold weight"),
            Digits => pick(lang, "تشكيل الأرقام", "Digit shaping"),
            Fast => pick(lang, "كتابة أسرع، ذاكرة أكثر", "Faster typing, more memory"),
        }
    }

<<<<<<< HEAD
=======
    /// A line under the name, for a row whose name does not say what it does.
    /// An example needs no translation. Its marks keep a pair of signs from
    /// being turned round inside a right-to-left line.
    fn note_in(self, lang: Lang) -> Option<&'static str> {
        Some(match self {
            Row::Ligatures => "\u{200e}->  =>  !=  >=\u{200e}",
            Row::Digits => "123 · ١٢٣",
            Row::Contrast => pick(
                lang,
                "يعمل في وضع التباين العالي في Windows فقط",
                "Used only in the high-contrast mode of Windows",
            ),
            Row::AltScroll => pick(
                lang,
                "في برامج ملء الشاشة لا تعود العجلة تعمل كمفاتيح الأسهم",
                "In full-screen programs the wheel stops acting as arrow keys",
            ),
            Row::PasteWarn => pick(
                lang,
                "يسأل قبل لصق عدد أكبر من هذا من الأحرف",
                "Asks before pasting more characters than this",
            ),
            Row::FocusMouse => pick(
                lang,
                "تنتقل لوحة المفاتيح إلى اللوحة التي تحت مؤشّر الفأرة",
                "The keyboard goes to the pane under the pointer",
            ),
            Row::OnClose => pick(
                lang,
                "ما يحدث للبرامج التي تعمل فيها",
                "What happens to the programs running in it",
            ),
            Row::Scrollback => pick(
                lang,
                "أسطر المخرجات القديمة التي يحتفظ بها كلّ تبويب",
                "Lines of old output that each tab keeps",
            ),
            _ => return None,
        })
    }

>>>>>>> next
    fn label(self) -> &'static str {
        self.label_in(crate::lang::get())
    }
}

/// A place on the card: what the pointer is over and what the keyboard is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Outside,
    /// The card, where nothing can be pressed.
    Card,
    Close,
    Search,
    Page(usize),
    Shortcuts,
    Language,
    /// A part of a row's control: a segment, a tile, less (0) or more (1).
    Part(Row, usize),
}

/// Everything the card shows.
pub struct View<'a> {
    pub value: &'a dyn Fn(Row) -> Value,
    pub query: &'a str,
    pub focus: Option<Spot>,
    pub hover: Option<Spot>,
    pub menu: Option<MenuView<'a>>,
}

/// The open list of a choice.
pub struct MenuView<'a> {
    pub kind: u8,
    pub query: &'a str,
    pub sel: usize,
    /// The choice in force.
    pub current: Option<usize>,
    pub scroll: usize,
    pub items: &'a [String],
}

pub struct MenuBox {
    pub card: Rect,
    pub search: Rect,
    pub rows: Vec<Rect>,
    /// index of `rows[0]` within the filtered items
    pub first: usize,
}

/// A row in its place. The rects are where they are drawn; what hangs out of
/// [`Layout::view`] is cut off there.
pub struct Line {
    pub row: Row,
    pub area: Rect,
    pub label: Rect,
<<<<<<< HEAD
=======
    /// The lines that say what the row does, under its name.
    pub note: Vec<(Rect, &'static str)>,
>>>>>>> next
    /// The whole control.
    pub control: Rect,
    pub parts: Vec<Rect>,
}

pub struct Layout {
    pub card: Rect,
    /// The column of pages, and whether only its icons fit.
    pub nav: Rect,
    pub compact: bool,
    pub search: Rect,
    pub pages: Vec<Rect>,
    pub shortcuts: Rect,
    pub language: Rect,
    pub title: Rect,
    pub close: Rect,
    /// The part of the card that scrolls.
    pub view: Rect,
    /// Names over the groups, when a search shows rows of several pages.
    pub heads: Vec<(Rect, usize)>,
    pub groups: Vec<Rect>,
    pub lines: Vec<Line>,
}

impl Layout {
    pub fn hit(&self, x: f64, y: f64) -> Spot {
        let on = |r: Rect| rect_hit(r, x, y);
        if !on(self.card) {
            return Spot::Outside;
        }
        if let Some(i) = self.pages.iter().position(|&r| on(r)) {
            return Spot::Page(i);
        }
        for (rect, spot) in [
            (self.close, Spot::Close),
            (self.search, Spot::Search),
            (self.shortcuts, Spot::Shortcuts),
            (self.language, Spot::Language),
        ] {
            if on(rect) {
                return spot;
            }
        }
        if !on(self.view) {
            return Spot::Card;
        }
        for line in &self.lines {
            if let Some(i) = line.parts.iter().position(|&r| on(r)) {
                return Spot::Part(line.row, i);
            }
            // a switch is small: its name turns it too
            if line.row.control() == Control::Toggle && on(line.area) {
                return Spot::Part(line.row, 0);
            }
        }
        Spot::Card
    }

    /// What an item of the column of pages is called, for its tooltip.
    pub fn nav_label(&self, spot: Spot) -> Option<(Rect, String)> {
        let (rect, text) = match spot {
            Spot::Page(i) => (*self.pages.get(i)?, page_label(i)),
            Spot::Shortcuts => (self.shortcuts, tr("الاختصارات", "Shortcuts")),
            Spot::Language => (self.language, crate::lang::get().native_name()),
            _ => return None,
        };
        Some((rect, text.to_string()))
    }

    pub fn line(&self, row: Row) -> Option<&Line> {
        self.lines.iter().find(|l| l.row == row)
    }

    /// Where Tab goes, in order: the rows, then the column of pages.
    pub fn stops(&self, page: usize) -> Vec<Spot> {
        let mut stops: Vec<Spot> = self.lines.iter().map(|l| Spot::Part(l.row, 0)).collect();
        stops.extend([Spot::Page(page), Spot::Shortcuts, Spot::Language]);
        stops
    }
}

/// The list a press of up or down walks from `focus`: the column of pages, or
/// the rows.
pub fn arrow_stops(lay: &Layout, focus: Option<Spot>) -> Vec<Spot> {
    match focus {
        Some(Spot::Page(_) | Spot::Shortcuts | Spot::Language) => (0..PAGE_COUNT)
            .map(Spot::Page)
            .chain([Spot::Shortcuts, Spot::Language])
            .collect(),
        _ => lay.lines.iter().map(|l| Spot::Part(l.row, 0)).collect(),
    }
}

/// The stop after `focus`, or before it. With nothing focused, or something
/// the list does not hold, it starts at the end it walks away from.
pub fn next_stop(stops: &[Spot], focus: Option<Spot>, back: bool) -> Option<Spot> {
    let n = stops.len();
    if n == 0 {
        return None;
    }
    // a row is one stop, whichever part of it was pressed
    let same = |a: Spot, b: Spot| match (a, b) {
        (Spot::Part(a, _), Spot::Part(b, _)) => a == b,
        _ => a == b,
    };
    let at = focus.and_then(|f| stops.iter().position(|&s| same(s, f)));
    let next = match at {
        Some(i) if back => (i + n - 1) % n,
        Some(i) => (i + 1) % n,
        None if back => n - 1,
        None => 0,
    };
    Some(stops[next])
}

/// The part that the left or right arrow presses. `right` is the key, and
/// `onward` whether it points where the language reads. Segments lie in
/// reading order; less and more do not turn round. Tiles are walked by
/// `tile_from` and pressed by Enter.
pub fn arrow_part(
    row: Row,
    value: &Value,
    parts: usize,
    right: bool,
    onward: bool,
) -> Option<usize> {
    match (row.control(), value) {
        (Control::Stepper, _) => Some(usize::from(right)),
        // on is where the row ends
        (Control::Toggle, Value::On(on)) => (*on != onward).then_some(0),
        (Control::Segments(_), Value::Pick(at)) => {
            let to = match at {
                None => Some(0),
                Some(i) if onward => Some(i + 1),
                Some(i) => i.checked_sub(1),
            };
            to.filter(|&i| i < parts)
        }
        _ => None,
    }
}

/// The tile that an arrow goes to from tile `at`, or `None` where the grid
/// ends. `step` is one tile onward or back, or a whole line of them.
pub fn tile_from(line: &Line, at: usize, step: TileStep) -> Option<usize> {
    let top = line.parts.first()?.1;
    let cols = line.parts.iter().take_while(|r| r.1 == top).count();
    let last = line.parts.len() - 1;
    match step {
        TileStep::Onward => Some(at + 1),
        TileStep::Back => at.checked_sub(1),
        TileStep::Up => at.checked_sub(cols),
        // from above a gap in the last line, to its last tile
        TileStep::Down if at / cols < last / cols => Some((at + cols).min(last)),
        TileStep::Down => None,
    }
    .filter(|&i| i <= last)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TileStep {
    Onward,
    Back,
    Up,
    Down,
}

/// The part that Enter presses: segments go round, a stepper has none.
pub fn enter_part(row: Row, value: &Value, parts: usize) -> Option<usize> {
    match (row.control(), value) {
        (Control::Toggle | Control::Choice, _) => Some(0),
        (Control::Segments(_), Value::Pick(at)) => Some(at.map_or(0, |i| (i + 1) % parts.max(1))),
        _ => None,
    }
}

/// The rows to show: those of `page`, or whatever a search finds on any page,
/// by the row's name in any language: someone who types "font" into an Arabic
/// window still finds الخطّ. Each group comes with its page.
fn groups_for(page: usize, query: &str) -> Vec<(usize, Vec<Row>)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let page = page.min(PAGE_COUNT - 1);
        return PAGES[page].iter().map(|g| (page, g.to_vec())).collect();
    }
    let found = |page: &[&[Row]]| -> Vec<Row> {
        page.iter()
            .flat_map(|g| g.iter())
            .copied()
<<<<<<< HEAD
            .filter(|r| crate::lang::any_contains(|lang| r.label_in(lang), &q))
=======
            .filter(|r| {
                crate::lang::any_contains(|lang| r.label_in(lang), &q)
                    || crate::lang::any_contains(|lang| r.note_in(lang).unwrap_or(""), &q)
            })
>>>>>>> next
            .collect()
    };
    (0..PAGE_COUNT)
        .map(|i| (i, found(PAGES[i])))
        .filter(|(_, rows)| !rows.is_empty())
        .collect()
}

/// `rect` mirrored inside `within` for a language read from the right.
fn mirrored(rect: Rect, within: Rect) -> Rect {
    if rtl() {
        (
            2 * within.0 + within.2 - rect.0 - rect.2,
            rect.1,
            rect.2,
            rect.3,
        )
    } else {
        rect
    }
}

fn inset(r: Rect, by: i32) -> Rect {
    (r.0 + by, r.1 + by, r.2 - 2 * by, r.3 - 2 * by)
}

fn overlap(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    let (r, l) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x, y, (r - x).max(0), (l - y).max(0))
}

impl Renderer {
    /// How wide the control of `row` wants to be.
    fn control_width(&mut self, row: Row, ctl_h: i32) -> i32 {
        match row.control() {
            Control::Tiles => i32::MAX,
            Control::Segments(n) if row == Row::Cursor => n as i32 * self.em(44.0),
            Control::Segments(n) => {
                n as i32 * (self.segment_width(&row.segments()[..n]) + self.px(8.0))
            }
            Control::Stepper => {
                let widest: &[&str] = match row {
                    Row::PasteWarn | Row::Scrollback => &[COUNT_WIDEST],
                    _ => &STEPPER_WIDEST,
                };
                2 * ctl_h + self.segment_width(widest).max(self.em(48.0))
            }
            Control::Toggle => self.em(40.0),
            Control::Choice => self.em(230.0),
        }
    }

<<<<<<< HEAD
=======
    /// The note of `row` broken into lines of `width`. Kept, because the
    /// layout is asked for on every move of the pointer.
    fn note_lines(&mut self, row: Row, width: i32) -> Vec<&'static str> {
        let Some(note) = row.note_in(crate::lang::get()) else {
            return Vec::new();
        };
        if let Some(lines) = self.settings_notes.get(&(note, width)) {
            return lines.clone();
        }
        let chrome = self.ui_text;
        self.use_ui_metrics(true);
        let saved = self.apply_panel_fit(NOTE);
        let lines = self.wrap_error_detail(note, width.max(1) as f32);
        self.restore_panel(saved);
        self.use_ui_metrics(chrome);
        if self.settings_notes.len() > 200 {
            self.settings_notes.clear();
        }
        self.settings_notes.insert((note, width), lines.clone());
        lines
    }

>>>>>>> next
    /// Where everything of the card is. The card keeps one size whatever the
    /// page, and a page that does not fit scrolls.
    pub fn settings_layout(&mut self, fw: usize, fh: usize, query: &str) -> Layout {
        let (fw, fh) = (fw as i32, fh as i32);
        let bar = self.tab_bar_h() as i32;
        let gap = self.px(12.0);
        let w = self.em(860.0).min(fw - 2 * gap).max(1);
        let h = self.em(600.0).min(fh - bar - 2 * gap).max(1);
        let card = ((fw - w) / 2, bar + (fh - bar - h) / 2, w, h);

        // the column of pages, laid out left to right and mirrored at the end
        let shortcuts = tr("الاختصارات", "Shortcuts");
        let mut widest = self.segment_width(&[shortcuts, crate::lang::get().native_name()]);
        for page in 0..PAGE_COUNT {
            widest = widest.max(self.segment_width(&[page_label(page)]));
        }
        let full = (widest + self.em(pt::ICON) + self.px(8.0 + 12.0 + 24.0)).max(self.em(190.0));
        let compact = w - full < self.em(360.0);
        let nav_w = if compact { self.em(52.0) } else { full };
        let nav = (card.0, card.1, nav_w, h);
        let count = PAGE_COUNT as i32 + 3;
        // a short window takes the air out of the column before its items
        let tight = h < self.em(32.0) * count + self.px(48.0);
        let edge = self.px(if tight { 4.0 } else { 10.0 });
        let item = (nav.0 + edge, nav_w - 2 * edge);
        let seam = self.px(if tight { 4.0 } else { 14.0 });
        let nav_h = self.em(36.0).min((h - 2 * edge - 2 * seam) / count).max(1);
        let search = (item.0, card.1 + edge, item.1, nav_h);
        let top = search.1 + nav_h + seam;
        let pages: Vec<Rect> = (0..PAGE_COUNT as i32)
            .map(|i| (item.0, top + i * nav_h, item.1, nav_h))
            .collect();
        let language = (item.0, card.1 + h - edge - nav_h, item.1, nav_h);
        let shortcuts = (item.0, language.1 - nav_h, item.1, nav_h);

        let pad = self.px(if compact { 12.0 } else { 24.0 });
        let head_h = self.em(56.0).min(h / 3);
        let left = card.0 + nav_w + pad;
        let inner = (card.0 + w - pad - left).max(1);
        let side = self.em(32.0);
        let close = (
            card.0 + w - self.px(12.0) - side,
            card.1 + (head_h - side) / 2,
            side,
            side,
        );
        let title = (left, card.1, (close.0 - gap - left).max(1), head_h);
        let view = (
            card.0 + nav_w + 1,
            card.1 + head_h,
            w - nav_w - 1,
            (h - head_h - 1).max(1),
        );

        // the rows, from the top of the page; the scroll comes off afterwards
        let line_h = self.ui_cell_h().ceil() as i32;
        let ctl_h = line_h + self.px(10.0);
        let row_h = line_h + self.px(26.0);
        let side_pad = self.px(16.0);
        let room = (inner - 2 * side_pad).max(1);
        let mut y = 0;
        let (mut heads, mut groups, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        let searching = !query.trim().is_empty();
        for (page, rows) in groups_for(self.settings_page, query) {
            if searching {
                heads.push(((left, y, inner, line_h + self.px(8.0)), page));
                y += line_h + self.px(10.0);
            }
            let from = y;
            for row in rows {
                let x = left + side_pad;
                let label_w = self.segment_width(&[row.label()]);
                let want = self.control_width(row, ctl_h);
                // a name and a control too long for one line take two
                let two = want.saturating_add(label_w) > room;
                let cw = want.min(room);
                let label = (x, y, if two { room } else { room - cw }, row_h);
<<<<<<< HEAD
                let (control, parts, high) = if row.control() == Control::Tiles {
                    let space = self.px(12.0);
                    let cols = (room / self.em(126.0)).max(2);
                    let tile_w = (room - space * (cols - 1)) / cols;
                    let tile_h = self.em(62.0) + line_h + self.px(6.0);
=======
                let note_w = if two { room } else { room - cw - self.px(16.0) };
                let note_h = (line_h as f32 * NOTE).ceil() as i32;
                let note: Vec<_> = self
                    .note_lines(row, note_w)
                    .into_iter()
                    .zip(0..)
                    .map(|(text, i)| {
                        let top = y + (row_h + line_h) / 2 + self.px(1.0);
                        ((x, top + i * note_h, note_w, note_h), text)
                    })
                    .collect();
                let row_h = row_h + note.len() as i32 * note_h;
                let (control, parts, high) = if row.control() == Control::Tiles {
                    let space = self.px(12.0);
                    let cols = (room / self.em(170.0)).max(2);
                    let tile_w = (room - space * (cols - 1)) / cols;
                    let tile_h = self.em(84.0) + line_h + self.px(6.0);
>>>>>>> next
                    let top = y + row_h;
                    let n = gallery().len() as i32;
                    let tiles: Vec<Rect> = (0..n)
                        .map(|i| {
                            let (r, c) = (i / cols, i % cols);
                            (
                                x + c * (tile_w + space),
                                top + r * (tile_h + space),
                                tile_w,
                                tile_h,
                            )
                        })
                        .collect();
                    let high = ((n + cols - 1) / cols) * (tile_h + space);
                    ((x, top, room, high), tiles, row_h + high + self.px(4.0))
                } else {
                    let ch = match row.control() {
                        Control::Toggle => self.em(22.0),
                        _ => ctl_h,
                    };
                    let (cx, cy, high) = if two {
                        (x, y + row_h, row_h + ctl_h + self.px(14.0))
                    } else {
                        (x + room - cw, y + (row_h - ch) / 2, row_h)
                    };
                    let control = (cx, cy, cw, ch);
                    let parts = match row.control() {
                        Control::Segments(n) => {
                            let n = n as i32;
                            (0..n)
                                .map(|i| {
                                    let (a, b) = (cw * i / n, cw * (i + 1) / n);
                                    (cx + a, cy, b - a, ch)
                                })
                                .collect()
                        }
                        Control::Stepper => {
                            vec![(cx, cy, ctl_h, ch), (cx + cw - ctl_h, cy, ctl_h, ch)]
                        }
                        _ => vec![control],
                    };
                    (control, parts, high)
                };
                lines.push(Line {
                    row,
                    area: (left, y, inner, high),
                    label,
<<<<<<< HEAD
=======
                    note,
>>>>>>> next
                    control,
                    parts,
                });
                y += high;
            }
            groups.push((left, from, inner, y - from));
            y += self.px(16.0);
        }
        self.settings_scroll_max = (y - view.3).max(0);
        self.settings_scroll = self.settings_scroll.clamp(0, self.settings_scroll_max);
        self.settings_rowh = row_h;
        self.settings_view_h = view.3;

        let dy = view.1 - self.settings_scroll;
        let place = |r: Rect| mirrored((r.0, r.1 + dy, r.2, r.3), card);
        for line in &mut lines {
            line.area = place(line.area);
            line.label = place(line.label);
<<<<<<< HEAD
=======
            for (rect, _) in &mut line.note {
                *rect = place(*rect);
            }
>>>>>>> next
            line.control = place(line.control);
            for part in &mut line.parts {
                *part = place(*part);
            }
            // less is on the left in every language
            if line.row.control() == Control::Stepper {
                line.parts.sort();
            }
        }
        let flip = |r: Rect| mirrored(r, card);
        Layout {
            card,
            nav: flip(nav),
            compact,
            search: flip(search),
            pages: pages.into_iter().map(flip).collect(),
            shortcuts: flip(shortcuts),
            language: flip(language),
            title: flip(title),
            close: flip(close),
            view: flip(view),
            heads: heads.into_iter().map(|(r, p)| (place(r), p)).collect(),
            groups: groups.into_iter().map(place).collect(),
            lines,
        }
    }

    /// Scroll so that `row` is in view.
    pub fn settings_reveal(&mut self, fw: usize, fh: usize, query: &str, row: Row) {
        let lay = self.settings_layout(fw, fh, query);
        if let Some(line) = lay.line(row) {
            self.settings_scroll_to(lay.view, line.area);
        }
    }

    /// The same for one part of a row: the themes are taller than the view.
    pub fn settings_reveal_part(
        &mut self,
        (fw, fh): (usize, usize),
        query: &str,
        row: Row,
        part: usize,
    ) {
        let lay = self.settings_layout(fw, fh, query);
        let part = lay.line(row).and_then(|l| l.parts.get(part));
        if let Some(&(x, y, w, h)) = part {
            // its name is under the picture
            let name = match row.control() {
                Control::Tiles => self.ui_cell_h().ceil() as i32 + self.px(8.0),
                _ => 0,
            };
            self.settings_scroll_to(lay.view, (x, y, w, h + name));
        }
    }

    fn settings_scroll_to(&mut self, view: Rect, area: Rect) {
        let above = view.1 - area.1;
        let below = area.1 + area.3 - (view.1 + view.3);
        if above > 0 {
            self.settings_scroll -= above;
        } else if below > 0 {
            self.settings_scroll += below.min(-above);
        }
    }

    /// Where the list of a choice opens: under `anchor`, over it when there
    /// is no room below, as wide as the control or wider.
    pub fn settings_menu_layout(
        &self,
        fw: usize,
        fh: usize,
        anchor: Rect,
        n_items: usize,
        scroll: usize,
    ) -> MenuBox {
        let (fw, fh) = (fw as i32, fh as i32);
        let pad = self.px(pt::MENU_PAD);
        let row_h = self.ui_cell_h().ceil() as i32 + self.px(12.0);
        let search_h = row_h + self.px(2.0);
        let margin = self.px(8.0);
        let w = anchor.2.max(self.em(280.0)).min(fw - 2 * margin).max(1);
        let first = scroll.min(n_items.saturating_sub(MENU_ROWS));
        let visible = (n_items - first).min(MENU_ROWS);
        let h = pad * 2 + search_h + pad + row_h * visible.max(1) as i32;
        let x = if rtl() {
            anchor.0
        } else {
            anchor.0 + anchor.2 - w
        };
        let x = x.min(fw - margin - w).max(margin);
        let gap = self.px(4.0);
        let below = anchor.1 + anchor.3 + gap;
        let y = if below + h <= fh - margin {
            below
        } else if anchor.1 - gap - h >= margin {
            anchor.1 - gap - h
        } else {
            (fh - margin - h).max(margin)
        };
        let top = y + pad + search_h + pad;
        MenuBox {
            card: (x, y, w, h),
            search: (x + pad, y + pad, w - 2 * pad, search_h),
            rows: (0..visible as i32)
                .map(|i| (x + pad, top + row_h * i, w - 2 * pad, row_h))
                .collect(),
            first,
        }
    }

    /// The control that opens the list `kind`.
    pub fn settings_menu_anchor(lay: &Layout, kind: u8) -> Rect {
        let row = [
            Row::Font,
            Row::ArabicFont,
            Row::Shell,
            Row::CursorColor,
            Row::StartDir,
        ];
        row.get(usize::from(kind))
            .and_then(|&row| lay.line(row))
            .map_or(lay.language, |l| l.control)
    }

    /// Text in the middle of `rect`, narrowed only if it must be.
    fn centered(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        text: &str,
        ink: Rgb,
        style: u8,
    ) {
        let seg = [Seg {
            text: text.into(),
            fg: ink,
            style,
        }];
        let fit = self.squeeze(&seg, (rect.2 - self.px(4.0)).max(1));
        let w = self.measure(&seg, true) * fit;
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        let x = rect.0 as f32 + (rect.2 as f32 - w) / 2.0;
        self.draw_run(&seg, true, out, clip, x.round(), y, fit);
    }

    /// The field of a search: a glass, and what is typed or `hint`.
    pub(super) fn search_field(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        query: &str,
        hint: &str,
        wide: bool,
    ) {
        let r = self.px(pt::SMALL_R);
<<<<<<< HEAD
        self.rounded(out, rect, rect, r, true, c4(self.skin.line, 255));
=======
        self.rounded(out, rect, rect, r, true, c4(self.skin.edge, 255));
>>>>>>> next
        self.rounded(
            out,
            rect,
            inset(rect, 1),
            r - 1,
            true,
            c4(self.skin.sheet, 255),
        );
        let icon = self.em(15.0);
        let room = self.px(9.0);
        let spot = if wide {
            (lead_x(rect.0, rect.2, room, icon), rect.1, icon, rect.3)
        } else {
            rect
        };
        self.draw_icon(out, rect, spot, icons::SEARCH, 15.0, self.skin.dim);
        if !wide {
            return;
        }
        let at = room + icon + self.px(8.0);
        let (text, ink) = if query.is_empty() {
            (hint.to_string(), self.skin.dim)
        } else {
            (query.to_string(), self.skin.text)
        };
<<<<<<< HEAD
        let text = self.guard_label(&text, (rect.2 - at - room) as f32);
=======
        // of a long text the end is shown, where the typing is
        let most = (rect.2 - at - room).max(1) as f32;
        let mut text = text;
        while !query.is_empty() && self.measure(&[Seg::plain(&text, ink)], true) > most {
            let kept: Vec<char> = text.trim_start_matches('…').chars().collect();
            if kept.len() < 2 {
                break;
            }
            let cut = (kept.len() / 8).max(1);
            text = std::iter::once('…')
                .chain(kept[cut..].iter().copied())
                .collect();
        }
        let text = self.guard_label(&text, most);
>>>>>>> next
        let w = self.draw_label(out, rect, rect, at, &text, ink, 0);
        // the caret, where the next letter goes
        let after = if query.is_empty() {
            -self.px(3.0)
        } else {
            w + 1
        };
        let h = self.em(16.0);
        let x = lead_x(rect.0, rect.2, at + after, 1);
        let y = rect.1 + (rect.3 - h) / 2;
        push_rect(
            out,
            rect,
            x,
            y,
            self.px(1.0).max(1),
            h,
            c4(self.skin.accent, 255),
        );
    }

    /// The ring around what the keyboard is on.
    fn focus_ring(&mut self, out: &mut Vec<Vertex>, clip: Rect, rect: Rect, ground: Rgb) {
        let r = self.px(pt::SMALL_R);
        let accent = c4(self.skin.accent, 255);
        self.rounded(out, clip, inset(rect, -4), r + 4, true, accent);
        self.rounded(out, clip, inset(rect, -2), r + 2, true, c4(ground, 255));
    }

    pub fn draw_settings(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize, v: &View) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let skin = self.skin;
        let lay = self.settings_layout(fw, fh, v.query);
        push_rect(out, whole, 0, 0, whole.2, whole.3, c4((0, 0, 0), 110));
        self.card(out, whole, lay.card, c4(skin.card, 255));
        self.settings_nav(out, &lay, v);

        // the page's name, or what is searched for where the field is hidden
        let searching = !v.query.trim().is_empty();
        let title = match searching {
            true if lay.compact => v.query.to_string(),
            true => tr("بحث", "Search").to_string(),
            false => page_label(self.settings_page).to_string(),
        };
        let saved = self.apply_panel_fit(1.35);
        let title = self.guard_label(&title, lay.title.2 as f32);
        self.draw_label(out, whole, lay.title, 0, &title, skin.text, ST_BOLD);
        self.restore_panel(saved);
        if v.hover == Some(Spot::Close) {
            let r = self.px(pt::SMALL_R);
            self.rounded(out, whole, lay.close, r, true, c4(skin.hover, 255));
        }
        self.draw_icon(out, whole, lay.close, icons::CLOSE, pt::ICON, skin.text);

        let clip = lay.view;
        for &(rect, page) in &lay.heads {
            let inset = self.px(4.0);
            self.draw_label(out, clip, rect, inset, page_label(page), skin.dim, ST_BOLD);
        }
        let r = self.card_r();
        for &group in &lay.groups {
            self.rounded(out, clip, group, r, true, c4(skin.line, 255));
            self.rounded(out, clip, inset(group, 1), r - 1, true, c4(skin.frame, 255));
        }
        if lay.lines.is_empty() {
            let text = tr("لا نتائج · Esc إغلاق", "No results · Esc close");
            let rect = (clip.0, clip.1, clip.2, clip.3 / 2);
            self.centered(out, clip, rect, text, skin.dim, 0);
        }
        for line in &lay.lines {
            if overlap(line.area, clip).3 == 0 {
                continue;
            }
            if !lay.groups.iter().any(|g| g.1 == line.area.1) {
                let (x, y, w, _) = line.area;
                let edge = self.px(16.0);
                push_rect(out, clip, x + edge, y, w - 2 * edge, 1, c4(skin.line, 255));
            }
            // a name too long even for a line of its own gets narrower
            let seg = [Seg::plain(line.row.label(), skin.text)];
            let fit = self.squeeze(&seg, line.label.2);
            let w = (self.measure(&seg, true) * fit).ceil() as i32;
            let x = lead_x(line.label.0, line.label.2, 0, w);
            let y = line.label.1 + (line.label.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, true, out, clip, x as f32, y, fit);
<<<<<<< HEAD
=======
            let saved = self.apply_panel_fit(NOTE);
            for &(rect, text) in &line.note {
                let seg = [Seg::plain(text, skin.dim)];
                let w = self.measure(&seg, true).ceil() as i32;
                let x = lead_x(rect.0, rect.2, 0, w);
                self.draw_run(&seg, true, out, clip, x as f32, rect.1, 1.0);
            }
            self.restore_panel(saved);
>>>>>>> next
            self.settings_control(out, clip, line, v);
        }

        self.page_thumb(out, clip, self.settings_scroll, self.settings_scroll_max);
        if let Some(m) = &v.menu {
            self.settings_menu(out, whole, &lay, m);
        }
    }

    /// How far down a page of a card is, at the edge where reading ends.
    pub(super) fn page_thumb(&mut self, out: &mut Vec<Vertex>, clip: Rect, at: i32, most: i32) {
        if most <= 0 {
            return;
        }
        let high = (clip.3 * clip.3 / (clip.3 + most)).max(self.px(24.0));
        let y = clip.1 + (clip.3 - high) * at / most;
        let w = self.px(4.0);
        let x = trail_x(clip.0, clip.2, self.px(4.0), w);
        let ink = c4(self.toggle_off_track(), 255);
        self.rounded(out, clip, (x, y, w, high), w / 2, true, ink);
    }

    fn settings_nav(&mut self, out: &mut Vec<Vertex>, lay: &Layout, v: &View) {
        let skin = self.skin;
        let (x, y, w, h) = lay.nav;
        let seam = if rtl() { x } else { x + w - 1 };
        push_rect(out, lay.card, seam, y, 1, h, c4(skin.line, 255));
        let hint = tr("بحث في الإعدادات…", "Search settings…");
        self.search_field(out, lay.search, v.query, hint, !lay.compact);
        let mut items: Vec<(Rect, char, String, Spot)> = lay
            .pages
            .iter()
            .enumerate()
            .map(|(i, &r)| (r, PAGE_ICONS[i], page_label(i).to_string(), Spot::Page(i)))
            .collect();
        items.push((
            lay.shortcuts,
            icons::KEYBOARD,
            tr("الاختصارات", "Shortcuts").to_string(),
            Spot::Shortcuts,
        ));
        items.push((
            lay.language,
            icons::LANGUAGE,
            crate::lang::get().native_name().to_string(),
            Spot::Language,
        ));
        for (rect, icon, text, spot) in items {
            let on = spot == Spot::Page(self.settings_page) && v.query.trim().is_empty();
            let pill = (rect.0, rect.1 + 1, rect.2, rect.3 - 2);
            let r = self.px(pt::SMALL_R);
            if v.focus == Some(spot) {
                let ring = c4(skin.accent, 255);
                self.rounded(out, lay.card, inset(pill, -2), r + 2, true, ring);
                self.rounded(out, lay.card, pill, r, true, c4(skin.card, 255));
            }
            let ink = if on {
                self.rounded(out, lay.card, pill, r, true, c4(skin.sel, 255));
                skin.sel_text
            } else {
                if v.hover == Some(spot) {
                    self.rounded(out, lay.card, pill, r, true, c4(skin.hover, 255));
                }
                skin.text
            };
            // never taller than its place in a short window
            let size = self.em(pt::ICON).min(rect.3 * 3 / 4);
            let points = pt::ICON * size as f32 / self.em(pt::ICON).max(1) as f32;
            if lay.compact {
                self.draw_icon(out, lay.card, rect, icon, points, ink);
                continue;
            }
            let edge = self.px(10.0);
            let spot = (lead_x(rect.0, rect.2, edge, size), rect.1, size, rect.3);
            let tint = if on && !self.high_contrast {
                skin.accent
            } else {
                ink
            };
            self.draw_icon(out, lay.card, spot, icon, points, tint);
            let at = edge + size + self.px(10.0);
            let text = self.guard_label(&text, (rect.2 - at - self.px(4.0)) as f32);
            self.draw_label(out, lay.card, rect, at, &text, ink, 0);
        }
    }

    fn settings_control(&mut self, out: &mut Vec<Vertex>, clip: Rect, line: &Line, v: &View) {
        let skin = self.skin;
        let row = line.row;
        let value = (v.value)(row);
        let lit = |i: usize| v.hover == Some(Spot::Part(row, i));
        let kind = row.control();
        if matches!(v.focus, Some(Spot::Part(on, _)) if on == row) && kind != Control::Tiles {
            self.focus_ring(out, clip, line.control, skin.frame);
        }
        let r = self.px(pt::SMALL_R);
        match (kind, value) {
            (Control::Tiles, Value::Pick(chosen)) => {
                let focused = match v.focus {
                    Some(Spot::Part(on, i)) if on == row => Some(i),
                    _ => None,
                };
                for (i, (theme, &rect)) in gallery().iter().zip(&line.parts).enumerate() {
                    if focused == Some(i) {
                        // around the picture and its name, wider than the
                        // ring of the theme in use
                        let (near, far) = (self.px(5.0), self.px(5.0) + 2);
                        let r = self.px(pt::SMALL_R);
                        let ring = c4(skin.text, 255);
                        self.rounded(out, clip, inset(rect, -far), r + far, true, ring);
                        let ground = c4(skin.sel, 255);
                        self.rounded(out, clip, inset(rect, -near), r + near, true, ground);
                    }
                    let lit = lit(i) || focused == Some(i);
                    self.theme_tile(out, clip, rect, theme, chosen == Some(i), lit);
                }
            }
            (Control::Segments(_), Value::Pick(chosen)) => {
                self.track(out, clip, line.control);
                let names = row.segments();
                for (i, &rect) in line.parts.iter().enumerate() {
                    let on = chosen == Some(i);
                    let ink = match on {
                        true if self.high_contrast => skin.sel_text,
                        true => skin.on_accent,
                        false if lit(i) => skin.text,
                        false => skin.dim,
                    };
                    if on {
                        let fill = if self.high_contrast {
                            skin.sel
                        } else {
                            skin.accent
                        };
                        let pill = inset(rect, self.px(2.0));
                        self.rounded(out, clip, pill, r - self.px(2.0), true, c4(fill, 255));
                    }
                    if row == Row::Cursor {
                        self.cursor_shape(out, clip, rect, i, ink);
                    } else {
                        self.centered(out, clip, rect, names[i], ink, 0);
                    }
                }
            }
            (Control::Stepper, Value::Text(text)) => {
                self.track(out, clip, line.control);
                for (i, icon) in [icons::MINUS, icons::PLUS].into_iter().enumerate() {
                    let rect = line.parts[i];
                    if lit(i) {
                        let pill = inset(rect, self.px(2.0));
                        let fill = c4(skin.sel, 255);
                        self.rounded(out, clip, pill, r - self.px(2.0), true, fill);
                    }
                    let ink = if lit(i) { skin.sel_text } else { skin.text };
                    self.draw_icon(out, clip, rect, icon, 14.0, ink);
                }
                let (a, b) = (line.parts[0], line.parts[1]);
                let slot = (a.0 + a.2, a.1, b.0 - a.0 - a.2, a.3);
                self.centered(out, clip, slot, &text, skin.text, 0);
            }
            (Control::Toggle, Value::On(on)) => {
                let (x, y, w, h) = line.control;
                let track = if on {
                    skin.accent
                } else {
                    self.toggle_off_track()
                };
                self.rounded(out, clip, line.control, h / 2, true, c4(track, 255));
                let gap = self.px(3.0);
                let d = h - 2 * gap;
                // on is where the row ends, in either direction
                let kx = if on != rtl() {
                    x + w - gap - d
                } else {
                    x + gap
                };
                let knob = if on { skin.on_accent } else { skin.card };
                self.rounded(out, clip, (kx, y + gap, d, d), d / 2, true, c4(knob, 255));
            }
            (Control::Choice, Value::Text(text)) => {
                self.track(out, clip, line.control);
                let rect = line.control;
                if lit(0) {
                    self.rounded(out, clip, inset(rect, 1), r - 1, true, c4(skin.sel, 255));
                }
                let ink = if lit(0) { skin.sel_text } else { skin.text };
                let edge = self.px(10.0);
                let size = self.em(14.0);
                let text = self.guard_label(&text, (rect.2 - 3 * edge - size) as f32);
                self.draw_label(out, clip, rect, edge, &text, ink, 0);
                let spot = (trail_x(rect.0, rect.2, edge, size), rect.1, size, rect.3);
                self.draw_icon(out, clip, spot, icons::CHEVRON_DOWN, 14.0, ink);
            }
            (kind, value) => debug_assert!(false, "{row:?}: {kind:?} cannot show {value:?}"),
        }
    }

    /// The ground a control stands on.
    fn track(&mut self, out: &mut Vec<Vertex>, clip: Rect, rect: Rect) {
        let r = self.px(pt::SMALL_R);
<<<<<<< HEAD
        self.rounded(out, clip, rect, r, true, c4(self.skin.line, 255));
=======
        self.rounded(out, clip, rect, r, true, c4(self.skin.edge, 255));
>>>>>>> next
        self.rounded(
            out,
            clip,
            inset(rect, 1),
            r - 1,
            true,
<<<<<<< HEAD
            c4(self.skin.raise, 255),
=======
            c4(self.skin.sheet, 255),
>>>>>>> next
        );
    }

    fn cursor_shape(&mut self, out: &mut Vec<Vertex>, clip: Rect, rect: Rect, i: usize, ink: Rgb) {
        use crate::config::CursorStyle;
        let (w, h) = (self.em(9.0), self.em(15.0));
        let (x, y) = (rect.0 + (rect.2 - w) / 2, rect.1 + (rect.3 - h) / 2);
        let thin = self.em(2.0).max(1);
        let (x, y, w, h) = match CursorStyle::ALL[i] {
            CursorStyle::Block => (x, y, w, h),
            CursorStyle::Bar => (x + (w - thin) / 2, y, thin, h),
            CursorStyle::Underline => (x, y + h - thin, w, thin),
        };
        push_rect(out, clip, x, y, w, h, c4(ink, 255));
    }

    /// A theme as a small terminal in its own colours, its name under it.
    fn theme_tile(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        theme: &Theme,
        on: bool,
        lit: bool,
    ) {
        let skin = self.skin;
        let name_h = self.cell_h.ceil() as i32 + self.px(6.0);
        let (x, y, w, _) = rect;
        let pic = (x, y, w, rect.3 - name_h);
        let r = self.px(pt::SMALL_R);
        if on {
            self.focus_ring(out, clip, inset(pic, 1), skin.frame);
        }
        let edge = if lit { skin.dim } else { skin.line };
        self.rounded(out, clip, pic, r, true, c4(edge, 255));
        self.rounded(out, clip, inset(pic, 1), r - 1, true, c4(theme.bg, 255));
        // three lines of a session: a prompt and its command, then output
<<<<<<< HEAD
        let (step, thick) = (self.em(13.0), self.em(4.0));
=======
        let (step, thick) = (self.em(16.0), self.em(5.0));
>>>>>>> next
        let left = x + self.em(11.0);
        let unit = (w - self.em(22.0)) as f32 / 100.0;
        let p = &theme.palette;
        let lines: [&[(u8, u8, u8, i32)]; 3] = [
            &[
                (p[2].0, p[2].1, p[2].2, 16),
                (theme.fg.0, theme.fg.1, theme.fg.2, 44),
            ],
            &[
                (p[4].0, p[4].1, p[4].2, 30),
                (p[3].0, p[3].1, p[3].2, 22),
                (p[5].0, p[5].1, p[5].2, 26),
            ],
            &[(p[1].0, p[1].1, p[1].2, 20), (p[6].0, p[6].1, p[6].2, 38)],
        ];
        let top = pic.1 + (pic.3 - 2 * step - thick) / 2;
        for (i, pieces) in lines.into_iter().enumerate() {
            let mut at = left;
            for &(r, g, b, share) in pieces {
                let len = (share as f32 * unit) as i32;
                let bar = (at, top + i as i32 * step, len, thick);
                self.rounded(out, clip, bar, thick / 2, true, c4((r, g, b), 255));
                at += len + self.em(5.0);
            }
        }
        let under = (x, pic.1 + pic.3 + self.px(2.0), w, name_h - self.px(2.0));
        let ink = if on || lit { skin.text } else { skin.dim };
        self.centered(out, clip, under, theme.label(), ink, 0);
    }

    fn settings_menu(&mut self, out: &mut Vec<Vertex>, whole: Rect, lay: &Layout, m: &MenuView) {
        let skin = self.skin;
        let anchor = Self::settings_menu_anchor(lay, m.kind);
        let (fw, fh) = (whole.2 as usize, whole.3 as usize);
        let ml = self.settings_menu_layout(fw, fh, anchor, m.items.len(), m.scroll);
        self.card(out, whole, ml.card, c4(skin.card, 255));
        self.search_field(out, ml.search, m.query, tr("بحث…", "Search…"), true);
        if m.items.is_empty() {
            let (x, y, w, h) = ml.search;
            let rect = (x, y + h + self.px(pt::MENU_PAD), w, h);
            let text = tr("لا نتائج", "No matches");
            self.centered(out, whole, rect, text, skin.dim, 0);
        }
        let long = m.items.len() > MENU_ROWS;
        let edge = self.px(10.0);
        let size = self.em(14.0);
        for (i, &rect) in ml.rows.iter().enumerate() {
            let at = ml.first + i;
            let ink = if at == m.sel {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, whole, rect, r, true, c4(skin.sel, 255));
                skin.sel_text
            } else {
                skin.text
            };
            let room = rect.2 - 3 * edge - size - if long { edge } else { 0 };
            let text = self.guard_label(&m.items[at], room as f32);
            self.draw_label(out, whole, rect, edge, &text, ink, 0);
            if m.current == Some(at) {
                let far = if long { 2 * edge } else { edge };
                let spot = (trail_x(rect.0, rect.2, far, size), rect.1, size, rect.3);
                self.draw_icon(out, whole, spot, icons::CHECK, 14.0, ink);
            }
        }
        if let (true, Some(top), Some(end)) = (long, ml.rows.first(), ml.rows.last()) {
            let high = end.1 + end.3 - top.1;
            let n = m.items.len() as i32;
            let bar_h = (high * MENU_ROWS as i32 / n).max(self.px(16.0));
            let last = (n - MENU_ROWS as i32).max(1);
            let y = top.1 + (high - bar_h) * ml.first as i32 / last;
            let w = self.px(4.0);
            let x = trail_x(ml.card.0, ml.card.2, self.px(4.0), w);
            let ink = c4(self.toggle_off_track(), 255);
            self.rounded(out, whole, (x, y, w, bar_h), w / 2, true, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cache_tests::settings_view;
    use super::*;
    use crate::lang::set;

    fn renderer() -> Renderer {
        Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0)
    }

    fn apart(a: Rect, b: Rect) -> bool {
        let o = overlap(a, b);
        o.2 == 0 || o.3 == 0
    }

    fn middle(r: Rect) -> (f64, f64) {
        (
            f64::from(r.0) + f64::from(r.2) / 2.0,
            f64::from(r.1) + f64::from(r.3) / 2.0,
        )
    }

    #[test]
    fn every_row_is_on_one_page() {
        let rows: Vec<Row> = Row::all().collect();
        for (i, row) in rows.iter().enumerate() {
            assert!(!rows[..i].contains(row), "{row:?} is there twice");
            assert!(!row.label_in(Lang::En).is_empty());
        }
        // `Fast` is the last of the enum: a row left off every page fails
        assert_eq!(rows.len(), Row::Fast as usize + 1);
    }

    /// In every language and on every page: names do not touch their
    /// controls, rows do not touch each other, all of it is inside the card,
    /// and the column of pages holds its names.
    #[test]
    fn rows_have_room_in_every_language() {
        let mut r = renderer();
        for lang in Lang::ALL {
            set(lang);
            for (fw, fh) in [(1280, 800), (620, 480)] {
                for page in 0..PAGE_COUNT {
                    r.settings_page = page;
                    let lay = r.settings_layout(fw, fh, "");
                    let at = format!("{} {page} {fw}x{fh}", lang.id());
                    assert!(lay.lines.windows(2).all(|p| apart(p[0].area, p[1].area)));
                    for l in &lay.lines {
                        assert!(apart(l.label, l.control), "{at}: {:?}", l.row);
<<<<<<< HEAD
=======
                        for &(note, _) in &l.note {
                            assert!(apart(note, l.control), "{at}: {:?}", l.row);
                            assert_eq!(overlap(note, l.area), note, "{at}: {:?}", l.row);
                        }
                        assert!(fw < 1000 || l.note.len() < 4, "{at}: {:?}", l.row);
>>>>>>> next
                        let text = r.segment_width(&[l.row.label()]);
                        // Khmer needs a little narrowing, nothing else does
                        let room = (l.label.2 + 16) as f32 * 1.25;
                        assert!(fw < 1000 || text as f32 <= room, "{at}: {:?}", l.row);
                        for (i, &p) in l.parts.iter().enumerate() {
                            assert_eq!(overlap(p, l.area), p, "{at}: {:?} {i}", l.row);
                            assert!(l.parts[..i].iter().all(|&o| apart(o, p)));
                        }
                    }
                    for (i, &p) in lay.pages.iter().enumerate() {
                        assert_eq!(overlap(p, lay.nav), p, "{at}: page {i}");
                    }
                    assert!(apart(*lay.pages.last().unwrap(), lay.shortcuts), "{at}");
                    assert!(apart(lay.view, lay.nav) && apart(lay.close, lay.title));
                }
            }
        }
        set(Lang::Ar);
    }

    #[test]
    fn a_click_reaches_what_is_drawn_and_nothing_scrolled_away() {
        let mut r = renderer();
        for lang in [Lang::Ar, Lang::En] {
            set(lang);
            for page in 0..PAGE_COUNT {
                r.settings_page = page;
                r.settings_scroll = 0;
                let lay = r.settings_layout(1400, 1000, "");
                for l in &lay.lines {
                    for (i, &p) in l.parts.iter().enumerate() {
                        let (x, y) = middle(p);
                        let want = if rect_hit(lay.view, x, y) {
                            Spot::Part(l.row, i)
                        } else {
                            Spot::Card
                        };
                        if rect_hit(lay.card, x, y) {
                            assert_eq!(lay.hit(x, y), want);
                        }
                    }
                }
                let (x, y) = middle(lay.pages[page]);
                assert_eq!(lay.hit(x, y), Spot::Page(page));
            }
            let lay = r.settings_layout(1400, 1000, "");
            for (rect, spot) in [
                (lay.close, Spot::Close),
                (lay.shortcuts, Spot::Shortcuts),
                (lay.language, Spot::Language),
                (lay.search, Spot::Search),
                (lay.title, Spot::Card),
            ] {
                let (x, y) = middle(rect);
                assert_eq!(lay.hit(x, y), spot);
            }
            assert_eq!(lay.hit(1.0, 1.0), Spot::Outside);
            // the pages are where reading starts, less is always on the left
            assert_eq!(lay.nav.0 > lay.view.0, lang.is_rtl());
            r.settings_page = 1;
            let lay = r.settings_layout(1400, 1000, "");
            let size = &lay.line(Row::FontSize).unwrap().parts;
            assert!(size[0].0 < size[1].0);
        }
        set(Lang::Ar);
    }

    #[test]
    fn a_long_page_scrolls_and_the_keyboard_brings_its_row_into_view() {
        let mut r = renderer();
        r.settings_page = 4;
        let lay = r.settings_layout(900, 420, "");
        assert!(r.settings_scroll_max > 0);
        let last = lay.lines.last().unwrap().row;
        for row in [last, lay.lines[0].row] {
            r.settings_reveal(900, 420, "", row);
            let lay = r.settings_layout(900, 420, "");
            let area = lay.line(row).unwrap().area;
            assert!(area.1 >= lay.view.1 && area.1 + area.3 <= lay.view.1 + lay.view.3);
        }
        r.settings_scroll = i32::MAX;
        r.settings_layout(900, 420, "bell");
        assert_eq!(r.settings_scroll, 0, "a short result has nothing to scroll");
    }

    #[test]
    fn a_search_finds_rows_of_every_page_in_any_language() {
        set(Lang::Ar);
        let mut r = renderer();
        for (query, row) in [
            ("scroll speed", Row::WheelSpeed),
            ("الجرس", Row::Bell),
            ("LINE HEIGHT", Row::LineHeight),
            ("startup directory", Row::StartDir),
        ] {
            let lay = r.settings_layout(1400, 900, query);
            assert!(lay.line(row).is_some(), "{query}");
            assert_eq!(lay.heads.len(), lay.groups.len());
        }
        assert!(r.settings_layout(1400, 900, "zzzz").lines.is_empty());
        assert!(r.settings_layout(1400, 900, "  ").heads.is_empty());
    }

    #[test]
    fn the_keyboard_walks_rows_and_pages() {
        let mut r = renderer();
        r.settings_page = 5;
        let lay = r.settings_layout(1400, 900, "");
        let (bell, notify) = (Spot::Part(Row::Bell, 0), Spot::Part(Row::Notify, 0));
        let rows = arrow_stops(&lay, None);
        assert_eq!(rows, [bell, notify]);
        assert_eq!(next_stop(&rows, None, false), Some(bell));
        assert_eq!(next_stop(&rows, None, true), Some(notify));
        assert_eq!(next_stop(&rows, Some(notify), false), Some(bell));
        let tab = lay.stops(5);
        assert_eq!(next_stop(&tab, Some(notify), false), Some(Spot::Page(5)));
        let nav = arrow_stops(&lay, Some(Spot::Page(5)));
        assert_eq!(
            next_stop(&nav, Some(Spot::Page(5)), true),
            Some(Spot::Page(4))
        );
        assert_eq!(next_stop(&[], None, false), None);
    }

    #[test]
    fn arrows_and_enter_press_the_right_part() {
        let pick = |i| Value::Pick(Some(i));
        let arrow = arrow_part;
        // segments follow the reading direction and stop at their ends
        assert_eq!(arrow(Row::Bell, &pick(0), 3, false, true), Some(1));
        assert_eq!(arrow(Row::Bell, &pick(2), 3, false, true), None);
        assert_eq!(arrow(Row::Bell, &pick(0), 3, true, false), None);
        // more is on the right, whatever the language
        let text = Value::Text("16".into());
        assert_eq!(arrow(Row::FontSize, &text, 2, true, false), Some(1));
        assert_eq!(arrow(Row::FontSize, &text, 2, false, true), Some(0));
        // a switch only turns toward the state it is not in
        assert_eq!(
            arrow(Row::Notify, &Value::On(false), 1, true, true),
            Some(0)
        );
        assert_eq!(arrow(Row::Notify, &Value::On(true), 1, true, true), None);
        assert_eq!(enter_part(Row::Bell, &pick(2), 3), Some(0));
        assert_eq!(enter_part(Row::Font, &text, 1), Some(0));
        assert_eq!(enter_part(Row::FontSize, &text, 2), None);
    }

    #[test]
    fn arrows_walk_the_theme_tiles_and_leave_at_the_grids_ends() {
        use TileStep::{Back, Down, Onward, Up};
        // seven tiles, three to a line
        let line = Line {
            row: Row::Theme,
            area: (0, 0, 300, 90),
            label: (0, 0, 0, 0),
<<<<<<< HEAD
=======
            note: Vec::new(),
>>>>>>> next
            control: (0, 0, 300, 90),
            parts: (0..7).map(|i| (i % 3 * 100, i / 3 * 30, 90, 25)).collect(),
        };
        let go = |at, step| tile_from(&line, at, step);
        assert_eq!(go(1, Down), Some(4));
        assert_eq!(go(4, Up), Some(1));
        assert_eq!(go(5, Down), Some(6), "a short last line still takes it");
        assert_eq!(go(6, Down), None, "below the grid is the next row");
        assert_eq!(go(2, Up), None);
        assert_eq!(go(2, Onward), Some(3), "round to the next line");
        assert_eq!(go(6, Onward), None);
        assert_eq!(go(0, Back), None);
    }

    #[test]
    fn a_list_opens_beside_its_control_and_stays_in_the_window() {
        let mut r = renderer();
        for (fw, fh) in [(1400, 900), (640, 480)] {
            for (page, kind) in [(1, 0), (6, 2), (6, 5)] {
                r.settings_page = page;
                let lay = r.settings_layout(fw, fh, "");
                let anchor = Renderer::settings_menu_anchor(&lay, kind);
                let few = r.settings_menu_layout(fw, fh, anchor, 3, 0);
                assert_eq!((few.rows.len(), few.first), (3, 0));
                let many = r.settings_menu_layout(fw, fh, anchor, 97, 99);
                assert_eq!((many.rows.len(), many.first), (MENU_ROWS, 97 - MENU_ROWS));
                for list in [&few, &many] {
                    let window = (0, 0, fw as i32, fh as i32);
                    assert_eq!(overlap(list.card, window), list.card, "{fw}x{fh} {kind}");
                    assert!(list.rows.iter().all(|&r| overlap(r, list.card) == r));
                }
                if fh == 900 {
                    assert!(apart(few.card, anchor), "it hides what it changes");
                }
            }
        }
    }

    #[test]
    fn every_page_draws_with_and_without_the_keyboard_on_it() {
        let mut r = renderer();
        r.use_ui_metrics(true);
        for (page, groups) in PAGES.iter().enumerate() {
            r.settings_page = page;
            let mut view = settings_view();
            let mut out = Vec::new();
            r.draw_settings(&mut out, 1400, 900, &view);
            let plain = out.len();
            let row = groups[0][0];
            view.focus = Some(Spot::Part(row, 0));
            out.clear();
            r.draw_settings(&mut out, 1400, 900, &view);
            assert!(out.len() > plain, "no ring on {row:?}");
        }
    }

    /// Walking the themes with the arrows keeps the chosen one in view.
    #[test]
    fn a_theme_chosen_by_key_is_scrolled_to() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.settings_page = 0;
        let lay = r.settings_layout(900, 500, "");
        let n = lay.line(Row::Theme).unwrap().parts.len();
        for part in (0..n).chain((0..n).rev()) {
            r.settings_reveal_part((900, 500), "", Row::Theme, part);
            let lay = r.settings_layout(900, 500, "");
            let (_, y, _, h) = lay.line(Row::Theme).unwrap().parts[part];
            let (_, top, _, high) = lay.view;
            assert!(y >= top && y + h <= top + high, "{part}: {y} {h}");
        }
    }
}

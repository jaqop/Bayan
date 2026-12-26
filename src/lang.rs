//! The interface language: Arabic (right to left), English or Russian. It
//! covers Bayan's own chrome only — panels, menus, cards, toasts' fixed
//! words. What programs print in a pane is never touched.
//!
//! With no `language` in config.json the interface follows the Windows
//! display language ([`system`]). A display language Bayan has no
//! translation for gets English.
//!
//! Strings stay where they are used, as `tr("عربي", "English")` pairs.
//! Every other language is a table keyed by the English text
//! (`src/locales/*.tsv`). To add one: a [`Lang`] variant, its rows in the
//! matches below, and the file. `every_string_is_translated` lists what a
//! table is missing. Layout code asks `rtl()` which edge text starts from.
//!
//! The current language is process-wide in the app. Under `cfg(test)` it
//! is per thread, because the test harness runs tests in parallel threads:
//! a test that switches to English cannot flip another test's Arabic.
//!
//! UI/UX 6a — the one direction rule: the terminal GRID always renders in
//! logical LTR cell order (bidi shaping happens per row inside the pane);
//! every piece of app chrome — window buttons, tab strip order, scrollbar
//! side, panels, menus — follows `rtl()`. Directional glyphs come from
//! [`chevron_right`]/[`chevron_label`], never from a per-widget literal,
//! so RTL mirrors them in one place.

use std::collections::HashMap;
use std::sync::OnceLock;

/// An interface language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ar,
    En,
    Ru,
}

const RU: &str = include_str!("locales/ru.tsv");

impl Lang {
    /// Every language, in the order the settings button steps through.
    pub const ALL: [Lang; 3] = [Lang::Ar, Lang::En, Lang::Ru];

    /// The config.json value. Nothing, `"system"` or a typo follows the
    /// Windows display language, which its user can read.
    pub fn from_config(value: Option<&str>) -> Lang {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("ar" | "arabic") => Lang::Ar,
            Some("en" | "english") => Lang::En,
            Some("ru" | "russian") => Lang::Ru,
            _ => system(),
        }
    }

    /// A Windows LANGID. The low ten bits are the language, the rest the
    /// country: `ar-SA` and `ar-EG` are both Arabic.
    pub fn from_langid(id: u16) -> Lang {
        match id & 0x3ff {
            0x01 => Lang::Ar,
            0x19 => Lang::Ru,
            _ => Lang::En,
        }
    }

    fn table(self) -> Option<&'static HashMap<&'static str, &'static str>> {
        static RU_TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
        match self {
            Lang::Ar | Lang::En => None,
            Lang::Ru => Some(RU_TABLE.get_or_init(|| parse_table(RU))),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Lang::Ar => "ar",
            Lang::En => "en",
            Lang::Ru => "ru",
        }
    }

    /// The language the settings button switches to.
    pub fn next(self) -> Lang {
        let at = Self::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Self::ALL[(at + 1) % Self::ALL.len()]
    }

    /// The language's own name, written in that language: the switch
    /// shows the NEXT language's name, which its reader can always find.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Ar => "العربية",
            Lang::En => "English",
            Lang::Ru => "Русский",
        }
    }
}

/// `English<TAB>translation` lines; `#` starts a comment.
fn parse_table(text: &'static str) -> HashMap<&'static str, &'static str> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t'))
        .collect()
}

/// The Windows display language. Tests get Arabic, so none of them depends
/// on the machine it runs on.
#[cfg(all(windows, not(test)))]
pub fn system() -> Lang {
    // SAFETY: takes no arguments and only reads the user's UI language.
    Lang::from_langid(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
}

#[cfg(not(all(windows, not(test))))]
pub fn system() -> Lang {
    Lang::Ar
}

#[cfg(not(test))]
mod current {
    use super::Lang;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Index into [`Lang::ALL`].
    static CURRENT: AtomicUsize = AtomicUsize::new(0);

    pub fn set(lang: Lang) {
        let at = Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0);
        CURRENT.store(at, Ordering::Relaxed);
    }

    pub fn get() -> Lang {
        Lang::ALL[CURRENT.load(Ordering::Relaxed)]
    }
}

#[cfg(test)]
mod current {
    use super::Lang;
    use std::cell::Cell;

    thread_local! {
        static LANG: Cell<Lang> = const { Cell::new(Lang::Ar) };
    }

    pub fn set(lang: Lang) {
        LANG.with(|l| l.set(lang));
    }

    pub fn get() -> Lang {
        LANG.with(|l| l.get())
    }
}

pub use current::{get, set};

/// Text starts at the right edge (Arabic) rather than the left.
pub fn rtl() -> bool {
    get() == Lang::Ar
}

/// The string for the current language.
pub fn tr(ar: &'static str, en: &'static str) -> &'static str {
    pick(get(), ar, en)
}

/// [`tr`] with `{name}` placeholders filled in. The translations may put
/// them in any order.
pub fn trf(ar: &'static str, en: &'static str, args: &[(&str, &str)]) -> String {
    fill(tr(ar, en), args)
}

/// One pass over the template, so a value that itself contains `{name}`
/// (a program names its own tab) is never expanded.
fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        let found = tail.find('}').and_then(|end| {
            args.iter()
                .find(|(k, _)| *k == &tail[..end])
                .map(|a| (end, a.1))
        });
        match found {
            Some((end, value)) => {
                out.push_str(value);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Does lowercase `q` appear in this label in any language? Someone who
/// types "settings" into an Arabic interface still finds الإعدادات.
pub fn any_contains(label: impl Fn(Lang) -> &'static str, q: &str) -> bool {
    Lang::ALL
        .iter()
        .any(|lang| label(*lang).to_lowercase().contains(q))
}

/// UI/UX 6b: the glyph pointing to the reading edge's NEXT page. Mirrored
/// in RTL so a stepper's "forward" always points where the UI reads.
pub fn chevron_right() -> &'static str {
    if rtl() {
        "‹"
    } else {
        "›"
    }
}

/// A label with a forward chevron at its reading end («Shortcuts ›» in
/// English, «الاختصارات ‹» in Arabic), mirrored in one place.
pub fn chevron_label(label: &str) -> String {
    format!("{label} {}", chevron_right())
}

/// The string for `lang`, whatever is on screen.
pub fn pick(lang: Lang, ar: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Ar => ar,
        Lang::En => en,
        // a missing line reads in English rather than not at all
        other => other
            .table()
            .and_then(|table| table.get(en).copied())
            .unwrap_or(en),
    }
}

#[cfg(test)]
mod chevron_tests {
    use super::*;

    #[test]
    fn chevrons_mirror_with_the_ui_direction() {
        set(Lang::En);
        assert_eq!(chevron_right(), "›");
        assert_eq!(chevron_label("Shortcuts"), "Shortcuts ›");
        set(Lang::Ar);
        assert_eq!(chevron_right(), "‹");
        assert_eq!(chevron_label("الاختصارات"), "الاختصارات ‹");
        set(Lang::En);
    }
}

/// Where a run of width `w` starts inside `(x, width)` with `pad` at the
/// reading edge: flush right in Arabic, flush left in English.
pub fn lead_x(x: i32, width: i32, pad: i32, w: i32) -> i32 {
    if rtl() {
        x + width - pad - w
    } else {
        x + pad
    }
}

/// The opposite edge from `lead_x`: where a row's secondary item (a
/// shortcut hint, keycaps, a control) sits.
pub fn trail_x(x: i32, width: i32, pad: i32, w: i32) -> i32 {
    if rtl() {
        x + pad
    } else {
        x + width - pad - w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_values_and_the_safe_default() {
        assert_eq!(Lang::from_config(Some("en")), Lang::En);
        assert_eq!(Lang::from_config(Some(" English ")), Lang::En);
        assert_eq!(Lang::from_config(Some("ar")), Lang::Ar);
        // no translation, a typo, or nothing: the display language
        assert_eq!(Lang::from_config(Some("xx")), system());
        assert_eq!(Lang::from_config(None), system());
        for lang in Lang::ALL {
            assert_eq!(Lang::from_config(Some(lang.id())), lang);
        }
        // the button visits every language and comes back
        assert_eq!(Lang::Ar.next().next().next(), Lang::Ar);
    }

    #[test]
    fn the_windows_display_language_picks_the_interface() {
        assert_eq!(Lang::from_langid(0x0401), Lang::Ar, "ar-SA");
        assert_eq!(Lang::from_langid(0x0c01), Lang::Ar, "ar-EG");
        assert_eq!(Lang::from_langid(0x0419), Lang::Ru, "ru-RU");
        assert_eq!(Lang::from_langid(0x0409), Lang::En, "en-US");
        assert_eq!(Lang::from_langid(0x0809), Lang::En, "en-GB");
        assert_eq!(
            Lang::from_langid(0x040c),
            Lang::En,
            "fr-FR has no table yet"
        );
    }

    /// Every `tr`, `trf` and `pick` literal in the sources has a line in
    /// every table, with the same `{placeholders}`.
    #[test]
    fn every_string_is_translated() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let text = r#""((?:[^"\\]|\\.)*)""#;
        let pair = regex::Regex::new(&format!(
            r"\b(?:tr|trf|pick)\(\s*(?:lang,\s*)?{text},\s*{text}"
        ))
        .unwrap();
        let hole = regex::Regex::new(r"\{[a-z]+\}").unwrap();
        let holes = |s: &str| {
            let mut v: Vec<String> = hole.find_iter(s).map(|m| m.as_str().into()).collect();
            v.sort();
            v
        };
        let mut wanted: Vec<(String, String)> = crate::config::CURSOR_COLOR_PRESETS
            .iter()
            .map(|(en, ar, _)| (ar.to_string(), en.to_string()))
            .collect();
        for entry in std::fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("lang.rs") {
                let code = std::fs::read_to_string(&path).unwrap();
                for m in pair.captures_iter(&code) {
                    wanted.push((m[1].to_string(), m[2].to_string()));
                }
            }
        }
        assert!(wanted.len() > 300, "the scan found {}", wanted.len());
        let mut missing = Vec::new();
        for lang in Lang::ALL {
            let Some(table) = lang.table() else { continue };
            for (ar, en) in &wanted {
                assert_eq!(holes(ar), holes(en), "{en}");
                match table.get(en.as_str()) {
                    Some(text) if !text.is_empty() && holes(text) == holes(en) => {}
                    _ => missing.push(format!("{}: {en}", lang.id())),
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "untranslated:\n{}", missing.join("\n"));
    }

    #[test]
    fn placeholders_fill_once_and_russian_reads_left_to_right() {
        set(Lang::Ru);
        assert_eq!(tr("الإعدادات", "Settings"), "Настройки");
        assert_eq!(tr("غير موجود", "Not in the table"), "Not in the table");
        assert_eq!(trf("اللوحة {n}", "Pane {n}", &[("n", "2")]), "Панель 2");
        assert!(!rtl());
        set(Lang::Ar);
        assert_eq!(
            fill("{a}-{b}-{c}", &[("a", "{b}"), ("b", "x")]),
            "{b}-x-{c}"
        );
        assert_eq!(fill("open { brace", &[]), "open { brace");
        assert!(any_contains(|l| pick(l, "الإعدادات", "Settings"), "sett"));
        assert!(any_contains(|l| pick(l, "الإعدادات", "Settings"), "настр"));
        assert!(!any_contains(|l| pick(l, "الإعدادات", "Settings"), "zzz"));
    }

    #[test]
    fn tr_and_edges_follow_the_language_of_this_thread() {
        set(Lang::Ar);
        assert_eq!(tr("الإعدادات", "Settings"), "الإعدادات");
        assert_eq!(lead_x(100, 400, 24, 50), 100 + 400 - 24 - 50);
        assert_eq!(trail_x(100, 400, 24, 50), 124);
        set(Lang::En);
        assert_eq!(tr("الإعدادات", "Settings"), "Settings");
        assert_eq!(lead_x(100, 400, 24, 50), 124);
        assert_eq!(trail_x(100, 400, 24, 50), 100 + 400 - 24 - 50);
        assert!(!rtl());
        set(Lang::Ar);
    }
}

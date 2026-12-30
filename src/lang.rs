//! The interface language. It covers Bayan's own chrome only — panels,
//! menus, cards, toasts' fixed words. What programs print in a pane is
//! never touched.
//!
//! With no `language` in config.json the interface follows the Windows
//! display language ([`system`]). A display language Bayan has no
//! translation for gets English.
//!
//! Strings stay where they are used, as `tr("عربي", "English")` pairs.
//! Every other language is a table keyed by the English text
//! (`src/locales/<id>.tsv`). To add one: the file and its row in
//! [`LOCALES`]. `every_string_is_translated` lists what a table is missing.
//! Layout code asks `rtl()` which edge text starts from, and measures its
//! labels: no width may assume Arabic or English.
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

/// One interface language.
struct Locale {
    /// The config.json value and the file name.
    id: &'static str,
    /// Its own name, which its reader can always find in the list.
    native: &'static str,
    english: &'static str,
    /// Lowercase locale-name prefixes, matched on a `-` boundary. The
    /// longest one across [`LOCALES`] wins, so `zh-tw` beats `zh`.
    tags: &'static [&'static str],
    rtl: bool,
    /// `English<TAB>translation` lines. Empty for Arabic and English, whose
    /// text is in the source.
    text: &'static str,
}

macro_rules! ltr {
    ($id:literal, $native:literal, $english:literal, $tags:expr) => {
        Locale {
            id: $id,
            native: $native,
            english: $english,
            tags: &$tags,
            rtl: false,
            text: include_str!(concat!("locales/", $id, ".tsv")),
        }
    };
}

macro_rules! rtl {
    ($id:literal, $native:literal, $english:literal, $tags:expr) => {
        Locale {
            rtl: true,
            ..ltr!($id, $native, $english, $tags)
        }
    };
}

/// Every language, in the order the settings list shows them. The first
/// three are the constants on [`Lang`].
const LOCALES: &[Locale] = &[
    Locale {
        id: "ar",
        native: "العربية",
        english: "Arabic",
        tags: &["ar"],
        rtl: true,
        text: "",
    },
    Locale {
        id: "en",
        native: "English",
        english: "English",
        tags: &["en"],
        rtl: false,
        text: "",
    },
    ltr!("ru", "Русский", "Russian", ["ru"]),
    ltr!("de", "Deutsch", "German", ["de"]),
    ltr!("es", "Español", "Spanish", ["es"]),
    ltr!("fr", "Français", "French", ["fr"]),
    ltr!("it", "Italiano", "Italian", ["it"]),
    ltr!(
        "pt-BR",
        "Português (Brasil)",
        "Portuguese (Brazil)",
        ["pt-br"]
    ),
    ltr!(
        "pt-PT",
        "Português (Portugal)",
        "Portuguese (Portugal)",
        ["pt"]
    ),
    ltr!("nl", "Nederlands", "Dutch", ["nl"]),
    ltr!("pl", "Polski", "Polish", ["pl"]),
    ltr!("uk", "Українська", "Ukrainian", ["uk"]),
    ltr!("tr", "Türkçe", "Turkish", ["tr"]),
    ltr!("cs", "Čeština", "Czech", ["cs"]),
    ltr!("sk", "Slovenčina", "Slovak", ["sk"]),
    ltr!("hu", "Magyar", "Hungarian", ["hu"]),
    ltr!("ro", "Română", "Romanian", ["ro"]),
    ltr!("bg", "Български", "Bulgarian", ["bg"]),
    ltr!("el", "Ελληνικά", "Greek", ["el"]),
    ltr!("sv", "Svenska", "Swedish", ["sv"]),
    ltr!("nb", "Norsk bokmål", "Norwegian Bokmål", ["nb", "no"]),
    ltr!("nn", "Norsk nynorsk", "Norwegian Nynorsk", ["nn"]),
    ltr!("da", "Dansk", "Danish", ["da"]),
    ltr!("fi", "Suomi", "Finnish", ["fi"]),
    ltr!("et", "Eesti", "Estonian", ["et"]),
    ltr!("lv", "Latviešu", "Latvian", ["lv"]),
    ltr!("lt", "Lietuvių", "Lithuanian", ["lt"]),
    ltr!("hr", "Hrvatski", "Croatian", ["hr"]),
    ltr!("sr-Latn", "Srpski", "Serbian (Latin)", ["sr"]),
    ltr!("sr-Cyrl", "Српски", "Serbian (Cyrillic)", ["sr-cyrl"]),
    ltr!("bs", "Bosanski", "Bosnian", ["bs"]),
    ltr!("sl", "Slovenščina", "Slovenian", ["sl"]),
    ltr!("mk", "Македонски", "Macedonian", ["mk"]),
    ltr!("sq", "Shqip", "Albanian", ["sq"]),
    ltr!("ca", "Català", "Catalan", ["ca"]),
    ltr!("eu", "Euskara", "Basque", ["eu"]),
    ltr!("gl", "Galego", "Galician", ["gl"]),
    ltr!("is", "Íslenska", "Icelandic", ["is"]),
    ltr!("ga", "Gaeilge", "Irish", ["ga"]),
    ltr!("gd", "Gàidhlig", "Scottish Gaelic", ["gd"]),
    ltr!("cy", "Cymraeg", "Welsh", ["cy"]),
    ltr!("mt", "Malti", "Maltese", ["mt"]),
    ltr!("lb", "Lëtzebuergesch", "Luxembourgish", ["lb"]),
    ltr!("af", "Afrikaans", "Afrikaans", ["af"]),
    ltr!("be", "Беларуская", "Belarusian", ["be"]),
    ltr!("zh-Hans", "简体中文", "Chinese (Simplified)", ["zh"]),
    ltr!(
        "zh-Hant",
        "繁體中文",
        "Chinese (Traditional)",
        ["zh-hant", "zh-tw", "zh-hk", "zh-mo"]
    ),
    ltr!("ja", "日本語", "Japanese", ["ja"]),
    ltr!("ko", "한국어", "Korean", ["ko"]),
    ltr!("vi", "Tiếng Việt", "Vietnamese", ["vi"]),
    ltr!("th", "ไทย", "Thai", ["th"]),
    ltr!("lo", "ລາວ", "Lao", ["lo"]),
    ltr!("km", "ខ្មែរ", "Khmer", ["km"]),
    ltr!("id", "Bahasa Indonesia", "Indonesian", ["id"]),
    ltr!("ms", "Bahasa Melayu", "Malay", ["ms"]),
    ltr!("fil", "Filipino", "Filipino", ["fil", "tl"]),
    ltr!("hi", "हिन्दी", "Hindi", ["hi"]),
    ltr!("mr", "मराठी", "Marathi", ["mr"]),
    ltr!("ne", "नेपाली", "Nepali", ["ne"]),
    ltr!("kok", "कोंकणी", "Konkani", ["kok"]),
    ltr!("bn", "বাংলা", "Bangla", ["bn"]),
    ltr!("as", "অসমীয়া", "Assamese", ["as"]),
    ltr!("pa", "ਪੰਜਾਬੀ", "Punjabi", ["pa"]),
    ltr!("gu", "ગુજરાતી", "Gujarati", ["gu"]),
    ltr!("or", "ଓଡ଼ିଆ", "Odia", ["or"]),
    ltr!("ta", "தமிழ்", "Tamil", ["ta"]),
    ltr!("te", "తెలుగు", "Telugu", ["te"]),
    ltr!("kn", "ಕನ್ನಡ", "Kannada", ["kn"]),
    ltr!("ml", "മലയാളം", "Malayalam", ["ml"]),
    ltr!("si", "සිංහල", "Sinhala", ["si"]),
    ltr!("hy", "Հայերեն", "Armenian", ["hy"]),
    ltr!("ka", "ქართული", "Georgian", ["ka"]),
    ltr!("az", "Azərbaycan dili", "Azerbaijani", ["az"]),
    ltr!("kk", "Қазақ тілі", "Kazakh", ["kk"]),
    ltr!("ky", "Кыргызча", "Kyrgyz", ["ky"]),
    ltr!("uz", "Oʻzbekcha", "Uzbek", ["uz"]),
    ltr!("tk", "Türkmençe", "Turkmen", ["tk"]),
    ltr!("tt", "Татар", "Tatar", ["tt"]),
    ltr!("tg", "Тоҷикӣ", "Tajik", ["tg"]),
    ltr!("mn", "Монгол", "Mongolian", ["mn"]),
    rtl!("he", "עברית", "Hebrew", ["he", "iw"]),
    rtl!("fa", "فارسی", "Persian", ["fa", "prs"]),
    rtl!("ur", "اردو", "Urdu", ["ur"]),
    rtl!("ug", "ئۇيغۇرچە", "Uyghur", ["ug"]),
    rtl!("ckb", "کوردیی ناوەندی", "Central Kurdish", ["ku", "ckb"]),
    rtl!(
        "pa-Arab",
        "پنجابی",
        "Punjabi (Pakistan)",
        ["pa-arab", "pa-pk", "pnb"]
    ),
    rtl!("sd", "سنڌي", "Sindhi", ["sd"]),
    ltr!("am", "አማርኛ", "Amharic", ["am"]),
    ltr!("sw", "Kiswahili", "Swahili", ["sw"]),
    ltr!("ha", "Hausa", "Hausa", ["ha"]),
    ltr!("ig", "Igbo", "Igbo", ["ig"]),
    ltr!("yo", "Yorùbá", "Yoruba", ["yo"]),
    ltr!("rw", "Ikinyarwanda", "Kinyarwanda", ["rw"]),
    ltr!("ti", "ትግርኛ", "Tigrinya", ["ti"]),
    ltr!("tn", "Setswana", "Setswana", ["tn"]),
    ltr!("nso", "Sesotho sa Leboa", "Sesotho sa Leboa", ["nso"]),
    ltr!("xh", "isiXhosa", "Xhosa", ["xh"]),
    ltr!("zu", "isiZulu", "Zulu", ["zu"]),
    ltr!("mi", "Te reo Māori", "Māori", ["mi"]),
];

/// An interface language: an index into [`LOCALES`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Lang(u8);

impl std::fmt::Debug for Lang {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

#[allow(non_upper_case_globals)]
impl Lang {
    pub const Ar: Lang = Lang(0);
    pub const En: Lang = Lang(1);

    /// Every language, in the order the settings list shows them.
    pub const ALL: [Lang; LOCALES.len()] = {
        let mut all = [Lang(0); LOCALES.len()];
        let mut i = 0;
        while i < all.len() {
            all[i] = Lang(i as u8);
            i += 1;
        }
        all
    };

    fn locale(self) -> &'static Locale {
        &LOCALES[self.0 as usize]
    }

    /// The config.json value: an id, an English name, or any locale name.
    /// Nothing, `"system"` or a typo follows the Windows display language,
    /// which its user can read.
    pub fn from_config(value: Option<&str>) -> Lang {
        let Some(value) = value.map(str::trim) else {
            return system();
        };
        Self::ALL
            .into_iter()
            .find(|l| l.english_name().eq_ignore_ascii_case(value))
            .or_else(|| Self::from_tag(value))
            .unwrap_or_else(system)
    }

    /// A Windows locale name: `ar-EG` is Arabic, `zh-TW` is Traditional
    /// Chinese. `None` when Bayan has no translation for it.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let tag = tag.trim().replace('_', "-").to_ascii_lowercase();
        let covers = |prefix: &str| {
            tag.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        };
        Self::ALL
            .into_iter()
            .flat_map(|l| l.locale().tags.iter().map(move |t| (l, *t)))
            .filter(|(_, prefix)| covers(prefix))
            .max_by_key(|(_, prefix)| prefix.len())
            .map(|(l, _)| l)
    }

    /// The user's display languages, most wanted first. The first one Bayan
    /// has wins, and English is only for when it has none of them.
    pub fn from_preferred<'a>(tags: impl IntoIterator<Item = &'a str>) -> Lang {
        tags.into_iter()
            .find_map(Self::from_tag)
            .unwrap_or(Lang::En)
    }

    fn table(self) -> Option<&'static HashMap<&'static str, &'static str>> {
        static TABLES: [OnceLock<HashMap<&'static str, &'static str>>; LOCALES.len()] =
            [const { OnceLock::new() }; LOCALES.len()];
        let text = self.locale().text;
        (!text.is_empty()).then(|| TABLES[self.0 as usize].get_or_init(|| parse_table(text)))
    }

    pub fn id(self) -> &'static str {
        self.locale().id
    }

    /// The language's own name, written in that language.
    pub fn native_name(self) -> &'static str {
        self.locale().native
    }

    pub fn english_name(self) -> &'static str {
        self.locale().english
    }

    /// Written from the right edge.
    pub fn is_rtl(self) -> bool {
        self.locale().rtl
    }
}

/// `English<TAB>translation` lines; `#` starts a comment.
fn parse_table(text: &'static str) -> HashMap<&'static str, &'static str> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t'))
        .collect()
}

/// The language Windows shows its own interface in. Tests get Arabic, so
/// none of them depends on the machine it runs on.
#[cfg(all(windows, not(test)))]
pub fn system() -> Lang {
    static SYSTEM: OnceLock<Lang> = OnceLock::new();
    *SYSTEM.get_or_init(|| {
        let names = preferred_ui_languages();
        Lang::from_preferred(names.iter().map(String::as_str))
    })
}

/// The user's display languages as locale names, most wanted first. Empty
/// when the call fails.
#[cfg(all(windows, not(test)))]
fn preferred_ui_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let mut count = 0u32;
    let mut len = 0u32;
    // SAFETY: a null buffer with a zero length only asks for the length.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if ok == 0 || len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds the `len` characters the call may write.
    let ok = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return Vec::new();
    }
    // names separated by NUL, with one more NUL at the end
    buf.split(|c| *c == 0)
        .filter(|name| !name.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(not(all(windows, not(test))))]
pub fn system() -> Lang {
    Lang::Ar
}

#[cfg(not(test))]
mod current {
    use super::Lang;
    use std::sync::atomic::{AtomicU8, Ordering};

    static CURRENT: AtomicU8 = AtomicU8::new(0);

    pub fn set(lang: Lang) {
        CURRENT.store(lang.0, Ordering::Relaxed);
    }

    pub fn get() -> Lang {
        Lang(CURRENT.load(Ordering::Relaxed))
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

/// Text starts at the right edge (Arabic, Hebrew, Persian, …) rather than
/// the left.
pub fn rtl() -> bool {
    get().is_rtl()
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

/// Does lowercase `q` appear in this label, in the current language, in
/// English or in Arabic? Someone who types "settings" into an Arabic
/// interface still finds الإعدادات. Not in every language: this runs per
/// row and keystroke, and would build every table.
pub fn any_contains(label: impl Fn(Lang) -> &'static str, q: &str) -> bool {
    [get(), Lang::En, Lang::Ar]
        .into_iter()
        .any(|lang| label(lang).to_lowercase().contains(q))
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
/// reading edge: flush right in an RTL language, flush left otherwise.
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
        assert_eq!(Lang::from_config(Some("system")), system());
        assert_eq!(Lang::from_config(Some("")), system());
        assert_eq!(Lang::from_config(None), system());
        for lang in Lang::ALL {
            assert_eq!(Lang::from_config(Some(lang.id())), lang);
            assert_eq!(Lang::from_config(Some(lang.english_name())), lang);
        }
    }

    #[test]
    fn the_windows_display_language_picks_the_interface() {
        let id = |tag| Lang::from_tag(tag).map(Lang::id);
        for (tag, want) in [
            ("ar-SA", "ar"),
            ("ar-EG", "ar"),
            ("en-GB", "en"),
            ("ru-RU", "ru"),
            ("fr-CA", "fr"),
            ("it-IT", "it"),
            ("ja-JP", "ja"),
            ("ko-KR", "ko"),
            ("es-MX", "es"),
            // the two Chinese scripts and the two Portuguese are different
            // translations, whichever way the region or script is written
            ("zh-CN", "zh-Hans"),
            ("zh-SG", "zh-Hans"),
            ("zh-TW", "zh-Hant"),
            ("zh-HK", "zh-Hant"),
            ("zh-Hant-TW", "zh-Hant"),
            ("zh_Hant", "zh-Hant"),
            ("pa-IN", "pa"),
            ("pa-Arab-PK", "pa-Arab"),
            ("prs-AF", "fa"),
            ("ku-Arab-IQ", "ckb"),
            ("he-IL", "he"),
            ("pt-BR", "pt-BR"),
            ("pt-PT", "pt-PT"),
        ] {
            assert_eq!(id(tag), Some(want), "{tag}");
        }
        // a prefix only counts up to a hyphen
        assert_eq!(id("arn-CL"), None);
        assert_eq!(id(""), None);
        // the first display language Bayan has, in the user's order
        assert_eq!(
            Lang::from_preferred(["arn-CL", "it-IT", "en-US"]).id(),
            "it"
        );
        assert_eq!(Lang::from_preferred(["arn-CL"]), Lang::En);
        assert_eq!(Lang::from_preferred([]), Lang::En);
    }

    /// The name Windows gives each display language, in the order of
    /// [`LOCALES`]: a language nobody can reach by default is a bug.
    #[test]
    fn every_language_is_the_default_on_its_own_windows() {
        let windows = "\
            ar-SA en-US ru-RU de-DE es-ES fr-FR it-IT pt-BR pt-PT nl-NL pl-PL \
            uk-UA tr-TR cs-CZ sk-SK hu-HU ro-RO bg-BG el-GR sv-SE nb-NO nn-NO \
            da-DK fi-FI et-EE lv-LV lt-LT hr-HR sr-Latn-RS sr-Cyrl-RS bs-Latn-BA \
            sl-SI mk-MK sq-AL ca-ES eu-ES gl-ES is-IS ga-IE gd-GB cy-GB mt-MT \
            lb-LU af-ZA be-BY zh-CN zh-TW ja-JP ko-KR vi-VN th-TH lo-LA km-KH \
            id-ID ms-MY fil-PH hi-IN mr-IN ne-NP kok-IN bn-BD as-IN pa-IN gu-IN \
            or-IN ta-IN te-IN kn-IN ml-IN si-LK hy-AM ka-GE az-Latn-AZ kk-KZ ky-KG \
            uz-Latn-UZ tk-TM tt-RU tg-Cyrl-TJ mn-MN he-IL fa-IR ur-PK ug-CN \
            ku-Arab-IQ pa-Arab-PK sd-Arab-PK am-ET sw-KE ha-Latn-NG ig-NG yo-NG \
            rw-RW ti-ET tn-ZA nso-ZA xh-ZA zu-ZA mi-NZ";
        let windows: Vec<_> = windows.split_whitespace().collect();
        assert_eq!(windows.len(), LOCALES.len());
        for (tag, lang) in windows.into_iter().zip(Lang::ALL) {
            assert_eq!(Lang::from_preferred([tag, "en-US"]), lang, "{tag}");
        }
    }

    #[test]
    fn no_two_languages_share_an_id_a_name_or_a_tag() {
        let mut seen = std::collections::HashSet::new();
        for l in LOCALES {
            for key in l.tags.iter().chain([&l.native]) {
                assert!(seen.insert(*key), "{} twice: {key}", l.id);
            }
        }
        let ids: std::collections::HashSet<_> = LOCALES.iter().map(|l| l.id).collect();
        assert_eq!(ids.len(), LOCALES.len());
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
        // proper names, the same everywhere: `pick` falls back to English
        wanted.retain(|(_, en)| {
            !["Bayan", "Bayan — SFTP", "Bayan — SSH", "config.lua"].contains(&en.as_str())
        });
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
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/locales")).unwrap()
        {
            let path = entry.unwrap().path();
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                // the loader steps over such a line, a merge's marker too
                let known = line.is_empty() || line.starts_with('#') || line.contains('\t');
                assert!(known, "{}: {line}", path.display());
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "untranslated:\n{}", missing.join("\n"));
    }

    #[test]
    fn placeholders_fill_once_and_russian_reads_left_to_right() {
        set(Lang::from_tag("ru").unwrap());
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
        set(Lang::from_tag("ru").unwrap());
        assert!(any_contains(|l| pick(l, "الإعدادات", "Settings"), "настр"));
        set(Lang::Ar);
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

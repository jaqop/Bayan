//! Claude mode: reverse UAX#9 rule L2 — visual back to logical.
//!
//! Claude Code (Ink) applies BiDi itself on Windows and emits Arabic in
//! REVERSED, VISUAL order. Feeding that to a shaping engine that applies
//! BiDi again produces mangled text. These functions restore logical order
//! so cosmic-text's own BiDi then renders correctly. Ported line-for-line
//! from EasyTer, where this logic carried daily Arabic Claude sessions.
//! (PowerShell itself emits logical order — this only runs for Claude.)

/// Arabic LETTERS only: Arabic-Indic and Persian digits are numbers — like
/// 0-9 they form weak LTR runs and must keep digit order (١٧٥ stays ١٧٥).
pub fn is_arabic_letter(c: char) -> bool {
    let o = c as u32;
    if (0x0660..=0x0669).contains(&o) || (0x06F0..=0x06F9).contains(&o) {
        return false;
    }
    matches!(o,
        0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

fn is_ltr_char(c: char) -> bool {
    let o = c as u32;
    matches!(o,
        0x41..=0x5A | 0x61..=0x7A | 0x30..=0x39 | 0xC0..=0x2AF
        | 0x0660..=0x0669 | 0x06F0..=0x06F9)
}

/// Punctuation that stays inside an LTR island (paths, filenames, versions).
const LTR_PUNCT: &[char] = &[
    '.', '_', '-', '/', ':', '\\', '@', '~', '+', '=', '#', '&', '%',
];

/// Combining marks (Arabic tashkeel + generic): must travel WITH their base
/// character when reversing, or shadda/tanwin land on the wrong letter.
pub(crate) fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x08D3..=0x08FF)
}

/// Reverse character order keeping each base char glued to its combining
/// marks — a plain reverse would put marks before their base.
/// `origin[i]` is the caller's index of `chars[i]`; it travels with the
/// char so a later hit-test can point a displayed glyph back at the cell
/// Claude actually stored.
fn rev_indexed(chars: &[char], origin: &[usize]) -> (Vec<char>, Vec<usize>) {
    let mut units: Vec<Vec<usize>> = Vec::new();
    for (i, ch) in chars.iter().enumerate() {
        if is_combining(*ch) {
            if let Some(last) = units.last_mut() {
                last.push(i);
                continue;
            }
        }
        units.push(vec![i]);
    }
    units.reverse();
    let mut out_c = Vec::with_capacity(chars.len());
    let mut out_o = Vec::with_capacity(chars.len());
    for unit in units {
        for i in unit {
            out_c.push(chars[i]);
            out_o.push(origin[i]);
        }
    }
    (out_c, out_o)
}

#[cfg(test)]
fn rev_clusters(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let origin: Vec<usize> = (0..chars.len()).collect();
    rev_indexed(&chars, &origin).0.into_iter().collect()
}

/// Did Claude lay this line out as an RTL paragraph (reversing all of it)?
///
/// Claude picks the base from the line's first strong letter, as UAX#9
/// does. On screen an LTR line starts (left edge) with its logical start
/// and an RTL line ends (right edge) with it, which fixes two cases:
/// Arabic at both strong edges is RTL, Latin at both is LTR — however the
/// letters are counted. Latin then Arabic could be either: `D:\الكتابة`
/// (LTR) or `git status` closing an Arabic sentence (RTL). Arabic glued to
/// the Latin before it by a path separator is a path, so LTR (a colon or
/// other punctuation can end an Arabic sentence just as well); otherwise
/// the majority of letters decides, as it always has.
pub fn line_is_rtl_visual(text: &str) -> bool {
    let (mut ar, mut lt) = (0usize, 0usize);
    let (mut first_arabic, mut last_arabic) = (None, None);
    let mut glued = false;
    let mut prev = ' ';
    for ch in text.chars() {
        if is_arabic_letter(ch) {
            if ar == 0 && first_arabic == Some(false) && matches!(prev, '\\' | '/') {
                glued = true;
            }
            ar += 1;
            first_arabic.get_or_insert(true);
            last_arabic = Some(true);
        } else if is_ltr_char(ch) && ch.is_alphabetic() {
            lt += 1;
            first_arabic.get_or_insert(false);
            last_arabic = Some(false);
        }
        prev = ch;
    }
    match (first_arabic, last_arabic) {
        // A Latin island cannot change an Arabic paragraph into an English
        // paragraph merely by growing.
        (Some(true), Some(true)) => true,
        // `$ cd D:\الكتابة && ls`: an RTL line would end on Arabic.
        (Some(false), Some(false)) => false,
        (Some(false), Some(true)) if glued => false,
        _ => ar > 0 && ar >= lt,
    }
}

/// Reverse L2 for an RTL-base line: reverse the whole line, then re-reverse
/// the LTR islands (Latin words, digits, paths). Punctuation joins an island
/// only when a Latin char follows, so "config.txt" survives intact but a
/// trailing "01." doesn't flip to ".01".
/// The second vec is the index of each output char in `chars`.
fn unbidi_indexed(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let origin: Vec<usize> = (0..chars.len()).collect();
    let (rev, rev_i) = rev_indexed(chars, &origin);
    let n = rev.len();
    let mut out = Vec::new();
    let mut out_i = Vec::new();
    let mut i = 0;
    while i < n {
        if is_ltr_char(rev[i]) {
            let mut j = i;
            while j < n {
                let cj = rev[j];
                let joins_island =
                    (LTR_PUNCT.contains(&cj) || cj == ' ') && j + 1 < n && is_ltr_char(rev[j + 1]);
                if is_ltr_char(cj) || joins_island {
                    j += 1;
                } else {
                    break;
                }
            }
            let (island, island_i) = rev_indexed(&rev[i..j], &rev_i[i..j]);
            out.extend(island);
            out_i.extend(island_i);
            i = j;
        } else {
            out.push(rev[i]);
            out_i.push(rev_i[i]);
            i += 1;
        }
    }
    (out, out_i)
}

#[cfg(test)]
fn unbidi_rtl_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    unbidi_indexed(&chars).0.into_iter().collect()
}

/// LTR-base line with Arabic islands (e.g. an English sentence quoting
/// Arabic): reverse each Arabic run in place, leaving the rest untouched.
fn reverse_arabic_indexed(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let n = chars.len();
    let mut out = Vec::new();
    let mut out_i = Vec::new();
    let mut i = 0;
    while i < n {
        if is_arabic_letter(chars[i]) {
            let mut j = i;
            while j < n
                && (is_arabic_letter(chars[j])
                    || is_combining(chars[j])
                    || (chars[j] == ' ' && j + 1 < n && is_arabic_letter(chars[j + 1])))
            {
                j += 1;
            }
            let origin: Vec<usize> = (i..j).collect();
            let (run, run_i) = rev_indexed(&chars[i..j], &origin);
            out.extend(run);
            out_i.extend(run_i);
            i = j;
        } else {
            out.push(chars[i]);
            out_i.push(i);
            i += 1;
        }
    }
    (out, out_i)
}

/// The list marker Claude put in front of a line, with the blank after it.
///
/// Claude reverses an item's text and then adds `1. `, `- ` or `● ` on the
/// left, so the marker is the logical start and not the end of the sentence.
/// A sentence ending in `1.` cannot be taken for one: it arrives as `.1`.
/// The input box is not a list: see [`restore_field_map`].
fn list_marker(chars: &[char]) -> Option<(usize, usize)> {
    let from = chars.iter().position(|c| *c != ' ')?;
    let mut to = from;
    // `● 1. ` when an answer opens with a list
    while let Some(len) = one_marker(&chars[to..]) {
        to += len;
    }
    (to > from).then_some((from, to))
}

/// Length of the marker `chars` starts with, its blank included.
fn one_marker(chars: &[char]) -> Option<usize> {
    let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    let len = match chars.get(digits)? {
        '.' | ')' if (1..=3).contains(&digits) => digits + 1,
        '-' | '*' | '•' | '◦' | '▪' | '●' | '⏺' if digits == 0 => 1,
        _ => return None,
    };
    (chars.get(len) == Some(&' ')).then_some(len + 1)
}

/// Convert Claude's visual line to logical, and record where each output
/// char sat in `text`. Mouse hit-testing needs the index: the shaped glyph
/// is in restored order, the grid cell is still Claude's visual column.
/// None = leave unchanged.
pub fn restore_bidi_map(text: &str) -> Option<(String, Vec<usize>)> {
    restore_row_map(text, &[])
}

/// [`restore_bidi_map`] for a row that may belong to a table, whose
/// borders are at `rule` ([`crate::bidi_table::nearest_rule`]).
pub fn restore_row_map(text: &str, rule: &[usize]) -> Option<(String, Vec<usize>)> {
    let chars: Vec<char> = text.chars().collect();
    if let Some(order) = crate::bidi_table::logical_order(&chars, rule) {
        return Some((order.iter().map(|&i| chars[i]).collect(), order));
    }
    restore_map(text, true)
}

/// [`restore_bidi_map`] for one field of a row laid out in columns, which
/// starts at grid column `col`. A field starts at its first letter, except
/// in Claude's input box, where it starts at the caret's blank. A dash on
/// the left is the end of what is being typed there, not a list marker.
pub fn restore_field_map(text: &str, col: usize) -> Option<(String, Vec<usize>)> {
    restore_map(text, col == 0 || !text.starts_with(' '))
}

fn restore_map(text: &str, markers: bool) -> Option<(String, Vec<usize>)> {
    let chars: Vec<char> = text.chars().collect();
    if line_is_rtl_visual(text) {
        if let Some((from, to)) = markers.then(|| list_marker(&chars)).flatten() {
            // marker, item, margin: the margin ends up past the text, where
            // reversing the whole line puts it too
            let (item, item_i) = unbidi_indexed(&chars[to..]);
            let order = (from..to)
                .chain(item_i.into_iter().map(|i| i + to))
                .chain(0..from);
            let mut out: String = chars[from..to].iter().collect();
            out.extend(item);
            out.extend(&chars[..from]);
            return Some((out, order.collect()));
        }
        let (out, idx) = unbidi_indexed(&chars);
        return Some((out.into_iter().collect(), idx));
    }
    if chars.iter().copied().any(is_arabic_letter) {
        let (out, idx) = reverse_arabic_indexed(&chars);
        return Some((out.into_iter().collect(), idx));
    }
    None
}

/// Convert Claude's visual line to logical. None = leave unchanged.
#[cfg(test)]
pub fn restore_bidi_line(text: &str) -> Option<String> {
    restore_bidi_map(text).map(|(s, _)| s)
}

/// The characters of a text line with their grid columns, wide characters
/// aside: a table with those falls back to its padding.
pub fn columns(line: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    line.chars().filter(|c| !is_combining(*c)).enumerate()
}

/// A whole copied block (selection in Claude mode): restore each line, so
/// pasted text is logical-order Arabic, not Claude's visual order.
pub fn restore_block(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    (0..lines.len())
        .map(|i| {
            let rule = crate::bidi_table::nearest_rule(lines.len(), i, |i| columns(lines[i]));
            restore_row_map(lines[i], &rule).map_or_else(|| lines[i].to_string(), |(s, _)| s)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Is the command that entered the alternate screen Claude itself? Other
/// full-screen tools (vim, less, htop) emit LOGICAL Arabic and must NOT be
/// reversed. Matches the INVOKED PROGRAM (basename, extension stripped),
/// allowing runners: `claude`, `npx claude`, `C:\...\claude.exe` match;
/// `vim claude.py` and `git log claude` do not.
pub fn cmd_is_claude(cmd: &str) -> bool {
    fn prog(tok: &str) -> String {
        let base = tok
            .trim_matches(|c| c == '"' || c == '\'')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        for ext in [".exe", ".cmd", ".bat", ".ps1"] {
            if let Some(s) = base.strip_suffix(ext) {
                return s.to_string();
            }
        }
        base
    }
    let mut toks = cmd.split_whitespace();
    let Some(first) = toks.next() else {
        return false;
    };
    let first = prog(first);
    if first == "claude" {
        return true;
    }
    const RUNNERS: &[&str] = &[
        "&", "npx", "npm", "pnpm", "bun", "node", "py", "python", "python3", "uv", "uvx",
    ];
    RUNNERS.contains(&first.as_str()) && toks.any(|t| prog(t) == "claude")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The caret of the input box and a typed space, then the dash typed
    /// before it: the same characters as a list item with its margin.
    #[test]
    fn a_dash_typed_after_arabic_is_no_list_marker() {
        for (sent, logical) in [(" - ابحرم", "مرحبا - "), ("  - ابحرم", "مرحبا -  ")]
        {
            assert_eq!(restore_field_map(sent, 2).unwrap().0, logical);
        }
        let item = "  - ابحرم";
        assert_eq!(restore_field_map(item, 0).unwrap().0, "- مرحبا  ");
        assert_eq!(restore_field_map("- ابحرم", 5).unwrap().0, "- مرحبا");
    }

    /// Rows as Claude Code 2.1.358 sent them.
    #[test]
    fn a_list_marker_stays_at_the_start_of_its_item() {
        for (sent, logical) in [
            ("  1. .ىلوألا ةذفانلا حتفا", "1. افتح النافذة الأولى.  "),
            ("  - .حضاو يبرعلا طخلا", "- الخط العربي واضح.  "),
            ("● .ةبرجتلل زهاج صنلا", "● النص جاهز للتجربة."),
            ("12. test ابحرم", "12. مرحبا test"),
            ("● 1. ابحرم", "● 1. مرحبا"),
            // the end of a sentence, not a marker
            (".1 مقر", "رقم 1."),
            ("2026 ماع", "عام 2026"),
        ] {
            let (text, order) = restore_bidi_map(sent).unwrap();
            assert_eq!(text, logical, "{sent:?}");
            let chars: Vec<char> = sent.chars().collect();
            let mapped: String = order.iter().map(|&i| chars[i]).collect();
            assert_eq!(mapped, logical, "the index map of {sent:?}");
            let mut all = order;
            all.sort_unstable();
            assert!(all.into_iter().eq(0..chars.len()), "{sent:?}");
        }
    }

    #[test]
    fn restoration_keeps_a_permutation_for_repeated_letters_and_marks() {
        for text in [
            "ابحرم",
            "ملس ملس",
            "مَّلَس",
            "quoted ملس then ملس",
            "txt.1 رابتخا 123",
        ] {
            let (restored, order) = restore_bidi_map(text).unwrap();
            assert_eq!(Some(restored.clone()), restore_bidi_line(text));
            let chars: Vec<_> = text.chars().collect();
            assert_eq!(
                order.iter().map(|&i| chars[i]).collect::<String>(),
                restored
            );
            let mut indices = order;
            indices.sort_unstable();
            assert_eq!(indices, (0..chars.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn pure_arabic_round_trips() {
        // what Claude emits (visual) restores to logical
        assert_eq!(restore_bidi_line("ابحرم").as_deref(), Some("مرحبا"));
        // and reversing logical twice is identity
        assert_eq!(
            unbidi_rtl_line(&rev_clusters("مرحبا بالعالم")),
            "مرحبا بالعالم"
        );
    }

    #[test]
    fn digits_keep_their_order() {
        // logical "رقم ١٧٥": digits are a weak-LTR island inside the RTL line
        assert_eq!(unbidi_rtl_line("١٧٥ مقر"), "رقم ١٧٥");
    }

    #[test]
    fn ltr_islands_survive() {
        // an RTL-base line quoting a filename: the island must not flip
        let logical = "افتح ملف config.txt رجاء";
        // construct Claude's visual output: reverse all, islands stay LTR
        let visual = {
            let rev = rev_clusters(logical);
            // config.txt got reversed with everything; Claude keeps it LTR,
            // so un-reverse it in the constructed input
            rev.replace("txt.gifnoc", "config.txt")
        };
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    #[test]
    fn ltr_base_reverses_arabic_runs_in_place() {
        // EasyTer's canonical example: English line with a reversed Arabic tail
        assert_eq!(
            restore_bidi_line("What are you working on ؟كتدعاسم").as_deref(),
            Some("What are you working on مساعدتك؟")
        );
        assert_eq!(restore_bidi_line("pure english"), None);
    }

    #[test]
    fn combining_marks_travel_with_their_base() {
        // معاً = م ع ا + tanwin on the ا: reversal keeps the mark attached
        let logical = "\u{645}\u{639}\u{627}\u{64b}";
        let visual = rev_clusters(logical);
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    #[test]
    fn copied_blocks_restore_line_by_line() {
        let block = "ابحرم\nplain english\nWhat are you working on ؟كتدعاسم";
        assert_eq!(
            restore_block(block),
            "مرحبا\nplain english\nWhat are you working on مساعدتك؟"
        );
    }

    /// `tests/fixtures/bidi_cases.json` is published as a language-agnostic
    /// corpus (shared with other terminals) and was generated FROM this
    /// module. Nothing re-checked it after that: a change here would leave
    /// the corpus quietly wrong. Every pair must still round-trip.
    #[test]
    fn the_published_fixture_corpus_still_round_trips() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bidi_cases.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture corpus present");
        let v: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let cases = v["cases"].as_array().expect("cases array");
        assert!(cases.len() >= 6, "corpus shrank to {} cases", cases.len());
        for c in cases {
            let name = c["name"].as_str().unwrap_or("?");
            let logical = c["logical"].as_str().expect("logical");
            let visual = c["visual"].as_str().expect("visual");
            let got = restore_bidi_line(visual).unwrap_or_else(|| visual.to_string());
            assert_eq!(got, logical, "fixture {name}: visual -> logical drifted");
            let mapped = restore_bidi_map(visual)
                .map(|r| r.0)
                .unwrap_or_else(|| visual.to_string());
            assert_eq!(
                mapped, logical,
                "fixture {name}: mapped restoration drifted"
            );
            // the codepoint listings must describe the strings they sit beside
            let cps = |s: &str| {
                s.chars()
                    .map(|ch| format!("{:04X}", ch as u32))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            assert_eq!(
                cps(logical),
                c["logical_codepoints"].as_str().unwrap_or(""),
                "{name}"
            );
            assert_eq!(
                cps(visual),
                c["visual_codepoints"].as_str().unwrap_or(""),
                "{name}"
            );
        }
        let ml = &v["multiline_case"];
        assert_eq!(
            restore_block(ml["visual_block"].as_str().unwrap()),
            ml["logical_block"].as_str().unwrap()
        );
        let pg = &v["program_gating"];
        for m in pg["matches"].as_array().unwrap() {
            assert!(cmd_is_claude(m.as_str().unwrap()), "should match: {m}");
        }
        for m in pg["does_not_match"].as_array().unwrap() {
            assert!(!cmd_is_claude(m.as_str().unwrap()), "should not match: {m}");
        }
    }

    #[test]
    fn restore_map_points_each_output_char_at_its_source() {
        // visual "ابحرم" restores to logical "مرحبا"; every output char is
        // one of the input chars, not a new one, and the map round-trips.
        let visual = "ابحرم";
        let (out, idx) = restore_bidi_map(visual).unwrap();
        assert_eq!(out, "مرحبا");
        let src: Vec<char> = visual.chars().collect();
        let rebuilt: String = idx.iter().map(|&i| src[i]).collect();
        assert_eq!(rebuilt, out);
        // the displayed-left char after cosmic re-shapes this is ا, which
        // Claude stored at column 0
        assert_eq!(idx[idx.len() - 1], 0);
        // and م, stored at the last visual column, leads the logical line
        assert_eq!(idx[0], 4);

        // an LTR sentence with an Arabic tail: the English stays put
        let mixed = "What are you working on ؟كتدعاسم";
        let (out, idx) = restore_bidi_map(mixed).unwrap();
        assert_eq!(out, "What are you working on مساعدتك؟");
        let src: Vec<char> = mixed.chars().collect();
        let rebuilt: String = idx.iter().map(|&i| src[i]).collect();
        assert_eq!(rebuilt, out);
        assert!(idx.len() == src.len());
    }

    #[test]
    fn claude_detection_matches_easyter_spec() {
        assert!(cmd_is_claude("claude"));
        assert!(cmd_is_claude("claude --continue"));
        assert!(cmd_is_claude("npx claude"));
        assert!(cmd_is_claude(r#""C:\tools\claude.exe" chat"#));
        assert!(cmd_is_claude("& C:\\Users\\x\\claude.cmd"));
        assert!(!cmd_is_claude("vim claude.py"));
        assert!(!cmd_is_claude("less claude.txt"));
        assert!(!cmd_is_claude("git log claude"));
        assert!(!cmd_is_claude(""));
        assert!(!cmd_is_claude("htop"));
    }

    #[test]
    fn arabic_base_survives_a_long_latin_island() {
        let visual = "ملاع Windows Terminal 123 ابحرم";
        assert_eq!(
            restore_bidi_line(visual).as_deref(),
            Some("مرحبا Windows Terminal 123 عالم")
        );
        assert_eq!(
            restore_bidi_map(visual).unwrap().0,
            "مرحبا Windows Terminal 123 عالم"
        );
        assert!(!line_is_rtl_visual("Hello ابحرم Windows Terminal"));
    }

    /// Claude Code's own output (as captured in Bayan, Nov 2026): a path
    /// whose folders are Arabic arrives as an LTR line with each Arabic
    /// word reversed in place. Counting letters (38 Arabic, 1 Latin) called
    /// it RTL, reversed the whole line, and every folder name read
    /// backwards on screen. An LTR line's visual left edge is its logical
    /// start, so a line that starts Latin with Arabic glued straight onto
    /// it (`D:\` + word) is that LTR line.
    fn rev(s: &str) -> String {
        s.chars().rev().collect()
    }

    #[test]
    fn a_path_with_arabic_folders_keeps_its_ltr_base() {
        let logical = r"❯ D:\الكتابة\إلينتور_ملحقات\01_المكتبة_والمراجع\03_المكتبة";
        let visual = format!(
            r"❯ D:\{}\{}_{}\01_{}_{}\03_{}",
            rev("الكتابة"),
            rev("إلينتور"),
            rev("ملحقات"),
            rev("المكتبة"),
            rev("والمراجع"),
            rev("المكتبة")
        );
        assert!(!line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
        assert_eq!(restore_bidi_map(&visual).unwrap().0, logical);
    }

    #[test]
    fn a_command_line_with_an_arabic_path_keeps_its_ltr_base() {
        let logical = r"  └ $ $p = 'D:\الكتابة\إلينتور_ملحقات'; Test-Path -LiteralPat";
        let visual = format!(
            r"  └ $ $p = 'D:\{}\{}_{}'; Test-Path -LiteralPat",
            rev("الكتابة"),
            rev("إلينتور"),
            rev("ملحقات")
        );
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
        // Latin at BOTH edges: an RTL line would end (visually) on its
        // Arabic logical start, so this cannot be one however Arabic it is
        let cd = format!(r"$ cd D:\{}\{} && ls", rev("الكتابة"), rev("الفصول"));
        assert!(!line_is_rtl_visual(&cd));
    }

    /// Glued by punctuation, not a path separator: an Arabic sentence whose
    /// logical end is `:config.json` is still RTL, so the colon is no glue.
    #[test]
    fn arabic_prose_glued_to_code_by_punctuation_stays_rtl() {
        let logical = "افتح ملف الإعدادات:config.json";
        let visual = format!(
            "config.json:{} {} {}",
            rev("الإعدادات"),
            rev("ملف"),
            rev("افتح")
        );
        assert!(line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    /// The other side of the rule: an Arabic sentence that ENDS with code
    /// starts with that code on screen, separated by a space. Still RTL.
    #[test]
    fn arabic_prose_ending_in_code_stays_rtl() {
        let logical = "استخدم الأمر git status";
        let visual = format!("git status {} {}", rev("الأمر"), rev("استخدم"));
        assert!(line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }
}

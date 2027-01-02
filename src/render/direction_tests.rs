//! Rows as they are drawn, left to right, beside the rows as they are stored.

use super::*;

const ROWS_SHOWN: usize = 6;

/// The visible rows of `text` in a pane of `cols` columns.
fn drawn(text: &str, cols: usize, alt: bool) -> Vec<String> {
    let (r, t, rect, _) = painted(text, cols, alt);
    (0..ROWS_SHOWN - 1)
        .map(|y| r.visual_row(rect, y, &t))
        .collect()
}

type Screen = Term<alacritty_terminal::event::VoidListener>;

fn painted(text: &str, cols: usize, alt: bool) -> (Renderer, Screen, Rect, Vec<Vertex>) {
    let rows = ROWS_SHOWN;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols, rows };
    let mut t = Term::new(
        alacritty_terminal::term::Config::default(),
        &size,
        alacritty_terminal::event::VoidListener,
    );
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    if alt {
        parser.advance(&mut t, b"\x1b[?1049h");
    }
    parser.advance(&mut t, text.as_bytes());
    // the cursor's own row is laid out for typing
    parser.advance(&mut t, b"\x1b[6;1H");
    let rect = (
        0,
        0,
        (r.cell_w * cols as f32).ceil() as i32,
        (r.cell_h * rows as f32).ceil() as i32,
    );
    let mut out = Vec::new();
    r.draw_pane(&mut out, &super::paragraph_align::pane_view(rect, true), &t);
    (r, t, rect, out)
}

/// Logical, then as drawn.
const ROWS: &[(&str, &str)] = &[
    (
        "افتح الملف README ثم احفظ التغييرات",
        "تارييغتلا ظفحا مث README فلملا حتفا",
    ),
    ("$ مرحبا README", "$ README ابحرم"),
    ("~/مشاريع $ echo مرحبا", "~/عيراشم $ echo ابحرم"),
    (
        r#"C:\مشاريع> مرحبا README ثم"#,
        r#"C:\عيراشم> مث README ابحرم"#,
    ),
    (
        r#"PS C:\work> افتح README ثم احفظ"#,
        r#"PS C:\work> ظفحا مث README حتفا"#,
    ),
    ("Read مرحبا in README", "Read ابحرم in README"),
    (
        "- طرس (Tirs): a written page or parchment, plural طروس.",
        "- سرط (Tirs): a written page or parchment, plural سورط.",
    ),
    (
        "العربية is a right-to-left language",
        "ةيبرعلا is a right-to-left language",
    ),
    (
        "README هو الملف الذي يشرح المشروع كله للزائر الجديد",
        "ديدجلا رئازلل هلك عورشملا حرشي يذلا فلملا وه README",
    ),
    ("echo مرحبا بالعالم يا صديقي", "echo يقيدص اي ملاعلاب ابحرم"),
    ("شغّل cargo test", "cargo test لغّش"),
    ("افتح Visual Studio Code", "Visual Studio Code حتفا"),
    ("الاسم: John Smith", "John Smith :مسالا"),
    ("3 كتب جديدة", "ةديدج بتك 3"),
    ("1. أولا", "الوأ .1"),
    ("12:نص عربي", "12:يبرع صن"),
    (
        "903,الحلل السندسية (الجزء الثالث),شكيب أرسلان,1,2014,46",
        "903,)ثلاثلا ءزجلا( ةيسدنسلا للحلا,نالسرأ بيكش,1,2014,46",
    ),
    ("id;الاسم;city", "id;مسالا;city"),
    ("3,أولا, ثم ثانيا", "ايناث مث ,الوأ,3"),
    ("تقرير.pdf", "ريرقت.pdf"),
    (
        r#""ملف.txt" 12L, 300B written"#,
        r#""فلم.txt" 12L, 300B written"#,
    ),
    ("مجلد/README.md", "دلجم/README.md"),
    (
        "تقرير.pdf  صورة.png  بسملة.txt    main.rs",
        "ريرقت.pdf  ةروص.png  ةلمسب.txt    main.rs",
    ),
    (
        "d----          28/12/2026     8:52 PM                مشاريع",
        "d----          28/12/2026     8:52 PM                عيراشم",
    ),
    (
        "2026-12-28 20:52:05 [WARN] فرق في رصيد الصفحة #141 بمقدار 0.05 SAR",
        "2026-12-28 20:52:05 [WARN] SAR 0.05 رادقمب #141 ةحفصلا ديصر يف قرف",
    ),
    (
        "20:52:05 [ERROR] فشل قراءة الملف",
        "20:52:05 [ERROR] فلملا ةءارق لشف",
    ),
    ("10:30 صباحا", "احابص 10:30"),
    (
        "[main a3f9c21] إصلاح مشكلة API في لوحة التحكم",
        "[main a3f9c21] مكحتلا ةحول يف API ةلكشم حالصإ",
    ),
    (
        "a1b2c3d إصلاح مشكلة API في لوحة التحكم",
        "a1b2c3d مكحتلا ةحول يف API ةلكشم حالصإ",
    ),
    (
        "error: لم يتم العثور على الملف 'main.rs' (السطر ٤٢ من 128)",
        "error: )128 نم ٤٢ رطسلا( 'main.rs' فلملا ىلع روثعلا متي مل",
    ),
    (
        "warning: الملف README غير موجود في المجلد src",
        "warning: src دلجملا يف دوجوم ريغ README فلملا",
    ),
    (
        r#"git commit -m "إصلاح API في لوحة التحكم""#,
        r#"git commit -m "مكحتلا ةحول يف API حالصإ""#,
    ),
    (
        "src/main.rs:42:    // تعليق عربي README ثم نص",
        "src/main.rs:42:    // صن مث README يبرع قيلعت",
    ),
    (
        "+    // تعليق عربي README ثم نص",
        "+    // صن مث README يبرع قيلعت",
    ),
    (
        r#"    print("مرحبا README بك")"#,
        r#"print("كب README ابحرم")"#,
    ),
    (
        "<title>مرحبا README بك</title>",
        "<title>كب README ابحرم</title>",
    ),
    ("[x] مهمة ثانية", "ةيناث ةمهم ]x["),
    ("[ ] مهمة أولى", "ىلوأ ةمهم ] ["),
    (
        "- [x] أضف ملف README ثم احفظ",
        "ظفحا مث README فلم فضأ ]x[ -",
    ),
    ("قال (نعم) ثم [لا]", "]ال[ مث )معن( لاق"),
    ("رمز `│` في النص", "صنلا يف `│` زمر"),
    ("12 │ نص عربي README ثم", "12 │ مث README يبرع صن"),
    ("│ مؤانسة     │ والمؤانسة» │", "│ ةسناؤم     │ »ةسناؤملاو│"),
];

#[test]
fn rows_read_in_their_own_direction() {
    let mut wrong = String::new();
    for (text, want) in ROWS {
        let got = drawn(text, 120, false).swap_remove(0);
        if got != *want {
            wrong += &format!("{text}\n  want {want}\n  got  {got}\n");
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// Columns are told by blanks of any colour: a striped table, a selected row.
#[test]
fn a_coloured_gap_keeps_its_columns() {
    for alt in [false, true] {
        for (open, close) in [
            ("", ""),
            ("\x1b[48;2;200;0;0m", "\x1b[0m"),
            ("\x1b[7m", "\x1b[0m"),
        ] {
            let gap = format!("الطرفية عليكم{open}   {close}مشكل README هنا");
            let whole = format!("{open}الطرفية عليكم   مشكل README هنا{close}");
            for text in [gap, whole] {
                let row = drawn(&text, 50, alt).swap_remove(0);
                let want = "مكيلع ةيفرطلا   انه README لكشم";
                assert_eq!(row, want, "alternate screen: {alt}, {text:?}");
            }
        }
    }
}

/// The pane does not show through between the fields of a coloured row.
#[test]
fn a_coloured_row_has_no_seams() {
    let text = "\x1b[48;2;200;0;0mسارة خالد    جدة    مشكل README \x1b[0m";
    let cells = "سارة خالد    جدة    مشكل README ".chars().count();
    for alt in [false, true] {
        let (r, _, _, out) = painted(text, 50, alt);
        let mut spans: Vec<(i32, i32)> = (out.chunks(6))
            .filter(|q| q[0].uv == q[4].uv && q[0].color == c4((200, 0, 0), 255))
            .map(|q| (q[0].pos[0] as i32, q[4].pos[0] as i32))
            .collect();
        spans.sort_unstable();
        let mut covered = 0;
        for (left, right) in spans {
            assert!(left <= covered, "a seam at {covered}, alternate: {alt}");
            covered = covered.max(right);
        }
        assert_eq!(covered, (r.cell_w * cells as f32).round() as i32);
    }
}

/// An editor's line number is told by its colour, and stays at the left.
#[test]
fn a_line_number_keeps_its_column_beside_arabic() {
    for alt in [false, true] {
        let row = drawn("\x1b[90m 12 \x1b[0mافتح README ثم", 40, alt).swap_remove(0);
        assert_eq!(row, "12 مث README حتفا", "alternate screen: {alt}");
    }
}

/// Vim sends the shape of each letter, and the row reads like any other.
#[test]
fn shaped_arabic_is_drawn_like_the_letters() {
    let plain = drawn("مرحبا README", 40, true);
    let shaped = drawn("\u{fee3}\u{fead}\u{fea3}\u{fe92}\u{fe8e} README", 40, true);
    assert_eq!(plain, shaped);
}

/// `error:` opens the row from the left, and the Arabic after it goes on from
/// the right edge of the next one.
#[test]
fn a_wrapped_message_goes_on_from_the_right() {
    let text = "error: لم يتم العثور على الملف README في المجلد الرئيسي";
    let rows = drawn(text, 34, false);
    assert!(rows[0].starts_with("error: "), "{rows:?}");
    assert!(rows[1].starts_with("يسيئرلا"), "{rows:?}");
    assert!(rows[1].ends_with("يف DME"), "{rows:?}");
}

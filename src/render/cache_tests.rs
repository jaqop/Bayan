use super::*;
use std::time::Instant;

fn test_renderer() -> Renderer {
    Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0)
}

#[test]
fn arabic_counted_nouns_agree() {
    // "3 سطراً" is wrong Arabic, and an Arabic-first terminal has no
    // excuse for it: 1 and 2 take their own forms, 3-10 the plural,
    // 11 and above the accusative singular.
    assert_eq!(arabic_lines(1), "سطراً واحداً");
    assert_eq!(arabic_lines(2), "سطرين");
    assert_eq!(arabic_lines(3), "3 أسطر");
    assert_eq!(arabic_lines(10), "10 أسطر");
    assert_eq!(arabic_lines(11), "11 سطراً");
    assert_eq!(arabic_lines(293), "293 سطراً");
    assert_eq!(arabic_chars(2), "حرفين");
    assert_eq!(arabic_chars(7), "7 أحرف");
    assert_eq!(arabic_chars(293), "293 حرفاً");
}

/// The family each glyph of a terminal run was drawn with, paired with
/// whether that glyph's text is Arabic.
fn glyph_families(r: &mut Renderer, text: &str) -> Vec<(String, bool)> {
    let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], false);
    let run = r.cache_hot.get(&key).expect("shaped");
    let db = r.font_system.db();
    run.buffer
        .layout_runs()
        .flat_map(|lr| lr.glyphs.iter())
        .map(|g| {
            let fam = db
                .face(g.font_id)
                .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
                .unwrap_or_default();
            (fam, text[g.start..g.end].chars().any(is_arabic))
        })
        .collect()
}

#[test]
fn the_arabic_font_setting_draws_terminal_arabic_and_only_arabic() {
    let cfg = crate::config::UserConfig {
        arabic_font: Some("Amiri".into()),
        ..Default::default()
    };
    let mut r = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r.arabic_family(), Some("Amiri"));
    let glyphs = glyph_families(&mut r, "echo مرحبا");
    assert!(glyphs.iter().any(|(_, ar)| *ar), "no Arabic glyphs shaped");
    for (fam, arabic) in &glyphs {
        if *arabic {
            assert_eq!(fam, "Amiri", "Arabic drawn with {fam}");
        } else {
            assert_ne!(fam, "Amiri", "Latin text left the terminal font");
        }
    }
    // a name that is not installed is Auto, not a broken font
    let stale = crate::config::UserConfig {
        arabic_font: Some("No Such Font 123".into()),
        ..Default::default()
    };
    assert_eq!(Renderer::new(1.0, &stale, 0.0).arabic_family(), None);
}

/// Logical endpoints of an aligned terminal row: x of the first char,
/// x of the last char, natural width, whether the paragraph is RTL,
/// and how many .notdef glyphs were produced.
fn arabic_row_shape(r: &mut Renderer, text: &str) -> (f32, f32, f32, bool, usize) {
    let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], true);
    let shaped = r.cache_hot.get(&key).expect("shaped");
    let buf = &shaped.buffer;
    let hl = |b0: usize, b1: usize| -> f32 {
        for run in buf.layout_runs() {
            if let Some((x, _)) = run
                .highlight(
                    cosmic_text::Cursor::new(0, b0),
                    cosmic_text::Cursor::new(0, b1),
                )
                .next()
            {
                return x;
            }
        }
        panic!("no highlight for byte range {b0}..{b1}");
    };
    let first_len = text.chars().next().expect("text").len_utf8();
    let last_len = text.chars().next_back().expect("text").len_utf8();
    let notdef = buf
        .layout_runs()
        .flat_map(|run| run.glyphs.iter())
        .filter(|glyph| glyph.glyph_id == 0)
        .count();
    (
        hl(0, first_len),
        hl(text.len() - last_len, text.len()),
        shaped.natw,
        buf.is_rtl(0) == Some(true),
        notdef,
    )
}

/// A font-size reload rebuilds the renderer. The one already drawing
/// keeps its Arabic fallback and the row it has shaped; the replacement
/// shapes that row again at the new size, still RTL, still Amiri.
#[test]
fn font_size_reload_reshapes_an_arabic_row_without_changing_bidi_or_fallback() {
    let before = crate::config::UserConfig {
        font_size: Some(16.0),
        arabic_font: Some("Amiri".into()),
        bidi: Some(crate::config::BidiConfig {
            honor_bdsm: false,
            mode: crate::bidi_ctl::BidiReorder::Full,
        }),
        ..Default::default()
    };
    let before_bytes = crate::config::encode(&before).unwrap();
    let mut live = Renderer::new(1.0, &before, 0.0);
    assert_eq!(live.arabic_family(), Some("Amiri"));
    let text = "مرحبا";
    let old = arabic_row_shape(&mut live, text);
    let (old_first, old_last, old_w, old_rtl, old_notdef) = old;
    assert!(old_rtl, "مرحبا is an RTL paragraph");
    assert!(
        old_first > old_last,
        "logical start x {old_first} is not right of the logical end {old_last}"
    );
    assert_eq!(
        old_notdef, 0,
        "Arabic fell through to .notdef before the reload"
    );
    assert!(old_w > 0.0);

    let after = crate::config::UserConfig {
        font_size: Some(28.0),
        ..before.clone()
    };
    let next = crate::config::encode(&after).unwrap();
    let msg = crate::config_watch::reload_from_bytes(before, &before_bytes, &next)
        .expect("a font-size change reloads");
    let crate::config_watch::ReloadMsg::Applied {
        config,
        plan,
        deferred,
        ..
    } = msg
    else {
        panic!("font-size reload was rejected");
    };
    assert!(plan.font);
    assert!(deferred.is_empty());
    assert_eq!(config.font_size, Some(28.0));
    assert_eq!(config.arabic_font.as_deref(), Some("Amiri"));
    assert!(
        !config.honor_bdsm(),
        "the reload must not flip the BiDi policy back to the default"
    );

    // The renderer that is mid-frame is not retargeted: same fallback,
    // same shaped row.
    assert_eq!(live.arabic_family(), Some("Amiri"));
    assert_eq!(arabic_row_shape(&mut live, text), old);

    let mut replaced = Renderer::new(1.0, &config, 0.0);
    assert_eq!(replaced.arabic_family(), Some("Amiri"));
    assert!(
        replaced.cell_h > live.cell_h,
        "the replacement is built at the new size"
    );
    let (new_first, new_last, new_w, new_rtl, new_notdef) = arabic_row_shape(&mut replaced, text);
    assert!(new_rtl);
    assert!(
        new_first > new_last,
        "re-shaped row is still RTL: start {new_first}, end {new_last}"
    );
    assert_eq!(new_notdef, 0);
    assert!(
        new_w > old_w,
        "the row was shaped again at 28pt ({new_w}) rather than reused at 16pt ({old_w})"
    );
    let families = {
        let key = replaced.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], true);
        let shaped = replaced.cache_hot.get(&key).expect("shaped");
        let db = replaced.font_system.db();
        shaped
            .buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .map(|glyph| {
                db.face(glyph.font_id)
                    .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
    };
    assert!(!families.is_empty());
    assert!(
        families.iter().all(|family| family == "Amiri"),
        "Arabic fallback changed across the reload: {families:?}"
    );
}

/// x of every glyph in a shaped run, relative to where it is drawn.
fn glyph_xs(r: &mut Renderer, text: &str, align_left: bool) -> (Vec<f32>, f32) {
    let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], align_left);
    let run = r.cache_hot.get(&key).expect("shaped");
    let xs = run
        .buffer
        .layout_runs()
        .flat_map(|lr| lr.glyphs.iter())
        .map(|g| g.x)
        .collect();
    (xs, run.natw)
}

#[test]
fn error_detail_wraps_to_measured_width_and_preserves_line_breaks() {
    let mut r = test_renderer();
    let fg = r.fg;
    let width = r.measure(&[Seg::plain("first second", fg)], true).ceil();
    let rows = r.wrap_error_detail(
        "first second third\nFix config.json and restart Bayan\nإعداداتبيانإعداداتبيان",
        width,
    );
    assert_eq!(&rows[..2], &["first second", "third"]);
    assert_eq!(rows[2], "Fix");
    assert_eq!(
        rows[2..].join("").replace(' ', ""),
        "Fixconfig.jsonandrestartBayanإعداداتبيانإعداداتبيان"
    );
    assert!(rows
        .iter()
        .all(|row| r.measure(&[Seg::plain(*row, fg)], true) <= width));
}

#[test]
fn an_all_arabic_value_is_drawn_inside_its_measured_width() {
    // the settings values («تلقائي» on the Arabic-font row) shape left-
    // aligned; an RTL paragraph shaped without it sits at the far end
    // of the 1,000,000 px buffer, which is how that row went blank
    let mut r = test_renderer();
    let (xs, natw) = glyph_xs(&mut r, "تلقائي", true);
    assert!(!xs.is_empty() && natw > 0.0);
    // half a pixel of slack: advances round to 1/64 px, so an RTL line's
    // last glyph can start a few 64ths left of zero. That draws in the
    // same pixel; the bug this guards puts it a million pixels away.
    assert!(
        xs.iter().all(|&x| (-0.5..=natw + 0.5).contains(&x)),
        "{xs:?} vs {natw}"
    );
    let (far, _) = glyph_xs(&mut r, "تلقائي", false);
    assert!(
        far.iter().all(|&x| x > 10_000.0),
        "the cause, pinned: {far:?}"
    );
}

#[test]
fn font_lists_find_arabic_fonts_and_every_installed_monospace() {
    let r = test_renderer();
    let db = r.font_system.db();
    // the bundled Amiri and Kawkab Mono are always Arabic choices;
    // nonsense never is
    assert!(face_covers_arabic(db, "Amiri"));
    assert!(face_covers_arabic(db, "Kawkab Mono"));
    assert!(!face_covers_arabic(db, "No Such Font 123"));
    let arabic = r.arabic_font_choices();
    assert!(arabic.iter().any(|f| f == "Amiri"));
    assert!(arabic.iter().any(|f| f == "Kawkab Mono"));
    assert!(arabic.iter().all(|f| listable_family(f)));
    let mut sorted = arabic.clone();
    sorted.dedup();
    assert_eq!(sorted.len(), arabic.len(), "duplicates in the Arabic list");
    // the cycler: known candidates first in preference order, no
    // duplicates, the current family always present
    let mono = r.font_choices();
    assert!(mono.contains(&r.family().to_string()));
    let known: Vec<&String> = mono
        .iter()
        .filter(|f| FONT_CANDIDATES.contains(&f.as_str()))
        .collect();
    let expect: Vec<&str> = FONT_CANDIDATES
        .iter()
        .copied()
        .filter(|c| known.iter().any(|k| k == c))
        .collect();
    assert!(known.iter().map(|s| s.as_str()).eq(expect.iter().copied()));
    let mut uniq = mono.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), mono.len(), "duplicates in the font cycler");
}

#[test]
fn a_script_the_interface_font_lacks_gets_its_own_font_runs() {
    let runs = |t: &str| -> Vec<(String, bool)> {
        font_runs(t, ui_family)
            .into_iter()
            .map(|(r, f)| (t[r].to_string(), f.is_some()))
            .collect()
    };
    crate::lang::set(crate::lang::Lang::En);
    // the interface font has Arabic itself: one font for a mixed label
    assert_eq!(runs("Enter تأكيد"), vec![("Enter تأكيد".into(), false)]);
    assert_eq!(runs("設定"), vec![("設定".into(), true)]);
    assert_eq!(runs("フォント (大)"), {
        vec![("フォント (".into(), true), ("大)".into(), true)]
    });
    assert_eq!(
        runs("Enter 確認"),
        vec![("Enter ".into(), false), ("確認".into(), true)]
    );
    assert!(runs("").is_empty());
    // every byte is covered exactly once
    let t = "إضافة — Build 2";
    let covered: usize = font_runs(t, ui_family).iter().map(|(r, _)| r.len()).sum();
    assert_eq!(covered, t.len());
}

#[test]
fn a_short_name_is_whole_however_many_tabs_there_are() {
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
        r.use_ui_metrics(true);
        let titles = ["demo"; 30];
        let rects = r.tab_rects((1200.0 * scale) as usize, &titles, 3);
        assert!(rects.len() < titles.len(), "the bar is full");
        for (i, _, w) in rects {
            let room = r.title_room(w, i == 3, false) as f32;
            let quiet = r.fit_title("demo", (0, 0, 0), room);
            assert_eq!(quiet, "demo", "cut at {scale}");
            // a dot may cost letters, never the whole name
            let room = r.title_room(w, i == 3, true) as f32;
            assert!(r.fit_title("demo", (0, 0, 0), room).chars().count() > 2);
        }
    }
}

#[test]
fn a_tab_sized_for_its_title_draws_all_of_it() {
    // "Bayan" drew as "Baya" and "Desktop" as "Deskto": the title is now
    // fitted by its measured width, so a tab sized for it shows all of it
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
        r.use_ui_metrics(true);
        for title in ["Bayan", "sh", "Desktop", "Admin", "projects-2026", "مشروع"] {
            let tw = r.tab_width(title);
            let has_close = r.tab_has_close(tw);
            let avail = r.title_room(tw, has_close, false) as f32;
            assert_eq!(
                r.fit_title(title, (255, 255, 255), avail),
                title,
                "{title:?} cut at scale {scale} in a {tw}px tab"
            );
            // the busy-dot budget is the same helper, just tighter
            assert!(r.title_room(tw, has_close, true) <= r.title_room(tw, has_close, false));
        }
        // a title longer than its tab is cut with an ellipsis that fits
        let long = "a-very-long-directory-name-that-cannot-fit";
        let fitted = r.fit_title(long, (255, 255, 255), 120.0);
        assert!(fitted.ends_with('…') && fitted.chars().count() < long.chars().count());
        assert!(r.measure(&[Seg::plain(&fitted, (255, 255, 255))], true) <= 120.0);
        // a second fit must not walk prefixes back into the shaped cache
        let hot = r.cache_hot.len();
        assert_eq!(r.fit_title(long, (255, 255, 255), 120.0), fitted);
        assert_eq!(r.cache_hot.len(), hot, "the (title, avail) cache hit");
    }
}

#[test]
fn tabs_with_the_same_start_show_where_they_differ() {
    let mut r = test_renderer();
    r.use_ui_metrics(true);
    let fg = (255, 255, 255);
    let titles = ["project-folder-1", "project-folder-2", "notes-of-the-week"];
    let room = r.measure(&[Seg::plain("project…", fg)], true);
    let shown: Vec<_> = (0..3)
        .map(|i| r.fit_tab_title(i, &titles, fg, room))
        .collect();
    assert!(
        shown[0].starts_with('…') && shown[0].ends_with("-1"),
        "{shown:?}"
    );
    assert!(
        shown[1].starts_with('…') && shown[1].ends_with("-2"),
        "{shown:?}"
    );
    assert!(
        shown[2].starts_with("no") && shown[2].ends_with('…'),
        "{shown:?}"
    );
    for title in &shown {
        assert!(r.measure(&[Seg::plain(title.as_str(), fg)], true) <= room);
    }
    // with room for all of it nothing is cut
    assert_eq!(r.fit_tab_title(0, &titles, fg, 1000.0), titles[0]);
    // nor when the name itself ends in an ellipsis
    let dots = ["Build…", "Builder"];
    assert_eq!(r.fit_tab_title(0, &dots, fg, 1000.0), dots[0]);
    // the start is the first that fits: one more letter would not
    let more = format!(
        "…{}",
        &titles[0][titles[0].len() - shown[0].chars().count()..]
    );
    assert!(
        r.measure(&[Seg::plain(more.as_str(), fg)], true) > room,
        "{more}"
    );

    // the difference is far from the end: the text goes on from it
    let far = ["shop-api-server-main", "shop-web-server-main"];
    assert_eq!(differs_after(far[0], Some("shop-"), &far), Some(5));
    // already told apart, the same name twice, and one inside the other
    assert_eq!(differs_after(far[0], Some("shop-a"), &far), None);
    assert_eq!(differs_after("same", Some("sa"), &["same", "same"]), None);
    assert_eq!(differs_after("shop", Some("sh"), &["shop", "shop-2"]), None);
    assert_eq!(
        differs_after("shop-2", Some("sh"), &["shop", "shop-2"]),
        Some(4)
    );
    // a mark is not parted from its letter
    let marked = ["بب\u{64E}ج", "بب\u{64F}ج"];
    assert_eq!(differs_after(marked[0], Some("ب"), &marked), Some(1));
}

#[test]
fn a_fitted_title_does_not_split_a_combining_mark_from_its_letter() {
    let mut r = test_renderer();
    r.use_ui_metrics(true);
    // beh + fatha, then ASCII. The cut has to land on a cluster boundary.
    let title = "ب\u{064E}cdefghijklmnopqrstuvwxyz";
    let fg = (255, 255, 255);
    let chars: Vec<char> = title.chars().collect();
    let full_w = r.measure(&[Seg::plain(title, fg)], true);
    let check = |fitted: &str| {
        if fitted.is_empty() {
            return;
        }
        if let Some(prefix) = fitted.strip_suffix('…') {
            assert!(title.starts_with(prefix), "{fitted}");
            let k = prefix.chars().count();
            assert!(
                k > 0 && !is_combining_mark(chars[k]),
                "cut before a mark: {fitted:?}"
            );
        } else {
            assert_eq!(fitted, title);
        }
    };
    check(&r.fit_title(title, fg, full_w));
    let cut = r.fit_title(title, fg, (full_w * 0.45).max(1.0));
    assert!(cut.ends_with('…') || cut.is_empty(), "{cut}");
    check(&cut);
    assert_eq!(cluster_ends(&['ب', '\u{064E}', 'x']), vec![2, 3]);
}

/// The rows of a Lua script or of a plugin's command come wrapped. A row
/// cut at the card's edge would hide what the question is about.
#[test]
fn what_a_card_asks_to_run_is_never_cut() {
    for width in [500, 900, 1400] {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let row = "bayan.bind(\"ctrl+alt+g\", function() os.execute(\"x\") end)␊";
        r.draw_paste_guard(
            &mut Vec::new(),
            width,
            900,
            &PasteCard {
                lines: 1,
                chars: 56,
                reason: "config.lua",
                preview: &[row.into()],
                heading: Some("Run this Lua script?"),
                hint: None,
            },
        );
        let drawn: Vec<String> = (r.cache_hot.keys())
            .map(|k| k.0.iter().map(|s| s.text.as_str()).collect())
            .collect();
        assert!(drawn.iter().any(|t| t == row), "{width}: {drawn:?}");
        assert!(!drawn.iter().any(|t| t.contains('…')), "{width}");
    }
}

/// Trusting a folder is a choice: its sentence is read whole in every
/// language, at the narrowest panel there is, and a click anywhere on it
/// is a click on it.
#[test]
fn the_side_panels_question_is_never_cut() {
    use crate::side::{Hit, Kind, Row, Section};
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for lang in crate::lang::Lang::ALL {
        crate::lang::set(lang);
        let text = crate::lang::tr(
            "ثق بهذا المجلد واعرض تغييراته",
            "Trust this folder and show its changes",
        );
        let row = Row {
            name: text.into(),
            path: "C:\\shop".into(),
            depth: 0,
            kind: Kind::Trust,
        };
        r.wrap_side_sentence(170, &[row]);
        let lines = r.side_sentence.1.clone();
        let bare = |s: &str| s.split_whitespace().collect::<String>();
        assert_eq!(bare(&lines.concat()), bare(text), "{}", lang.id());
        r.use_ui_metrics(true);
        for line in &lines {
            assert!(r.measure(&[Seg::plain(line.as_str(), r.fg)], true) <= 150.0);
        }
        r.use_ui_metrics(false);
        let geo = r.side_geo(170, (900, 600), Section::Changes, false);
        let (x, y, _, h) = geo.row(0, 0);
        assert!(h >= lines.len() as i32 * r.ui_cell_h() as i32);
        let at = (f64::from(x + 20), f64::from(y + h - 3));
        let hit = geo.hit(Section::Changes, 1, 0, at.0, at.1);
        assert_eq!(hit, Some(Hit::Row(0)), "{}", lang.id());
    }
    crate::lang::set(crate::lang::Lang::Ar);
    r.wrap_side_sentence(170, &[]);
    assert!(r.side_sentence.1.is_empty());
}

#[test]
fn the_cockpit_keeps_the_chosen_tab_in_a_short_window() {
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for (fh, n) in [(300, 20), (900, 40), (900, 3), (120, 5)] {
        let (x, y, w, h) = r.cockpit_rect(900, fh, n);
        assert!(fh < 200 || y + h <= fh as i32, "{fh} {n}: {}", y + h);
        let shown = r.cockpit_shown(fh, n);
        for sel in 0..n {
            let first = r.cockpit_first(fh, n, sel);
            assert!((first..first + shown).contains(&sel), "{fh} {n} {sel}");
            let line = y + r.cockpit_head_h() + (sel - first) as i32 * r.cockpit_row_h();
            let at = (f64::from(x + w / 2), f64::from(line + 2));
            assert_eq!(r.cockpit_row_at(900, fh, (n, sel), at), Some(sel));
        }
    }
}

#[test]
fn a_wide_script_gets_a_tab_as_wide_as_its_name() {
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    assert_eq!(r.tab_width("项目文件夹"), r.tab_width("project-ab"));
}

#[test]
fn tab_width_follows_the_title_within_bounds() {
    let r = test_renderer();
    let short = r.tab_width("sh");
    let normal = r.tab_width("Admin");
    let huge = r.tab_width(&"x".repeat(200));
    // clamped at both ends
    assert_eq!(
        short,
        (r.ui_cell_w() * TAB_MIN_CELLS) as i32,
        "short titles hit the floor"
    );
    assert_eq!(
        huge,
        (r.ui_cell_w() * TAB_CELLS) as i32,
        "long titles hit the ceiling"
    );
    // and vary in between, which is the whole point of M26
    assert!(
        normal > short && normal < huge,
        "Admin={normal} short={short} huge={huge}"
    );
    // monotonic: a longer title is never narrower
    let mut last = 0;
    for n in 1..40 {
        let w = r.tab_width(&"x".repeat(n));
        assert!(w >= last, "width shrank at n={n}");
        last = w;
    }
    // the draw loop derives its truncation budget as (w / cell_w) - 4, so
    // the narrowest tab must still leave that positive
    assert!((short as f32 / r.cell_w) as usize > 4);
}

/// Same content -> same cached run (no re-shape); different colors or
/// styles are different runs (both bake into the shaped buffer).
#[test]
fn shaped_runs_are_cached_by_content_color_and_style() {
    let mut r = test_renderer();
    let a = [Seg::plain("hello بيان", FG)];
    let w1 = r.measure(&a, false);
    assert_eq!(r.cache_hot.len(), 1);
    let w2 = r.measure(&a, false);
    assert_eq!(r.cache_hot.len(), 1, "second measure must hit the cache");
    assert_eq!(w1, w2);
    let b = [Seg::plain("hello بيان", (0xff, 0, 0))];
    r.measure(&b, false);
    assert_eq!(r.cache_hot.len(), 2, "a different color is a new run");
    // bold is a different run too (and usually a different width)
    let bold = [Seg {
        text: "hello بيان".into(),
        fg: FG,
        style: ST_BOLD,
    }];
    r.measure(&bold, false);
    assert_eq!(r.cache_hot.len(), 3, "a different style is a new run");
    // alignment is part of the key too
    r.measure(&a, true);
    assert_eq!(r.cache_hot.len(), 4);
}

/// The generational cap keeps the hot set: overflow demotes, a hit on a
/// demoted run promotes it back instead of re-shaping.
#[test]
fn cache_overflow_keeps_the_working_set() {
    let mut r = test_renderer();
    let hot = [Seg::plain("keep me", FG)];
    r.measure(&hot, false);
    for i in 0..CACHE_CAP {
        r.measure(&[Seg::plain(format!("filler {i}"), FG)], false);
    }
    assert!(r.cache_hot.len() <= CACHE_CAP);
    // "keep me" was demoted to cold; hitting it promotes without growth
    let before = r.cache_hot.len();
    r.measure(&hot, false);
    assert_eq!(r.cache_hot.len(), before + 1);
}

/// Glyph IDs of a shaped run, in layout order.
fn glyph_ids(r: &mut Renderer, text: &str) -> Vec<u16> {
    let key = r.ensure_shaped(&[Seg::plain(text, FG)], false);
    r.cache_hot[&key]
        .buffer
        .layout_runs()
        .flat_map(|run| run.glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>())
        .collect()
}

fn quad_has(out: &[crate::gpu::Vertex], rgb: (u8, u8, u8)) -> bool {
    let want = c4(rgb, 255);
    out.chunks(6).any(|q| {
        q.iter().all(|v| {
            (v.color[0] - want[0]).abs() < 0.01
                && (v.color[1] - want[1]).abs() < 0.01
                && (v.color[2] - want[2]).abs() < 0.01
        })
    })
}

#[test]
fn settings_card_survives_a_narrow_window_and_stays_on_screen() {
    let cases = [
        (1.0_f32, 1.0_f32, 480usize, 700usize),
        (1.5, 1.0, 700, 800),
        (2.25, 1.0, 1000, 800),
        (1.25, 1.5, 1920, 1030),
        (2.25, 1.0, 1920, 1080),
    ];
    for (ts, dpi, fw, fh) in cases {
        let snap = crate::a11y::A11ySnapshot {
            text_scale: ts,
            ..crate::a11y::A11ySnapshot::neutral()
        };
        let mut r = Renderer::with_a11y(dpi, &crate::config::UserConfig::default(), 0.0, snap);
        let lay = r.settings_layout(fw, fh, "");
        let (x, y, w, h) = lay.card;
        assert!(x >= 0 && y >= 0, "origin {ts} {dpi} {fw}x{fh}");
        assert!(x + w <= fw as i32, "width {x}+{w} > {fw}");
        assert!(y + h <= fh as i32, "settings bottom {} > {fh}", y + h);
        let (_, ly, _, lh) = lay.language;
        assert!(ly + lh <= y + h, "the column of pages leaves the card");
        let keys = r.shortcuts_layout(fw, fh, 24);
        let (sx, sy, sw, sh) = keys.card;
        assert!(sx >= 0 && sy >= 0 && sx + sw <= fw as i32);
        assert!(sy + sh <= fh as i32, "shortcuts bottom {} > {fh}", sy + sh);
        let (_, vy, _, vh) = keys.view;
        assert!(vy >= sy && vy + vh <= sy + sh, "the rows leave the card");
    }
}

#[test]
fn high_contrast_draw_path_paints_system_colors() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let sys = crate::a11y::SystemColors {
        window: (255, 255, 255),
        window_text: (0, 0, 0),
        highlight: (0, 0, 180),
        highlight_text: (255, 255, 255),
        hotlight: (0, 0, 128),
        gray_text: (90, 90, 90),
        btn_face: (255, 255, 255),
    };
    let mut r = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig::default(),
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast: true,
            colors: sys,
            text_scale: 1.0,
        },
    );
    let mut out = Vec::new();
    r.use_ui_metrics(true);
    r.draw_chrome(
        &mut out,
        1400,
        800,
        &[TabInfo {
            title: "بيان".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: None,
            icon: crate::icons::TERMINAL,
        }],
        None,
        None,
    );
    assert!(
        quad_has(&out, sys.window),
        "the tab bar was not painted with COLOR_WINDOW"
    );
    assert!(
        quad_has(&out, sys.highlight),
        "the tab on screen was not COLOR_HIGHLIGHT"
    );
    out.clear();
    let rows = [ShortcutRow {
        label: "تبويب جديد".into(),
        chord: "Ctrl+T".into(),
        custom: false,
    }];
    r.draw_shortcuts(&mut out, 1400, 800, &rows, 0, false, None);
    assert!(
        quad_has(&out, sys.highlight),
        "the selected shortcut row was not COLOR_HIGHLIGHT"
    );

    let size = crate::term::TermSize { cols: 20, rows: 2 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, b"\x1b[38;2;255;255;255mX");
    let mut glyphs = Vec::new();
    let view = PaneView {
        rect: (0, 0, 400, 80),
        focused: false,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    r.draw_pane(&mut glyphs, &view, &t);
    let painted = glyphs.iter().any(|v| {
        let c = (
            (v.color[0] * 255.0).round() as u8,
            (v.color[1] * 255.0).round() as u8,
            (v.color[2] * 255.0).round() as u8,
        );
        c != sys.window
            && crate::a11y::contrast_ratio(c, sys.window) >= crate::a11y::MIN_CELL_CONTRAST
    });
    assert!(painted, "white-on-white cell text was left unreadable");
}

fn cached_text_colors(r: &Renderer, needle: &str) -> Vec<(u8, u8, u8)> {
    let mut colors = Vec::new();
    for (segs, _, _, _, _) in r.cache_hot.keys() {
        for seg in segs {
            if seg.text.contains(needle) {
                colors.push(seg.fg);
            }
        }
    }
    colors
}

/// Light page, dark page, and High Contrast on a light window whose
/// hot accent does not yet clear the bar.
fn bar_cases() -> [(&'static str, bool, (u8, u8, u8)); 3] {
    [
        ("light", false, (0, 0, 128)),
        ("dark", false, (0, 0, 128)),
        ("light", true, (255, 220, 80)),
    ]
}

fn renderer_for_bar(theme: &str, high_contrast: bool, hotlight: (u8, u8, u8)) -> Renderer {
    let cfg = crate::config::UserConfig {
        theme: Some(theme.into()),
        ..crate::config::UserConfig::default()
    };
    let colors = crate::a11y::SystemColors {
        window: (255, 255, 255),
        window_text: (0, 0, 0),
        hotlight,
        ..crate::a11y::A11ySnapshot::neutral().colors
    };
    Renderer::with_a11y(
        1.0,
        &cfg,
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast,
            colors,
            text_scale: 1.0,
        },
    )
}

#[test]
fn elevated_badge_keeps_contrast_on_light_dark_and_high_contrast() {
    let label = "مسؤول";
    for (theme, high_contrast, hotlight) in bar_cases() {
        let mut r = renderer_for_bar(theme, high_contrast, hotlight);
        let bar = r.skin.frame;
        let expected = r.skin.warn;
        let mut out = Vec::new();
        r.use_ui_metrics(true);
        r.draw_chrome(
            &mut out,
            1600,
            800,
            &[TabInfo {
                title: "بيان".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            }],
            None,
            Some(label),
        );
        let found = cached_text_colors(&r, label);
        assert!(
            !found.is_empty(),
            "the badge was neither measured nor drawn"
        );
        assert!(
            found.iter().all(|c| *c == expected),
            "measure and draw diverged: {found:?} expected {expected:?}"
        );
        for c in &found {
            let ratio = crate::a11y::contrast_ratio(*c, bar);
            assert!(ratio >= 4.6, "{c:?} on the bar {bar:?} is {ratio}");
        }
        let _ = out;
    }
}

#[test]
fn contrast_cache_returns_the_same_adjusted_color() {
    let mut r = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig::default(),
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast: true,
            colors: crate::a11y::A11ySnapshot::neutral().colors,
            text_scale: 1.0,
        },
    );
    let white = (255, 255, 255);
    let first = r.cached_cell_contrast(white, white);
    let second = r.cached_cell_contrast(white, white);
    assert_eq!(first, second);
    assert_eq!(r.contrast_cache.len(), 1);
    let other = r.cached_cell_contrast((255, 0, 0), white);
    assert_eq!(r.contrast_cache.len(), 2);
    assert_eq!(r.cached_cell_contrast((255, 0, 0), white), other);
    assert!(crate::a11y::contrast_ratio(first, white) >= crate::a11y::MIN_CELL_CONTRAST);
}

#[test]
fn contrast_cache_drops_entries_past_4096_pairs() {
    let mut r = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig::default(),
        0.0,
        crate::a11y::A11ySnapshot::neutral(),
    );
    let bg = (255, 255, 255);
    for i in 0..=CONTRAST_CACHE_CAP {
        let fg = (i as u8, (i >> 8) as u8, 1);
        r.cached_cell_contrast(fg, bg);
    }
    assert_eq!(r.contrast_cache.len(), CONTRAST_CACHE_CAP + 1);
    let extra = (0, 0, 2);
    let drawn = r.cached_cell_contrast(extra, bg);
    assert_eq!(r.contrast_cache.len(), 1);
    assert_eq!(
        drawn,
        crate::a11y::ensure_contrast(extra, bg, crate::a11y::MIN_CELL_CONTRAST)
    );
    assert_eq!(r.cached_cell_contrast(extra, bg), drawn);
}

#[test]
fn paused_progress_bar_clears_three_to_one_on_the_bar() {
    for (theme, high_contrast, hotlight) in bar_cases() {
        let mut r = renderer_for_bar(theme, high_contrast, hotlight);
        let bar = r.skin.sel;
        let expected = if high_contrast {
            r.skin.sel_text
        } else {
            r.skin.warn
        };
        let ratio = crate::a11y::contrast_ratio(expected, bar);
        assert!(
            ratio >= 3.0,
            "paused progress {expected:?} on the bar {bar:?} is {ratio}"
        );
        let mut out = Vec::new();
        r.use_ui_metrics(true);
        r.draw_chrome(
            &mut out,
            1200,
            600,
            &[TabInfo {
                title: "عمل".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: Some(crate::term::Progress {
                    state: crate::term::ProgressState::Paused,
                    percent: 40,
                }),
                icon: crate::icons::TERMINAL,
            }],
            None,
            None,
        );
        assert!(
            quad_has(&out, expected),
            "paused progress painted something other than {expected:?} on {bar:?}"
        );
    }
}

/// M20: cosmic-text 0.19 shapes through harfrust with default OpenType
/// features, so the ordinary batched ASCII run ligates — the M18
/// rustybuzz bypass is retired. `->` must substitute to different
/// glyph IDs than '-','>' in a calt font, stay on the grid, and
/// ligatures-off (per-cell shaping) must keep the plain glyphs.
#[test]
fn cosmic_ligates_batched_ascii_runs() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    assert!(r.ligatures);
    // two distinct letters never merge — the run really is being shaped
    assert_eq!(glyph_ids(&mut r, "ab").len(), 2);
    // a ligature keeps per-cell advances: natw stays n_cells x cell_w
    // (that's what makes programming ligatures terminal-safe)
    let natw = r.measure(&[Seg::plain("a -> b", FG)], false);
    assert!(
        (natw - 6.0 * r.cell_w).abs() <= 1.0,
        "natw {natw} left the grid"
    );
    let fam = r.family.clone();
    if fam.contains("Cascadia") || fam.contains("Fira") || fam.contains("JetBrains") {
        let arrow = glyph_ids(&mut r, "->");
        let mut apart = glyph_ids(&mut r, "-");
        apart.extend(glyph_ids(&mut r, ">"));
        assert_ne!(arrow, apart, "calt must substitute -> in {fam}");
        eprintln!("M20: ligatures via cosmic 0.19 — {arrow:?} vs {apart:?} in {fam}");
        // ligatures OFF shapes per cell — a lone '-' and '>' have no
        // context, so the plain glyphs survive
        let cfg = crate::config::UserConfig {
            ligatures: Some(false),
            ..Default::default()
        };
        let mut r2 = Renderer::new(1.0, &cfg, 0.0);
        assert!(!r2.ligatures);
        let mut cells = glyph_ids(&mut r2, "-");
        cells.extend(glyph_ids(&mut r2, ">"));
        assert_eq!(cells.len(), 2, "per-cell shaping: one glyph per char");
    } else {
        eprintln!("NOTE: {fam} has no calt — the ID check is skipped here");
    }
}

/// The settings→look path: a config with a theme name (or explicit
/// colors) must actually change the renderer's bg/fg/palette. This is the
/// heart of "settings change the appearance" — the complaint that started
/// M15. Verified without any GUI.
#[test]
fn the_query_table_holds_the_colours_this_renderer_paints() {
    let dracula = theme_by_name("Dracula").unwrap();
    let cfg = crate::config::UserConfig {
        theme: Some("Dracula".into()),
        ..Default::default()
    };
    let r = Renderer::new(1.0, &cfg, 0.0);
    let q = r.query_colors();
    assert_eq!(q[257], dracula.bg, "OSC 11 hears the painted background");
    assert_eq!(q[256], dracula.fg, "OSC 10");
    assert_eq!(q[258], dracula.fg, "OSC 12: the cursor is drawn in fg");
    assert_eq!(&q[..16], &dracula.palette[..]);
    for i in [16u8, 100, 231, 232, 255] {
        assert_eq!(q[i as usize], r.ansi_rgb(AnsiColor::Indexed(i)), "{i}");
    }
}

#[test]
fn a_theme_changes_the_renderer_colors() {
    // default theme = بيان (dark GitHub-ish)
    let def = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    assert_eq!(def.bg, theme_by_name(DEFAULT_THEME).unwrap().bg);
    // The Blow scheme's five MEASURED colours, sampled from captures of his
    // editor. Pinned so a future palette tweak cannot quietly drift off the
    // reference: background, the two greens that carry the scheme, the tan
    // foreground, and the keyword white.
    assert_eq!(BG, (0x06, 0x26, 0x26), "measured background");
    assert_eq!(FG, (0xc2, 0xb7, 0x96), "measured foreground tan");
    assert_eq!(
        PALETTE[2],
        (0x62, 0xcc, 0x54),
        "darker grass green (comments)"
    );
    assert_eq!(
        PALETTE[6],
        (0x58, 0xd1, 0xc0),
        "lighter mint (strings, types)"
    );
    assert_eq!(PALETTE[15], (0xee, 0xfb, 0xfa), "keyword white");
    // and THEMES[0] must be that same scheme, since it is the first look
    assert_eq!(THEMES[0].name, "Jonathan Blow");
    assert_eq!(THEMES[0].fg, FG);
    assert_eq!(THEMES[0].palette, PALETTE);

    // a named theme flows all the way to the renderer's colors
    let dracula = theme_by_name("Dracula").unwrap();
    let mut cfg = crate::config::UserConfig {
        theme: Some("Dracula".into()),
        ..Default::default()
    };
    let r = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r.bg, dracula.bg, "theme bg must reach the renderer");
    assert_eq!(r.fg, dracula.fg);
    assert_eq!(r.palette, dracula.palette);
    assert_eq!(
        r.ansi_rgb(AnsiColor::Named(NamedColor::Red)),
        dracula.palette[1]
    );

    // an explicit bg overrides the theme (config precedence)
    cfg.bg = Some("#123456".into());
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r2.bg, (0x12, 0x34, 0x56));
    assert_eq!(r2.fg, dracula.fg, "unset fg still comes from the theme");

    // the settings config round-trips through the file format
    let saved: crate::config::UserConfig =
        serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(saved.theme.as_deref(), Some("Dracula"));
    assert_eq!(saved.bg.as_deref(), Some("#123456"));
}

#[test]
fn high_contrast_renderer_maps_chrome_and_keeps_the_theme_when_off() {
    let sys = crate::a11y::SystemColors {
        window: (0x00, 0x00, 0x00),
        window_text: (0xff, 0xff, 0x00),
        highlight: (0x00, 0x00, 0xff),
        highlight_text: (0xff, 0xff, 0xff),
        hotlight: (0xff, 0x00, 0xff),
        gray_text: (0x80, 0x80, 0x80),
        btn_face: (0xff, 0xff, 0xff),
    };
    let off = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig::default(),
        0.0,
        crate::a11y::A11ySnapshot::neutral(),
    );
    let theme = theme_by_name(DEFAULT_THEME).unwrap();
    assert!(!off.high_contrast);
    assert_eq!(off.bg, theme.bg);
    assert_eq!(off.fg, theme.fg);
    assert_eq!(off.chrome.focus, off.skin.accent);

    let on = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig::default(),
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast: true,
            colors: sys,
            text_scale: 1.0,
        },
    );
    assert!(on.high_contrast);
    assert!(on.grid_follows_hc);
    assert_eq!(on.bg, sys.window);
    assert_eq!(on.fg, sys.window_text);
    assert_eq!(on.chrome.tab_bar, sys.window);
    assert_eq!(on.chrome.title_bar, sys.window);
    assert_eq!(on.chrome.palette, sys.btn_face);
    assert_eq!(on.chrome.card, sys.btn_face);
    assert_eq!(on.chrome.scrollbar, sys.gray_text);
    assert_eq!(on.chrome.focus, sys.highlight);
    assert_eq!(on.chrome.selection, sys.highlight);
    assert_eq!(on.chrome.cursor, sys.window_text);
    assert_eq!(on.cursor_color(), sys.window_text);
    assert_eq!(on.scrollbar_paint().0, sys.gray_text);

    let keep = crate::config::UserConfig {
        terminal_follow_high_contrast: Some(false),
        ..Default::default()
    };
    let grid = Renderer::with_a11y(
        1.0,
        &keep,
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast: true,
            colors: sys,
            text_scale: 1.0,
        },
    );
    assert!(grid.high_contrast);
    assert!(!grid.grid_follows_hc);
    assert_eq!(grid.bg, theme.bg, "the grid keeps the theme");
    assert_eq!(grid.fg, theme.fg);
    assert_eq!(grid.chrome.tab_bar, sys.window, "chrome still follows");
    assert_eq!(grid.cursor_color(), theme.fg);
}

#[test]
fn text_scale_150_composes_with_dpi_and_leaves_palette_compression_alone() {
    let snap = crate::a11y::A11ySnapshot {
        text_scale: 1.5,
        ..crate::a11y::A11ySnapshot::neutral()
    };
    let mut r = Renderer::with_a11y(1.5, &crate::config::UserConfig::default(), 0.0, snap);
    assert!((r.terminal_metrics.font_size - 36.0).abs() < 0.01);
    assert!((r.ui_font_px() - 31.5).abs() < 0.01);
    assert!((r.ui_cell_h() - 20.0 * 1.5 * 1.5).abs() < 0.01);
    // A roomy window does not compress the palette. That field stays the
    // compact factor, not the 1.5 system text size.
    let layout = r.palette_layout(1400, 900, 4, 0);
    assert!(
        (layout.text_scale - 1.0).abs() < 0.05,
        "palette compression was {0}, system text scale must not land here",
        layout.text_scale
    );
    let arabic = glyph_ids(&mut r, "مرحبا");
    assert!(
        arabic.iter().any(|id| *id != 0),
        "Arabic still shapes at the larger size"
    );
}

#[test]
fn follow_system_text_size_off_keeps_an_explicit_point_size() {
    let cfg = crate::config::UserConfig {
        font_size: Some(16.0),
        follow_system_text_size: Some(false),
        ..Default::default()
    };
    let snap = crate::a11y::A11ySnapshot {
        text_scale: 1.5,
        ..crate::a11y::A11ySnapshot::neutral()
    };
    let held = Renderer::with_a11y(1.5, &cfg, 0.0, snap);
    assert!((held.terminal_metrics.font_size - 24.0).abs() < 0.01);
    assert!((held.ui_font_px() - 21.0).abs() < 0.01);

    let follow = crate::config::UserConfig {
        font_size: Some(16.0),
        ..Default::default()
    };
    let grown = Renderer::with_a11y(1.5, &follow, 0.0, snap);
    assert!((grown.terminal_metrics.font_size - 36.0).abs() < 0.01);
    assert!((grown.ui_font_px() - 31.5).abs() < 0.01);
}

/// A system light sample reaches the renderer. A named scheme, and an
/// explicit dark/light word, do not move when that sample disagrees.
#[test]
fn system_light_reaches_the_renderer_unless_the_user_locked_a_theme() {
    let mut cfg = crate::config::UserConfig {
        system_apps_light: Some(true),
        ..Default::default()
    };
    let r = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r.bg, crate::theme::LIGHT.bg);
    assert_eq!(r.fg, crate::theme::LIGHT.fg);
    assert_eq!(r.palette, crate::theme::LIGHT.palette);

    cfg.theme = Some("Dracula".into());
    let locked = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(locked.bg, theme_by_name("Dracula").unwrap().bg);

    cfg.theme = Some("dark".into());
    let forced = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(forced.bg, crate::theme::DARK.bg);
    assert_eq!(forced.palette, crate::theme::DARK.palette);

    // The event path's new colours land on the renderer the app paints.
    let mut live = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let before = crate::theme::ThemeSurface {
        colors: resolved_colors(&crate::config::UserConfig::default()),
        follows_system: true,
    };
    let after = before.apply_event(crate::theme::SystemThemeEvent::Winit { light: true });
    live.set_colors(after.colors.bg, after.colors.fg, after.colors.palette);
    assert_eq!(live.palette, crate::theme::LIGHT.palette);
    assert!(!after.colors.title_bar_dark);
}

fn vertex_rgb(c: [f32; 4]) -> (u8, u8, u8) {
    (
        (c[0] * 255.0).round() as u8,
        (c[1] * 255.0).round() as u8,
        (c[2] * 255.0).round() as u8,
    )
}

/// Everything on the bar takes its ink from the skin, in both themes: a
/// mark with a colour of its own vanishes on one of them.
#[test]
fn the_bar_draws_every_mark_in_the_colours_of_the_theme() {
    for theme in ["dark", "light"] {
        let cfg = crate::config::UserConfig {
            theme: Some(theme.into()),
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        r.use_ui_metrics(true);
        let skin = r.skin;
        let paint = |r: &mut Renderer, attention, busy| -> Vec<(u8, u8, u8)> {
            let tab = TabInfo {
                title: "hi".into(),
                color: None,
                busy,
                attention,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 1400, 800, &[tab], Some(Corner::Hint("بحث")), None);
            out.iter().map(|v| vertex_rgb(v.color)).collect()
        };
        let plain = paint(&mut r, false, false);
        assert!(plain.contains(&skin.frame) && plain.contains(&skin.text));
        assert!(plain.contains(&skin.sel), "the tab on screen, {theme}");
        assert!(
            plain.contains(&skin.card),
            "the card in the corner, {theme}"
        );
        assert!(!plain.contains(&skin.warn) && !plain.contains(&skin.accent));
        assert!(paint(&mut r, true, false).contains(&skin.warn));
        assert!(paint(&mut r, false, true).contains(&skin.accent));
        r.hover_caption = Some(0);
        assert!(paint(&mut r, false, false).contains(&skin.hover));
        r.hover_caption = Some(2);
        assert!(paint(&mut r, false, false).contains(&CLOSE_HOVER));
        assert!(crate::a11y::contrast_ratio((0xff, 0xff, 0xff), CLOSE_HOVER) >= 3.0);
    }
}

#[test]
fn underlines_clear_three_to_one() {
    let light = crate::theme::LIGHT.bg;
    let dark = crate::theme::DARK.bg;
    for (ink, ground, name) in [
        (
            link_underline(light),
            light,
            "link underline on the light page",
        ),
        (
            link_underline(dark),
            dark,
            "link underline on the dark page",
        ),
        (
            spell_underline(light),
            light,
            "spelling wave on the light page",
        ),
        (
            spell_underline(dark),
            dark,
            "spelling wave on the dark page",
        ),
    ] {
        let ratio = crate::a11y::contrast_ratio(ink, ground);
        assert!(ratio >= 3.0, "{name} is {ratio}:1, want >= 3");
    }
}

/// Glyph quads against the opaque fill behind them. A 4.5:1 miss is the
/// light-page foreground sitting on a dark card.
/// `verts` without the corners of rounded rects, which sample the atlas
/// as text does.
fn without_corners(r: &Renderer, verts: &[crate::gpu::Vertex]) -> Vec<crate::gpu::Vertex> {
    let corner = |v: &crate::gpu::Vertex| {
        r.atlas.drawn.iter().any(|(key, e)| {
            key.0 == DISC
                && v.layer == e.layer as f32
                && (e.u0..e.u1).contains(&v.uv[0])
                && (e.v0..e.v1).contains(&v.uv[1])
        })
    };
    let quads = verts.as_chunks::<6>().0.iter();
    quads
        .filter(|q| !corner(&q[0]))
        .flatten()
        .copied()
        .collect()
}

fn card_text_failures(verts: &[crate::gpu::Vertex]) -> (usize, Vec<String>) {
    card_text_on(verts, None)
}

/// `only` limits the check to one fill, so a frame that also draws the
/// tab bar does not score bar glyphs as card text.
fn card_text_on(verts: &[crate::gpu::Vertex], only: Option<(u8, u8, u8)>) -> (usize, Vec<String>) {
    let mut solids = Vec::new();
    let mut glyphs = Vec::new();
    for quad in verts.as_chunks::<6>().0 {
        let x0 = quad.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
        let y0 = quad.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
        let x1 = quad.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        let y1 = quad.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
        let rgb = vertex_rgb(quad[0].color);
        let alpha = quad[0].color[3];
        let solid =
            (quad[0].uv[0] - WHITE_UV).abs() < 1e-5 && (quad[0].uv[1] - WHITE_UV).abs() < 1e-5;
        if solid {
            solids.push((x0, y0, x1, y1, rgb, alpha));
        } else if alpha > 0.2 && x1 > x0 && y1 > y0 {
            glyphs.push(((x0 + x1) * 0.5, (y0 + y1) * 0.5, rgb));
        }
    }
    let mut checked = 0usize;
    let mut bad = Vec::new();
    for (x, y, ink) in glyphs {
        let ground = solids.iter().rev().find(|s| {
            s.5 >= 0.75
                && s.2 - s.0 >= 8.0
                && s.3 - s.1 >= 8.0
                && x >= s.0
                && x < s.2
                && y >= s.1
                && y < s.3
        });
        let Some(fill) = ground else { continue };
        if only.is_some_and(|want| fill.4 != want) {
            continue;
        }
        checked += 1;
        let ratio = crate::a11y::contrast_ratio(ink, fill.4);
        if ratio < 4.5 {
            bad.push(format!("{ink:?} on {:?} is {ratio:.2}:1", fill.4));
        }
    }
    (checked, bad)
}

/// The settings with every kind of control in both of its states.
pub(crate) fn sample_setting(row: settings::Row) -> settings::Value {
    use settings::{Control, Row, Value};
    match row.control() {
        Control::Tiles => Value::Pick(Some(1)),
        Control::Segments(_) => Value::Pick(Some(0)),
        Control::Toggle => Value::On(!(row as usize).is_multiple_of(3)),
        Control::Stepper | Control::Choice => Value::Text(
            match row {
                Row::Font => "Cascadia Mono",
                Row::Shell => "PowerShell",
                Row::FontSize => "16",
                Row::Padding => "8",
                Row::Contrast => "4.5:1",
                Row::BoldWeight => "700",
                Row::Scrollback => "10000",
                Row::PasteWarn => "2000",
                Row::PaneBorder => "1",
                Row::StartCols => "110",
                Row::StartRows => "32",
                _ if row.control() == Control::Choice => crate::lang::tr("تلقائي", "Auto"),
                _ => "100%",
            }
            .into(),
        ),
    }
}

pub(crate) fn settings_view<'a>() -> settings::View<'a> {
    settings::View {
        value: &sample_setting,
        query: "",
        focus: None,
        hover: None,
        menu: None,
    }
}

/// Every card and popup in the light-theme checklist. Text is read off
/// the quads, not off a helper, so a header that goes back to the page
/// foreground fails here.
/// Claude's question went past the card's edge with nothing to say that
/// it had been cut.
#[test]
fn a_long_cockpit_status_ends_inside_the_card() {
    let mut r = test_renderer();
    for status in [
        "Waiting for you · claude-code · ",
        "بانتظارك · claude-code · سؤال ",
    ] {
        for (fw, active) in [(1400, true), (1400, false), (420, true)] {
            let entry = CockpitEntry {
                title: "a tab with a long title".into(),
                icon: crate::icons::TERMINAL,
                status: status.repeat(12),
                busy: false,
                attention: true,
                active,
                progress: None,
            };
            let mut out = Vec::new();
            r.draw_cockpit(&mut out, fw, 900, &[entry], 0);
            let (x, _, w, _) = r.cockpit_rect(fw, 900, 1);
            let end = without_corners(&r, &out)
                .iter()
                .filter(|v| v.uv != [WHITE_UV, WHITE_UV])
                .map(|v| v.pos[0])
                .fold(0.0, f32::max);
            assert!(
                end <= (x + w) as f32,
                "{fw}: ink to {end}, card to {}",
                x + w
            );
        }
    }
}

/// Every key a card names is a button, in every language, inside the
/// window even when it is narrow, and a click between two hits neither.
#[test]
fn the_keys_of_a_card_are_buttons_that_can_be_clicked() {
    use crate::lang::{self, tr, Lang};
    let before = lang::get();
    let mut r = test_renderer();
    let mut out = Vec::new();
    for lang in Lang::ALL {
        lang::set(lang);
        for fw in [1100, 420] {
            for (hint, count) in [
                (
                    tr(
                        "Enter تأكيد · Esc إلغاء · Ctrl+E تحرير",
                        "Enter confirm · Esc cancel · Ctrl+E edit",
                    ),
                    3,
                ),
                (
                    tr(
                        "Enter إرسال · Esc رجوع · Shift+Enter سطر جديد",
                        "Enter send · Esc back · Shift+Enter new line",
                    ),
                    3,
                ),
            ] {
                out.clear();
                r.clear_card_buttons();
                r.draw_paste_guard(
                    &mut out,
                    fw,
                    700,
                    &PasteCard {
                        lines: 2,
                        chars: 16,
                        reason: "",
                        preview: &["x".to_string()],
                        heading: None,
                        hint: Some(hint),
                    },
                );
                let buttons = r.card_buttons.clone();
                assert_eq!(buttons.len(), count, "{hint}");
                for (i, &(x, y, w, h)) in buttons.iter().enumerate() {
                    assert!(w > 0 && h > 0, "{hint} at {fw}");
                    assert!(x > 20 && x + w < fw as i32 - 20, "{hint} at {fw}");
                    let middle = (x as f64 + w as f64 / 2.0, y as f64 + h as f64 / 2.0);
                    assert_eq!(r.card_button_at(middle.0, middle.1), Some(i));
                    assert_eq!(r.card_button_at(x as f64 - 1.0, middle.1), None);
                }
                // the first key is where reading starts
                for pair in buttons.windows(2) {
                    let (first, next) = match lang::rtl() {
                        true => (pair[1], pair[0]),
                        false => (pair[0], pair[1]),
                    };
                    assert!(first.0 + first.2 < next.0, "{hint} at {fw}");
                }
            }
        }
    }
    lang::set(before);
    r.clear_card_buttons();
    r.draw_link_block(&mut out, 1100, 700, "r", "https://a.example", true);
    assert_eq!(r.card_buttons.len(), 2, "open or close");
    r.clear_card_buttons();
    r.draw_link_block(&mut out, 1100, 700, "r", "x", false);
    assert_eq!(r.card_buttons.len(), 1, "a refused link only closes");
    r.clear_card_buttons();
    r.draw_app_error(&mut out, 1100, 700, "t", "d");
    assert_eq!(r.card_buttons.len(), 1);
}

#[test]
fn card_text_clears_four_point_five_against_its_background() {
    let paint = |light: bool| {
        let cfg = crate::config::UserConfig {
            system_apps_light: Some(light),
            theme: if light { None } else { Some("dark".into()) },
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        r.use_ui_metrics(true);
        let mut frames: Vec<(&str, Vec<crate::gpu::Vertex>)> = Vec::new();
        let mut out = Vec::new();
        r.draw_settings(&mut out, 1400, 900, &settings_view());
        frames.push(("settings", std::mem::take(&mut out)));
        r.draw_shortcuts(
            &mut out,
            1400,
            900,
            &[ShortcutRow {
                label: "تبويب جديد".into(),
                chord: "Ctrl+T".into(),
                custom: false,
            }],
            0,
            false,
            None,
        );
        frames.push(("shortcuts", std::mem::take(&mut out)));
        r.draw_cockpit(
            &mut out,
            1400,
            900,
            &[CockpitEntry {
                title: "الصدفة".into(),
                icon: crate::icons::TERMINAL,
                status: "جاهز".into(),
                busy: false,
                attention: false,
                active: true,
                progress: None,
            }],
            0,
        );
        frames.push(("cockpit", std::mem::take(&mut out)));
        r.draw_palette(
            &mut out,
            1400,
            900,
            "نسخ",
            &[MenuRow {
                quick: false,
                label: "نسخ".into(),
                hint: "Ctrl+C".into(),
                separator: false,
                destructive: false,
                icon: Some(crate::icons::COPY),
                submenu: true,
                aside: false,
                swatch: None,
            }],
            0,
            crate::PaletteHead::Tabs(0),
        );
        frames.push(("palette", std::mem::take(&mut out)));
        r.draw_posh(
            &mut out,
            1400,
            900,
            &["موجّه".into()],
            &[Some(b"ready".to_vec())],
            0,
        );
        frames.push(("posh", std::mem::take(&mut out)));
        r.draw_close_guard(&mut out, 1400, 900, "ثلاثة تبويبات ما زالت تعمل", true);
        frames.push(("close", std::mem::take(&mut out)));
        let preview = vec!["سطر أول".into(), "سطر ثانٍ".into()];
        r.draw_paste_guard(
            &mut out,
            1400,
            900,
            &PasteCard {
                lines: 2,
                chars: 16,
                reason: "أكثر من سطر",
                preview: &preview,
                heading: None,
                hint: None,
            },
        );
        frames.push(("paste", std::mem::take(&mut out)));
        r.draw_app_error(&mut out, 1400, 900, "تعذّر الحفظ", "المجلد غير متاح");
        frames.push(("error", std::mem::take(&mut out)));
        r.draw_link_block(&mut out, 1400, 900, "ليس محلياً", "\\\\server\\share", false);
        frames.push(("link", std::mem::take(&mut out)));
        r.hover_tab = Some(0);
        r.draw_chrome(
            &mut out,
            1400,
            800,
            &[TabInfo {
                title: "عنوان طويل جداً لهذا التبويب حتى يُقص ويظهر التلميح".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            }],
            None,
            None,
        );
        // Phase 3: the tip paints topmost via draw_tip; age the hover
        // past the delay so the contrast frame includes it.
        if let Some(t) = r.tip.as_mut() {
            t.since = Instant::now() - crate::tooltip::DELAY - std::time::Duration::from_millis(1);
        }
        r.draw_tip(&mut out, 1400, 800);
        frames.push(("tab tip", std::mem::take(&mut out)));
        r.hover_tab = None;
        for (_, verts) in &mut frames {
            *verts = without_corners(&r, verts);
        }
        frames
    };
    for light in [true, false] {
        let colors = if light {
            crate::theme::LIGHT
        } else {
            crate::theme::DARK
        };
        let skin = crate::skin::Skin::of(colors.bg, colors.fg, &colors.palette);
        for (name, verts) in paint(light) {
            let (checked, bad) = if name == "tab tip" {
                card_text_on(&verts, Some(skin.card))
            } else {
                card_text_failures(&verts)
            };
            assert!(checked > 0, "{name} (light={light}) drew no text on a card");
            assert!(
                bad.is_empty(),
                "{name} (light={light}) text is under 4.5:1: {bad:?}"
            );
        }
    }
    let mut hc = Renderer::with_a11y(
        1.0,
        &crate::config::UserConfig {
            system_apps_light: Some(true),
            ..Default::default()
        },
        0.0,
        crate::a11y::A11ySnapshot {
            high_contrast: true,
            colors: crate::a11y::SystemColors {
                window: (0xff, 0xff, 0xff),
                window_text: (0x00, 0x00, 0x00),
                highlight: (0x00, 0x00, 0x80),
                highlight_text: (0xff, 0xff, 0xff),
                hotlight: (0x00, 0x00, 0x80),
                gray_text: (0x40, 0x40, 0x40),
                btn_face: (0xff, 0xff, 0xff),
            },
            text_scale: 1.0,
        },
    );
    hc.use_ui_metrics(true);
    let mut out = Vec::new();
    hc.draw_settings(&mut out, 1400, 900, &settings_view());
    let (checked, bad) = card_text_failures(&without_corners(&hc, &out));
    assert!(checked > 0, "high contrast settings drew no text");
    assert!(bad.is_empty(), "high contrast settings: {bad:?}");
}

#[test]
fn hovered_link_underline_comes_from_the_drawn_row() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let cfg = crate::config::UserConfig {
        system_apps_light: Some(true),
        ..Default::default()
    };
    let mut r = Renderer::new(1.0, &cfg, 0.0);
    let size = crate::term::TermSize { cols: 20, rows: 2 };
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"hello");
    let mut out = Vec::new();
    r.draw_pane(
        &mut out,
        &PaneView {
            rect: (0, 0, 400, 80),
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: Some((0, 0, 5)),
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        },
        &term,
    );
    let painted: Vec<(u8, u8, u8)> = out.iter().map(|v| vertex_rgb(v.color)).collect();
    assert!(
        painted.contains(&link_underline(r.bg)),
        "the hover underline was not drawn"
    );
    assert!(
        !painted.contains(&LINK_UNDER),
        "a light page must not keep the mint underline"
    );
}

fn with_font(name: Option<&str>) -> Renderer {
    let cfg = crate::config::UserConfig {
        font_family: name.map(str::to_string),
        ..Default::default()
    };
    Renderer::new(1.0, &cfg, 0.0)
}

#[test]
fn who_never_chose_a_font_gets_the_default_and_who_chose_keeps_it() {
    use crate::bundled_fonts::{DEFAULT, FAMILIES};
    assert_eq!(with_font(None).family(), DEFAULT);
    assert_eq!(with_font(Some("No Such Font 123")).family(), DEFAULT);
    // installed, and in no list of ours
    assert_eq!(with_font(Some("Amiri")).family(), "Amiri");
    for family in FAMILIES {
        assert_eq!(with_font(Some(family.name)).family(), family.name);
    }
}

/// The fonts not in use stay out of the database: no memory, and no
/// letter borrowed from one of them.
#[test]
fn only_the_fonts_in_use_are_loaded() {
    let r = with_font(None);
    let db = r.font_system.db();
    let loaded = |name| crate::bundled_fonts::installed(db, name);
    assert!(loaded(crate::bundled_fonts::DEFAULT));
    assert!(loaded(crate::bundled_fonts::ARABIC));
    // a PC may have one of the others installed, never all of them
    let count = crate::bundled_fonts::FAMILIES
        .iter()
        .filter(|f| loaded(f.name))
        .count();
    assert!(count < 8, "{count} families loaded");
    assert!(crate::bundled_fonts::FAMILIES
        .iter()
        .all(|f| r.font_choices().iter().any(|c| c == f.name)));
}

/// Settings offers bolds from 100 to 900; most fonts have 400 and 700.
#[test]
fn any_bold_weight_stays_in_the_chosen_font() {
    for weight in [100, 300, 500, 600, 800, 900] {
        for family in crate::bundled_fonts::FAMILIES {
            let cfg = crate::config::UserConfig {
                font_family: Some(family.name.into()),
                bold_weight: Some(weight),
                ..Default::default()
            };
            let mut r = Renderer::new(1.0, &cfg, 0.0);
            let mut from = |text: &str| {
                let seg = Seg {
                    style: ST_BOLD,
                    ..Seg::plain(text, FG)
                };
                let key = r.ensure_shaped(&[seg], true);
                let mut lines = r.cache_hot[&key].buffer.layout_runs();
                let id = lines.next().unwrap().glyphs[0].font_id;
                let face = r.font_system.db().face(id).unwrap();
                face.families[0].0.clone()
            };
            assert_eq!(from("bold"), family.name, "{weight}");
            assert_eq!(from("\u{f09b}"), SYMBOLS_FAMILY, "{weight}");
            let arabic = from("نص");
            assert!(
                arabic == family.name || arabic == crate::bundled_fonts::ARABIC,
                "{} {weight}: Arabic from {arabic}",
                family.name
            );
        }
    }
}

/// Seen on the hosted runner: a Cascadia Mono without Arabic was there, and its
/// name alone sent the Arabic to Segoe UI.
#[test]
fn an_installed_cascadia_without_arabic_gives_way_to_the_bundled_one() {
    use crate::bundled_fonts::ARABIC;
    let mut db = cosmic_text::fontdb::Database::new();
    // the italic has the right name and no Arabic, like the old version
    let old = include_bytes!("../../fonts/terminal/CascadiaMono-Italic.ttf");
    db.load_font_data(old.to_vec());
    assert!(!face_covers_arabic(&db, ARABIC));
    load_auto_arabic(&mut db);
    assert!(face_covers_arabic(&db, ARABIC));
    let faces = db.faces().count();
    load_auto_arabic(&mut db);
    assert_eq!(db.faces().count(), faces, "a copy with Arabic is kept");
    // both versions at once: an upright one without Arabic, by that name
    let mut old = db.faces().next().unwrap().clone();
    old.source = cosmic_text::fontdb::Source::Binary(std::sync::Arc::new(include_bytes!(
        "../../fonts/terminal/CascadiaMono-Italic.ttf"
    )));
    old.style = Style::Normal;
    db.push_face_info(old);
    load_auto_arabic(&mut db);
    assert_eq!(db.faces().count(), faces, "the mixed copies are replaced");
}

#[test]
fn a_chosen_arabic_font_that_is_too_old_gives_way_and_others_stay() {
    let mut db = cosmic_text::fontdb::Database::new();
    let old = include_bytes!("../../fonts/terminal/CascadiaCode-Italic.ttf");
    db.load_font_data(old.to_vec());
    assert!(!face_covers_arabic(&db, "Cascadia Code"));
    load_chosen_arabic(&mut db, "Cascadia Code");
    assert!(face_covers_arabic(&db, "Cascadia Code"));
    // the bundled Hack has no Arabic either: the user's copy stays
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(include_bytes!("../../fonts/terminal/Hack-Bold.ttf").to_vec());
    load_chosen_arabic(&mut db, "Hack");
    assert_eq!(db.faces().count(), 1);
}

#[test]
fn a_bold_past_the_end_of_the_axis_is_the_end_of_the_axis() {
    assert_eq!(reach(400, Some((200, 700)), 900), 700);
    assert_eq!(reach(400, Some((200, 700)), 600), 600);
    assert_eq!(reach(700, None, 900), 700);
    assert_eq!(reach(900, Some((200, 700)), 900), 900);
}

#[test]
fn an_icon_in_the_last_column_is_squeezed_and_not_cut() {
    let mut r = test_renderer();
    let icon = |next: Option<char>| -> Vec<CellInfo> {
        [Some('\u{f09b}'), next]
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(col, c)| CellInfo {
                col,
                w: 1,
                c,
                zw: None,
                fg: (255, 255, 255),
                bg: r.bg,
                style: 0,
                ul: (0, 0, 0),
            })
            .collect()
    };
    let (alone, beside) = (icon(None), icon(Some('x')));
    let draw = |r: &mut Renderer, columns: f32, cells: &[CellInfo]| {
        let mut out = Vec::new();
        let clip = (0, 0, (r.cell_w * columns).round() as i32, 400);
        r.draw_line_grid(&mut out, clip, 0, 0, cells, None);
        out.iter().map(|v| v.pos[0]).fold(0.0, f32::max)
    };
    let squeezed = draw(&mut r, 1.0, &alone);
    let mut out = Vec::new();
    r.draw_line_grid(&mut out, (0, 0, 900, 400), 0, 0, &beside, None);
    let icon_end = out[..6].iter().map(|v| v.pos[0]).fold(0.0, f32::max);
    assert_eq!(squeezed, icon_end);
    assert!(draw(&mut r, 3.0, &alone) > squeezed, "room for it: larger");
}

/// An emoji is wider than its two cells. It gives up height with the width, or
/// a round face is drawn as an egg.
#[test]
fn an_emoji_keeps_its_shape_in_two_cells() {
    let mut r = test_renderer();
    let cell = CellInfo {
        col: 0,
        w: 2,
        c: '😶',
        zw: None,
        fg: (255, 200, 255),
        bg: r.bg,
        style: 0,
        ul: (0, 0, 0),
    };
    let mut out = Vec::new();
    r.draw_line_grid(&mut out, (0, 0, 900, 400), 0, 50, &[cell], None);
    if out.first().is_none_or(|v| v.color != [1.0; 4]) {
        return; // no colour font here
    }
    let span = |of: fn(&Vertex) -> f32| {
        let at = out.iter().map(of);
        at.clone().fold(f32::MIN, f32::max) - at.fold(f32::MAX, f32::min)
    };
    let drawn = span(|v| v.pos[0]) / span(|v| v.pos[1]);
    let picture = span(|v| v.uv[0]) / span(|v| v.uv[1]);
    assert!((drawn - picture).abs() < 0.02, "{drawn} against {picture}");
    // nor is it smaller than the cells it has
    let (wide, room) = (span(|v| v.pos[0]), r.cell_w * 2.0);
    assert!(wide <= room + 0.5 && wide > room * 0.8, "{wide} in {room}");
}

/// In every bundled font, in every style: Latin comes from the font
/// itself on the grid, and Arabic from a font that has it, joined, its
/// marks on their letters and nothing missing.
#[test]
fn every_bundled_font_draws_latin_and_arabic_in_every_style() {
    for family in crate::bundled_fonts::FAMILIES {
        let mut r = with_font(Some(family.name));
        let cell = r.cell_w;
        for style in [0, ST_BOLD, ST_ITALIC, ST_BOLD | ST_ITALIC] {
            let mut shape = |text: &str| -> (Vec<(String, u16, bool)>, f32) {
                let seg = Seg {
                    style,
                    ..Seg::plain(text, FG)
                };
                let key = r.ensure_shaped(&[seg], true);
                let run = &r.cache_hot[&key];
                let glyphs: Vec<_> = run
                    .buffer
                    .layout_runs()
                    .flat_map(|l| l.glyphs.iter())
                    .map(|g| {
                        let face = r.font_system.db().face(g.font_id).unwrap();
                        // an installed copy may be one variable file
                        let bold = face.weight.0 == 700 || g.font_weight.0 == 700;
                        (face.families[0].0.clone(), g.glyph_id, bold)
                    })
                    .collect();
                (glyphs, run.natw)
            };
            let name = family.name;
            let (latin, width) = shape("cargo test 0O1l");
            for (from, id, weight) in &latin {
                assert_eq!(from, name, "style {style}");
                assert_ne!(*id, 0, "{name} style {style}");
                if style & ST_BOLD != 0 {
                    assert!(*weight, "{name} style {style}: not bold");
                }
            }
            assert!(
                (width - 15.0 * cell).abs() <= 1.0,
                "{name} style {style}: {width} left a grid of {cell}"
            );
            let (arabic, _) = shape("مُحَمَّد");
            for (from, id, _) in &arabic {
                assert_eq!(from, &arabic[0].0, "{name}: one word, two fonts");
                assert_ne!(*id, 0, "{name} style {style}");
            }
            let own = with_font(Some(name)).auto_arabic.is_none();
            let expect = if own {
                name
            } else {
                crate::bundled_fonts::ARABIC
            };
            assert_eq!(arabic[0].0, expect, "{name} style {style}");
            // joined: the letters between others take their own shapes
            let (joined, _) = shape("بيت");
            let apart: Vec<_> = ["ب", "ي", "ت"].map(|c| shape(c).0[0].1).into();
            assert!(
                joined.iter().all(|g| !apart.contains(&g.1)),
                "{name} style {style}: letters stand apart"
            );
        }
    }
}

#[test]
fn atlas_uploads_only_the_changed_page_but_restores_all_after_gpu_growth() {
    let mut atlas = Atlas::new();
    atlas.shelf_y = ATLAS_SIZE;
    atlas.alloc(8, 8).unwrap();
    assert_eq!(atlas.pages.len(), 2);
    atlas.uploaded();
    assert_eq!(atlas.uploads(false).count(), 0);
    atlas.alloc(8, 8).unwrap();
    let dirty: Vec<_> = atlas.uploads(false).map(|(page, _, _)| page).collect();
    assert_eq!(dirty, vec![1], "a glyph on page 1 must not upload page 0");
    let all: Vec<_> = atlas.uploads(true).map(|(page, _, _)| page).collect();
    assert_eq!(all, vec![0, 1], "a new GPU texture needs every page");
    let whole = |bytes: &[u8]| AtlasRect {
        y1: (bytes.len() / ROW_BYTES) as u32,
        ..AtlasRect::PAGE
    };
    assert!(atlas
        .uploads(true)
        .all(|(_, bytes, rect)| rect == whole(bytes)));
}

#[test]
fn a_new_glyph_uploads_its_own_pixels_and_not_the_page() {
    let mut atlas = Atlas::new();
    let sent = |atlas: &Atlas| atlas.uploads(false).map(|(_, _, r)| r).collect::<Vec<_>>();
    let at = |x0, y0, x1, y1| AtlasRect { x0, y0, x1, y1 };
    // a fresh texture is zeroed by the GPU, so only the white texel goes
    assert_eq!(sent(&atlas), vec![at(0, 0, 3, 3)]);
    atlas.uploaded();
    let (_, ax, ay) = atlas.alloc(10, 20).unwrap();
    assert_eq!(sent(&atlas), vec![at(ax, ay, ax + 10, ay + 20)]);
    // two glyphs before the next frame: one rectangle over both
    let (_, bx, by) = atlas.alloc(12, 30).unwrap();
    assert_eq!(sent(&atlas), vec![at(ax, ay, bx + 12, by + 30)]);
    atlas.uploaded();
    assert!(sent(&atlas).is_empty());
}

#[test]
fn icons_and_flags_come_from_the_bundled_fonts() {
    let mut r = Renderer::new(1.0, &Default::default(), 0.0);
    r.family = "Consolas".into();
    let families = |r: &mut Renderer, text: &str| -> Vec<String> {
        let glyphs = glyph_families(r, text);
        glyphs.into_iter().map(|(family, _)| family).collect()
    };
    assert_eq!(families(&mut r, "\u{f09b}"), [SYMBOLS_FAMILY]);
    assert_eq!(
        families(&mut r, "🇸🇦"),
        [FLAGS_FAMILY],
        "two letters, one flag"
    );
    assert_eq!(families(&mut r, "\u{f09b} a")[1..], ["Consolas"; 2]);
    // a terminal font with icons of its own keeps them
    r.family = SYMBOLS_FAMILY.into();
    assert!(family_has(r.font_system.db(), &r.family, '\u{f09b}'));
    assert!(!family_has(r.font_system.db(), "Consolas", '\u{f09b}'));
}

#[test]
fn atlas_reset_keeps_the_solid_rect_texel_out_of_glyph_slots() {
    let mut atlas = Atlas::new();
    atlas.pages.resize_with(MAX_PAGES as usize, Vec::new);
    atlas.dirty.resize(MAX_PAGES as usize, None);
    atlas.cur = MAX_PAGES - 1;
    atlas.shelf_y = ATLAS_SIZE;
    let (layer, x, y) = atlas.alloc(8, 8).unwrap();
    assert_eq!(atlas.generation, 1, "the full atlas must actually reset");
    for row in y..y + 8 {
        for col in x..x + 8 {
            let offset = ((row * ATLAS_SIZE + col) * 4) as usize;
            atlas.pages[layer as usize][offset..offset + 4].fill(0);
        }
    }
    for row in 0..3 {
        for col in 0..3 {
            let offset = ((row * ATLAS_SIZE + col) * 4) as usize;
            assert_eq!(&atlas.pages[0][offset..offset + 4], &[255; 4]);
        }
    }
}

#[test]
fn atlas_reuses_every_page_after_a_reset_and_rechecks_large_slots() {
    let mut atlas = Atlas::new();
    atlas.pages.resize_with(MAX_PAGES as usize, Vec::new);
    atlas.dirty.resize(MAX_PAGES as usize, None);
    atlas.cur = MAX_PAGES - 1;
    atlas.shelf_y = ATLAS_SIZE;
    let slot = atlas.alloc(ATLAS_SIZE - 1, ATLAS_SIZE - 1).unwrap();
    assert_eq!(
        slot,
        (1, 0, 0),
        "a full-page glyph cannot cover the white texel"
    );
    assert_eq!(atlas.generation, 1);
    assert_eq!(atlas.uploads(false).count(), MAX_PAGES as usize);
    for page in 2..MAX_PAGES {
        let slot = atlas.alloc(ATLAS_SIZE - 1, ATLAS_SIZE - 1).unwrap();
        assert_eq!(slot, (page, 0, 0));
        assert_eq!(
            atlas.generation, 1,
            "reuse the cleared pages before resetting"
        );
    }
}

/// The atlas grows a new page when one fills, keeping earlier glyphs —
/// instead of M10's wipe-everything reset.
#[test]
fn atlas_grows_pages_without_losing_earlier_glyphs() {
    let mut a = Atlas::new();
    assert_eq!(a.pages.len(), 1);
    // pack rows of tall slots until the first page must overflow. A
    // near-full-width slot per shelf forces a new shelf each alloc.
    let (w, h) = (ATLAS_SIZE - 8, 64);
    let rows_per_page = (ATLAS_SIZE / (h + 1)) as usize;
    let first = a.alloc(10, 10).unwrap();
    assert_eq!(first.0, 0, "first glyph on page 0");
    for _ in 0..rows_per_page + 1 {
        a.alloc(w, h);
    }
    assert_eq!(a.pages.len(), 2, "a second page was grown");
    assert_eq!(a.generation, 0, "no wholesale reset while under the cap");
    // page 0's white texel survived the growth (still opaque white)
    assert_eq!(&a.pages[0][0..4], &[255, 255, 255, 255]);
}

/// The renderer reads the batch-3 appearance from config and defaults to
/// the historical look (theme cursor, no unfocused cursor, 1px border).
#[test]
fn batch_three_appearance_reads_config_with_historical_defaults() {
    let d = crate::config::UserConfig::default();
    let r = Renderer::new(1.0, &d, 0.0);
    assert_eq!(r.cursor_color_override, None);
    assert!(!r.unfocused_cursor_hollow);
    let cfg: crate::config::UserConfig =
        serde_json::from_str(r##"{"cursor_color":"#22d3ee","unfocused_cursor":"hollow"}"##)
            .unwrap();
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r2.cursor_color_override, Some((0x22, 0xd3, 0xee)));
    assert!(r2.unfocused_cursor_hollow);
    // the override wins over the theme-derived colour
    assert_eq!(r2.cursor_color(), (0x22, 0xd3, 0xee));
}

/// Bold-as-bright lifts the normal colours to their bright equivalents
/// only when enabled and only for bold cells; true colour is untouched.
#[test]
fn bold_as_bright_lifts_normal_colours_only_when_enabled() {
    let d = crate::config::UserConfig::default();
    let r = Renderer::new(1.0, &d, 0.0);
    let red = AnsiColor::Named(NamedColor::Red);
    let bg = AnsiColor::Named(NamedColor::Background);
    // off: bold red stays the normal red palette entry
    let (fg_off, _, _) = r.cell_paint(red, bg, Flags::BOLD);
    assert_eq!(fg_off, r.palette[1]);
    let cfg: crate::config::UserConfig =
        serde_json::from_str(r#"{"bold_as_bright":true}"#).unwrap();
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    assert!(r2.bold_as_bright);
    let (fg_on, _, _) = r2.cell_paint(red, bg, Flags::BOLD);
    assert_eq!(fg_on, r2.palette[9], "bold red becomes bright red");
    // non-bold is untouched even when enabled
    let (fg_plain, _, _) = r2.cell_paint(red, bg, Flags::empty());
    assert_eq!(fg_plain, r2.palette[1]);
    // true colour is left alone
    let spec = AnsiColor::Spec(alacritty_terminal::vte::ansi::Rgb {
        r: 10,
        g: 20,
        b: 30,
    });
    let (fg_spec, _, _) = r2.cell_paint(spec, bg, Flags::BOLD);
    assert_eq!(fg_spec, (10, 20, 30));
    // the helper lifts indexed 0..=7 and leaves bright colours alone
    assert_eq!(brightened(AnsiColor::Indexed(1)), AnsiColor::Indexed(9));
    assert_eq!(brightened(AnsiColor::Indexed(9)), AnsiColor::Indexed(9));
    assert_eq!(
        brightened(AnsiColor::Named(NamedColor::Green)),
        AnsiColor::Named(NamedColor::BrightGreen)
    );
}

/// The High Contrast cell-text floor comes from config: a lower ratio
/// leaves a dim pair closer to its raw colour than the default 4.5 does.
#[test]
fn min_contrast_floor_comes_from_config() {
    let d = crate::config::UserConfig::default();
    let mut r = Renderer::new(1.0, &d, 0.0);
    assert_eq!(r.min_contrast, 4.5);
    let cfg: crate::config::UserConfig = serde_json::from_str(r#"{"min_contrast":2.0}"#).unwrap();
    let mut r2 = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r2.min_contrast, 2.0);
    // a dim gray on white: the 4.5 floor lifts it more than the 2.0 floor
    let dim = (120u8, 120u8, 120u8);
    let white = (255u8, 255u8, 255u8);
    let strict = r.cached_cell_contrast(dim, white);
    let lax = r2.cached_cell_contrast(dim, white);
    assert!(
        crate::a11y::contrast_ratio(strict, white) >= 4.5,
        "default floor enforced"
    );
    assert!(
        crate::a11y::contrast_ratio(lax, white) >= 2.0,
        "custom floor enforced"
    );
    assert!(
        crate::a11y::contrast_ratio(lax, white) < crate::a11y::contrast_ratio(strict, white),
        "a lower floor leaves the pair closer to raw"
    );
}

/// The line-height multiplier scales the terminal row height (and only
/// the terminal metrics — the chrome face is separate).
#[test]
fn line_height_multiplier_scales_the_terminal_cell() {
    let d = crate::config::UserConfig::default();
    let r = Renderer::new(1.0, &d, 0.0);
    let base = r.terminal_metrics.line_height;
    let cfg: crate::config::UserConfig = serde_json::from_str(r#"{"line_height":1.5}"#).unwrap();
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    let scaled = r2.terminal_metrics.line_height;
    assert!(scaled > base, "1.5× line height grows the row");
    assert!(
        (scaled / base - 1.5).abs() < 0.1,
        "row height tracks the multiplier: {base} -> {scaled}"
    );
    // the chrome (UI) cell height is unaffected by the terminal setting
    assert_eq!(r.ui_cell_h(), r2.ui_cell_h());
}

/// The renderer reads the configured weight (default 700).
#[test]
fn the_bold_weight_comes_from_the_config() {
    let d = crate::config::UserConfig::default();
    let r = Renderer::new(1.0, &d, 0.0);
    assert_eq!(r.bold_weight, 700);
    let cfg: crate::config::UserConfig = serde_json::from_str(r#"{"bold_weight":600}"#).unwrap();
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r2.bold_weight, 600);
}

/// Digit shaping is display-only: "arabic" always converts ASCII digits to
/// Arabic-Indic, "context" only on rows with Arabic letters, "none" keeps
/// them. The 1:1 conversion preserves the byte→column map.
#[test]
fn digit_shaping_converts_display_digits_only() {
    fn cell(col: usize, c: char) -> CellInfo {
        CellInfo {
            col,
            w: 1,
            c,
            zw: None,
            fg: (1, 1, 1),
            bg: (0, 0, 0),
            style: 0,
            ul: (0, 0, 0),
        }
    }
    let digits = vec![cell(0, '1'), cell(1, '7'), cell(2, '5')];
    let none = bidi_plan(
        &digits,
        false,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::None,
    )
    .unwrap();
    assert_eq!(none.segs[0].text, "175");
    let ar = bidi_plan(
        &digits,
        false,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::Arabic,
    )
    .unwrap();
    assert_eq!(ar.segs[0].text, "١٧٥");
    assert_eq!(ar.byte_cols.last().unwrap().2, 2, "column map preserved");
    let ctx_plain = bidi_plan(
        &digits,
        false,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::Context,
    )
    .unwrap();
    assert_eq!(
        ctx_plain.segs[0].text, "175",
        "no Arabic letter: stays ASCII"
    );
    let mixed = vec![cell(0, 'م'), cell(1, '1'), cell(2, '7')];
    let ctx_ar = bidi_plan(
        &mixed,
        false,
        (1, 1, 1),
        None,
        ParagraphDir::Default,
        crate::config::DigitShaping::Context,
    )
    .unwrap();
    assert!(
        ctx_ar.segs[0].text.contains('١'),
        "Arabic row converts digits"
    );
}

/// The inactive-pane dim and cursor thickness come from config and
/// default to a quarter faded and the cursor's own thickness.
#[test]
fn dim_and_cursor_thickness_read_config_with_historical_defaults() {
    let d = crate::config::UserConfig::default();
    let mut r = Renderer::new(1.0, &d, 0.0);
    assert_eq!(r.inactive_dim, 64);
    assert_eq!(r.cursor_thickness, 100);
    let cfg: crate::config::UserConfig =
        serde_json::from_str(r#"{"inactive_dim":80,"cursor_thickness":200}"#).unwrap();
    let r2 = Renderer::new(1.0, &cfg, 0.0);
    assert_eq!(r2.inactive_dim, 80);
    assert_eq!(r2.cursor_thickness, 200);
    // High Contrast scales the fade: default 64 -> 72, and 0 stays 0
    for (dim, want) in [(64, 72), (0, 0), (120, 135)] {
        (r.inactive_dim, r.high_contrast) = (dim, true);
        assert_eq!(r.fade(), want, "dim {dim}");
    }
}

/// The settings and shortcuts panels are chrome, not content: zooming
/// the terminal font must move the text UNDER them, never inflate the
/// panels themselves. Ctrl+wheel used to carry the whole card with it
/// until the ledger ran off the bottom of the window.
#[test]
fn a_trail_stretches_toward_the_cursor_and_lands_on_it() {
    let (from, to) = ((0, 0, 10, 20), (400, 0, 10, 20));
    let flight = Trail::corners(from, to, 0.03);
    let (behind, ahead) = (flight[0][0], flight[1][0]);
    assert!(behind > 0.0 && ahead < 410.0, "{flight:?}");
    assert!(ahead - behind > 30.0, "longer than the cursor: {flight:?}");
    let (lo, hi) = Trail::span(&flight, 10.0).unwrap();
    assert!((lo, hi) == (behind, ahead), "{lo}..{hi}");
    assert!(Trail::span(&flight, 21.0).is_none());
    let landed = Trail::corners(from, to, Trail::LIFE.as_secs_f32());
    assert!((landed[0][0] - 400.0).abs() < 0.5, "{landed:?}");
}

#[test]
fn typing_leaves_no_trail_and_a_flight_ends() {
    let mut r = test_renderer();
    let pane = (0, 0, 900, 600);
    let mut out = Vec::new();
    let w = r.cell_w as i32;
    for col in 0..4 {
        r.draw_trail(&mut out, pane, (col * w, 0, w, 20));
    }
    assert!(out.is_empty() && r.trail_deadline(Instant::now()).is_none());
    r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
    assert!(!out.is_empty() && r.trail_deadline(Instant::now()).is_some());
    r.trail_frame_done();
    assert!(r.trail.is_some(), "a frame that drew it goes on");
    r.trail_frame_done();
    assert!(r.trail.is_none(), "the cursor was hidden in the last one");
    r.draw_trail(&mut out, pane, (0, 0, w, 20));
    r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
    r.trail.as_mut().unwrap().at -= Trail::LIFE;
    out.clear();
    r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
    assert!(out.is_empty() && r.trail_deadline(Instant::now()).is_none());
    // the same place in another pane is not a jump
    r.draw_trail(&mut out, (900, 0, 900, 600), (900, 0, w, 20));
    assert!(out.is_empty());
}

#[test]
fn large_font_sizes_are_allowed_and_still_bounded() {
    assert_eq!(clamp_font_points(18.0), 18.0);
    assert_eq!(clamp_font_points(48.0), 48.0);
    assert_eq!(clamp_font_points(72.0), 72.0);
    assert_eq!(clamp_font_points(96.0), MAX_FONT_SIZE);
    assert_eq!(clamp_font_points(4.0), MIN_FONT_SIZE);
    // Live zoom and the settings stepper use this same bound.
    assert_eq!(clamp_font_points(DEFAULT_FONT_SIZE + 56.0), 72.0);
}

/// A see-through terminal is see-through to the edge of its sheet, its
/// margin included, and nothing around the sheet is.
#[test]
fn the_frame_is_solid_around_the_sheet_and_leaves_all_of_it() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    r.content_alpha = 128;
    let (fw, fh) = (1000, 600);
    for side in [0, 200] {
        let sheet = r.sheet_rect(fw, fh, side);
        let mut out = Vec::new();
        r.draw_frame(&mut out, fw, fh, sheet);
        let solid = c4(r.skin.frame, 255);
        let mut around = 0.0;
        for quad in out.chunks(6).take(4) {
            let edge = |i: usize, f: fn(f32, f32) -> f32, from: f32| {
                quad.iter().map(|v| v.pos[i]).fold(from, f)
            };
            let (x0, x1) = (edge(0, f32::min, 9e9), edge(0, f32::max, 0.0));
            let (y0, y1) = (edge(1, f32::min, 9e9), edge(1, f32::max, 0.0));
            assert!(quad.iter().all(|v| v.color == solid));
            let (x, y, w, h) = sheet;
            assert!(
                x1 <= x as f32 || x0 >= (x + w) as f32 || y1 <= y as f32 || y0 >= (y + h) as f32,
                "the frame covers part of the sheet"
            );
            around += (x1 - x0) * (y1 - y0);
        }
        assert_eq!(around as i32 + sheet.2 * sheet.3, fw * fh);
    }
}

/// UI/UX 2a: content alpha is premultiplied for the composition surface
/// and exactly the historical opaque color at 255.
#[test]
fn content_bg_is_premultiplied_and_opaque_at_255() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    assert_eq!(r.content_bg((10, 20, 30)), c4((10, 20, 30), 255));
    r.content_alpha = 128;
    let got = r.content_bg((10, 20, 30));
    let a = 128.0 / 255.0;
    assert!((got[0] - 10.0 / 255.0 * a).abs() < 1e-6);
    assert!((got[3] - a).abs() < 1e-6);
}

/// A toggle's track is at least 3:1 on its card in BOTH states (the OFF
/// track is the one that used to sit too close to it). The text is
/// `skin.rs`'s, and is tested there on every theme.
#[test]
fn toggle_states_clear_wcag_on_every_theme() {
    for theme in [None, Some("dark".to_string()), Some("light".to_string())] {
        let cfg = crate::config::UserConfig {
            theme: theme.clone(),
            ..Default::default()
        };
        let r = Renderer::new(1.0, &cfg, 0.0);
        let ratio = crate::a11y::contrast_ratio;
        let skin = &r.skin;
        assert!(ratio(skin.accent, skin.frame) >= 3.0, "ON track {theme:?}");
        assert!(
            ratio(r.toggle_off_track(), skin.frame) >= 3.0,
            "OFF track {theme:?}"
        );
        assert!(ratio(r.link_ink(), skin.sheet) >= 4.5, "link {theme:?}");
    }
}

#[test]
fn panels_ignore_the_terminal_font_size() {
    let cfg = crate::config::UserConfig::default();
    let mut small = Renderer::new(1.0, &cfg, 0.0);
    let mut big = Renderer::new(1.0, &cfg, 14.0);
    assert!(big.cell_h > small.cell_h, "the terminal font did grow");
    assert_eq!(
        small.ui_cell_h(),
        big.ui_cell_h(),
        "chrome metrics are fixed"
    );

    let (fw, fh) = (1400usize, 900usize);
    let a = small.settings_layout(fw, fh, "");
    let b = big.settings_layout(fw, fh, "");
    assert_eq!(
        (a.card.2, a.card.3),
        (b.card.2, b.card.3),
        "card size moved"
    );
    let places = |lay: &settings::Layout| {
        let rows = lay.lines.iter();
        rows.map(|l| (l.row, l.area, l.control, l.parts.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(places(&a), places(&b), "a row moved");
    // a click reads the layout outside the chrome pass: same rects
    big.use_ui_metrics(true);
    let drawn = big.settings_layout(fw, fh, "");
    big.use_ui_metrics(false);
    assert_eq!(b.card, drawn.card, "clicks miss what is drawn");
    assert_eq!(places(&b), places(&drawn));
    assert_eq!((b.nav, b.language), (drawn.nav, drawn.language));
    // the card still clears the tab bar, which DOES follow the font
    assert!(a.card.1 >= small.tab_bar_h() as i32);
    assert!(b.card.1 >= big.tab_bar_h() as i32);

    let n = crate::keybinds::Action::ALL.len();
    let sa = small.shortcuts_layout(fw, fh, n);
    let sb = big.shortcuts_layout(fw, fh, n);
    assert_eq!((sa.card.2, sa.card.3), (sb.card.2, sb.card.3));
    assert_eq!(sa.rowh, sb.rowh);
    // and the whole shortcuts ledger still fits on screen at 29pt
    assert!(
        sb.card.1 + sb.card.3 <= fh as i32,
        "the editor runs off-screen"
    );
}

/// The right-click menu: every row inside the card, hit-testable, and
/// a short window shows the rows that fit.
#[test]
fn the_menu_layout_lists_every_row_inside_its_card() {
    use crate::menu::Shape;
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let lay = r.menu_layout(1400, 900, &[Shape::Row; 12], 0, (700.0, 200.0), 288);
    assert_eq!(lay.rows.len(), 12);
    let (cx, cy, cw, ch) = lay.card;
    assert!(cx >= 0 && cy >= 0 && cx + cw <= 1400 && cy + ch <= 900);
    for &(_, (x, y, w, h)) in &lay.rows {
        assert!(x >= cx && y >= cy && x + w <= cx + cw && y + h <= cy + ch);
    }
    // the row under a point inside it is that row
    let (_, (x, y, w, h)) = lay.rows[3];
    assert_eq!(lay.row_at((x + w / 2) as f64, (y + h / 2) as f64), Some(3));
    // wherever the pointer is, the menu touches it: a click too low for
    // the menu to fit below and too high for it to fit above used to
    // send it to the top of the window
    for l in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(l);
        for py in [10.0, 250.0, 450.0, 600.0, 750.0] {
            let lay = r.menu_layout(1100, 760, &[Shape::Row; 15], 0, (600.0, py), 288);
            let (x, y, w, h) = lay.card;
            assert!(y as f64 <= py && py <= (y + h) as f64, "{py}: {y} {h}");
            assert!(y >= 0 && y + h <= 760);
            let again = menu_anchor_for((x as f64, y as f64), w);
            assert_eq!(
                r.menu_layout(1100, 760, &[Shape::Row; 15], 0, again, 288)
                    .card,
                lay.card
            );
        }
    }
    // a window too short for all of them shows the ones that fit
    let short = r.menu_layout(1400, 160, &[Shape::Row; 12], 0, (700.0, 10.0), 288);
    assert!(short.rows.len() < 12 && !short.rows.is_empty());
    // and the rest of them once it is scrolled, never past the last
    let end = r.menu_layout(1400, 160, &[Shape::Row; 12], 99, (700.0, 10.0), 288);
    assert_eq!(end.rows.last().map(|r| r.0), Some(11));
    assert_eq!(end.card, short.card);
    // a menu whose last rows are just out of reach still scrolls to them
    let mut shapes = vec![Shape::Quick; 4];
    shapes.extend([Shape::Rule, Shape::Row, Shape::Row, Shape::Row, Shape::Row]);
    let tall = r
        .menu_layout(1400, 900, &shapes, 0, (700.0, 10.0), 288)
        .card
        .3 as usize;
    for less in [0, 10, 40, 70, 100] {
        let fh = tall + 8 - less;
        let fit = r.menu_fit(fh, &shapes);
        let first = fit.reveal(0, shapes.len() - 1);
        let lay = r.menu_layout(1400, fh, &shapes, first, (700.0, 10.0), 288);
        assert_eq!(lay.rows.last().map(|r| r.0), Some(8), "{less} px short");
        assert_eq!(fit.reveal(first, 0), 0, "and back to the quick actions");
        assert_eq!(fit.at(fit.line(fit.last())), fit.last());
    }
}

/// The shortcuts editor: one strip per action, never squeezed. What does
/// not fit is a scroll away, and only what is in sight takes a click.
#[test]
fn the_shortcuts_scroll_to_every_action_in_any_window() {
    let n = crate::keybinds::Action::ALL.len();
    for (dpi, fw, fh) in [(1.0, 1400, 900), (1.0, 480, 360), (1.5, 480, 360)] {
        let mut r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
        for i in [0, n / 2, n - 1, 3] {
            r.reveal_shortcut((fw, fh), n, i);
            let lay = r.shortcuts_layout(fw, fh, n);
            let (cx, cy, cw, ch) = lay.card;
            assert!(cx >= 0 && cy >= 0 && cx + cw <= fw as i32 && cy + ch <= fh as i32);
            assert_eq!(lay.rows.len(), n);
            assert!(lay.rowh as f32 >= r.ui_cell_h(), "a row holds its text");
            assert!(lay.rows.windows(2).all(|p| p[1].1 == p[0].1 + p[0].3));
            let (x, y, w, h) = lay.rows[i];
            let (_, vy, _, vh) = lay.view;
            assert!(y >= vy && y + h <= vy + vh, "row {i} is not in sight");
            let (mx, my) = ((x + w / 2) as f64, (y + h / 2) as f64);
            assert_eq!(lay.row_at(mx, my), Some(i));
            // the title and the keys at the foot are no rows
            assert_eq!(lay.row_at(mx, (cy + 1) as f64), None);
            assert_eq!(lay.row_at(mx, (cy + ch - 1) as f64), None);
        }
        r.scroll_shortcuts((fw, fh), n, i32::MAX);
        let lay = r.shortcuts_layout(fw, fh, n);
        assert_eq!(lay.scroll, lay.scroll_max);
        r.scroll_shortcuts((fw, fh), n, i32::MIN);
        assert_eq!(r.shortcuts_scroll, 0);
    }
}

#[test]
fn session_color_is_drawn_by_chrome_and_yields_to_high_contrast() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let tab = TabInfo {
        title: "prod".into(),
        color: Some((251, 17, 83)),
        busy: false,
        attention: false,
        active: true,
        progress: None,
        icon: crate::icons::TERMINAL,
    };
    let mut out = Vec::new();
    r.draw_chrome(&mut out, 1400, 900, std::slice::from_ref(&tab), None, None);
    // on its icon, lifted only as far as it takes to be seen there
    let seen = crate::a11y::ensure_contrast((251, 17, 83), r.skin.sel, 3.0);
    assert!(out.iter().any(|v| vertex_rgb(v.color) == seen));
    r.high_contrast = true;
    out.clear();
    r.draw_chrome(&mut out, 1400, 900, &[tab], None, None);
    assert!(!out.iter().any(|v| vertex_rgb(v.color) == seen));
}

/// The menu button: a click on it registers, a click elsewhere on the bar
/// does not (so settings is reachable by mouse on any keyboard layout).
#[test]
fn settings_button_is_clickable() {
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let w = 1000;
    let (bx, by, bw, bh) = r.settings_button_rect(w);
    // a point inside the button hits
    assert!(r.settings_button_hit(w, (bx + bw / 2) as f64, (by + bh / 2) as f64));
    // where the tabs start does not
    let start = r.flip((20, 0, 1, 1), w).0;
    assert!(!r.settings_button_hit(w, start as f64, (by + bh / 2) as f64));
    // the button is in the bar's far half
    assert!(r.flip((bx, by, bw, bh), w).0 > w as i32 / 2);
}

#[test]
fn many_tabs_share_the_bar_before_any_is_hidden() {
    let r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
    let titles = ["a long folder name here"; 12];
    let shown = r.tab_rects(2200, &titles, 3);
    assert_eq!(shown.len(), 12, "none is out of sight");
    let shown = r.tab_rects(1500, &titles, 3).len();
    assert!(shown >= 7, "{shown}");
    // with room to spare each has the width it asks for
    let few = r.tab_rects(3000, &titles[..2], 0);
    assert!(few.iter().all(|t| t.2 == r.tab_width(titles[0])));
    // the widest give way first
    assert_eq!(share_bar(&[(10, 100), (10, 40)], 100), [60, 40]);
    assert_eq!(share_bar(&[(10, 100), (10, 100)], 100), [50, 50]);
    assert_eq!(share_bar(&[(30, 100), (10, 100)], 45), [30, 15]);
    assert_eq!(share_bar(&[(30, 100)], 20), [20]);
    assert!(share_bar(&[], 20).is_empty());
}

#[test]
fn one_tab_shows_in_the_narrowest_window() {
    for (dpi, width) in [(1.0, 360), (1.5, 540), (1.0, 480), (1.5, 640), (2.0, 720)] {
        let mut r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
        let shown = r.tab_rects(width, &["Admin"], 0);
        assert_eq!(shown.len(), 1);
        r.tabs_end = r.end_of_tabs(width, &shown);
        let icon = r.px(pt::TAB_PAD + pt::TAB_ICON);
        assert!(shown[0].2 >= icon, "{dpi} {width}: {}", shown[0].2);
        let [plus, _] = r.tab_controls(width);
        let end = r.flip(plus, width).0 + plus.2;
        assert!(end <= r.flip(r.tabs_button_rect(width), width).0);
    }
}

#[test]
fn tabs_that_do_not_fit_are_counted() {
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let titles = ["PowerShell"; 30];
    let shown = r.tab_rects(1100, &titles, 0).len();
    assert!(shown > 0 && shown < titles.len());
    assert_eq!(
        hidden_tabs_badge(titles.len() - shown).chars().next(),
        Some('+')
    );
    assert_eq!(hidden_tabs_badge(8), "+8");
    assert_eq!(
        hidden_tabs_badge(4000),
        "+99",
        "never wider than the button"
    );
}

#[test]
fn the_search_button_is_clickable_and_clear_of_the_others() {
    const W: usize = 1000;
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(lang);
        let search = r.tabs_button_rect(W);
        let (x, y) = (
            (search.0 + search.2 / 2) as f64,
            (search.1 + search.3 / 2) as f64,
        );
        assert!(r.tabs_button_hit(W, x, y));
        assert!(!r.settings_button_hit(W, x, y));
        let end = |rect: Rect| r.flip(rect, W).0 + rect.2;
        let start = r.flip(search, W).0;
        assert!(end(search) <= r.flip(r.settings_button_rect(W), W).0);
        assert!(end(r.settings_button_rect(W)) <= r.flip(r.window_buttons(W)[0], W).0);
        for control in r.tab_controls(W) {
            assert!(control.2 == 0 || end(control) <= start, "{control:?}");
        }
    }
    crate::lang::set(crate::lang::Lang::Ar);
}

/// SGR 2 on a bright foreground used to overflow `u8 * 2` (a debug
/// panic on the first faint character, wrapped garbage in release).
#[test]
fn dim_never_overflows_and_darkens() {
    assert_eq!(dim((255, 255, 255)), (170, 170, 170));
    // the measured tan foreground: every channel is above 127
    assert_eq!(dim(FG), (129, 122, 100));
    assert_eq!(dim((0, 0, 0)), (0, 0, 0));
    for c in [128u8, 200, 254] {
        let d = dim((c, c, c));
        let want = (c as u16 * 2 / 3) as u8;
        assert!(d.0 < c && d.0 == want, "dim({c}) = {d:?}, want {want}");
    }
}

/// The wave sits under the misspelled word of an Arabic sentence, where
/// the shaped layout put it, and under nothing else.
#[test]
fn a_misspelled_word_is_waved_where_it_is_drawn() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 4 };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    let rule = "─".repeat(40);
    p.advance(&mut t, format!("❯\u{a0}فلم teh حلص\r\n{rule}").as_bytes());
    let mut frame = crate::pane_frame::PaneFrame::new();
    frame.capture_grid(&t);
    frame.claude = true;
    let word = crate::spell::scan(&frame).words.remove(0);
    assert_eq!(word.word, "teh");
    frame.spell = vec![word];
    let rect = (0, 0, 800, 200);
    let view = PaneView {
        rect,
        focused: false,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: true,
        claude_from: None,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let red = c4(spell_underline(r.bg), 255);
    let mut out = Vec::new();
    r.draw_pane_with_selection(&mut out, &view, &frame, None);
    let wave: Vec<_> = out.iter().filter(|v| v.color == red).collect();
    let x0 = wave.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
    let x1 = wave.iter().map(|v| v.pos[0]).fold(0.0, f32::max);
    let boxes: Vec<_> = (6..9)
        .flat_map(|c| r.cell_geometry[&(rect, 0, c)].clone())
        .collect();
    let left = boxes.iter().map(|b| b.0).min().unwrap() as f32;
    let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap() as f32;
    assert!(
        (x0 - left).abs() <= 2.0 && (x1 - right).abs() <= 2.0,
        "wave {x0}..{x1}, word {left}..{right}"
    );
    frame.spell.clear();
    out.clear();
    r.draw_pane_with_selection(&mut out, &view, &frame, None);
    assert!(out.iter().all(|v| v.color != red));
}

/// The suggestion is painted after what is typed, also behind an Arabic
/// folder name, and the cells under it stay as they were.
#[test]
fn a_suggestion_is_painted_after_the_cursor() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 3 };
    for prompt in ["C:\\>git", "C:\\مشروع>git"] {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, prompt.as_bytes());
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&t);
        let view = PaneView {
            rect: (0, 0, 800, 200),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let grey = c4(faded(r.fg, r.bg), 255);
        let mut xs = |frame: &crate::pane_frame::PaneFrame, grey_only: bool| {
            let mut out = Vec::new();
            r.draw_pane_with_selection(&mut out, &view, frame, None);
            out.iter()
                .filter(|v| (v.color == grey) == grey_only)
                .map(|v| v.pos[0])
                .collect::<Vec<f32>>()
        };
        assert!(xs(&frame, true).is_empty(), "{prompt}");
        let typed_end = xs(&frame, false).into_iter().fold(0.0, f32::max);
        frame.ghost = " status".into();
        let ghost = xs(&frame, true);
        let from = ghost.iter().copied().fold(f32::MAX, f32::min);
        assert!(from + 1.0 >= typed_end, "{prompt}: {from} < {typed_end}");
        assert_eq!(frame.cells.iter().filter(|c| c.c == 's').count(), 0);

        // the branch: at the far end, and gone when the row is needed
        frame.ghost.clear();
        frame.branch = "main".into();
        assert!(
            xs(&frame, true).is_empty(),
            "{prompt}: no prompt, no branch"
        );
        frame.input_at = Some((0, 4));
        let branch = xs(&frame, true);
        let from = branch.iter().copied().fold(f32::MAX, f32::min);
        assert!(from > typed_end, "{prompt}: {from} < {typed_end}");
        frame.ghost = "long".repeat(8);
        let both = xs(&frame, true);
        frame.branch.clear();
        assert_eq!(both, xs(&frame, true), "{prompt}: the text comes first");
    }
}

/// Underline on an Arabic row used to vanish: the BiDi path shaped the
/// text and drew no decorations at all. It must emit underline rects,
/// placed through the layout (so they sit under the RTL glyphs).
#[test]
fn underline_survives_on_a_bidi_row() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 30, rows: 3 };
    let count_rows = |r: &mut Renderer, bytes: &[u8]| -> usize {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes);
        let mut out = Vec::new();
        let view = PaneView {
            rect: (0, 0, 600, 90),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        // an underline is a solid quad (page 0, white texel) th px tall
        let th = (r.cell_h / 14.0).max(1.0) as i32;
        r.draw_pane(&mut out, &view, &t);
        out.chunks(6)
            .filter(|q| {
                q[0].layer == 0.0
                    && q[0].uv == [WHITE_UV, WHITE_UV]
                    && (q[5].pos[1] - q[0].pos[1]).round() as i32 == th
            })
            .count()
    };
    let plain = count_rows(&mut r, "\u{645}\u{631}\u{62d}\u{628}\u{627}".as_bytes());
    let underlined = count_rows(
        &mut r,
        "\x1b[4m\u{645}\u{631}\u{62d}\u{628}\u{627}\x1b[0m".as_bytes(),
    );
    assert!(
        underlined > plain,
        "no underline quads on the Arabic row ({underlined} vs {plain})"
    );
}

/// A smooth scroll that has landed on a whole line draws an Arabic and
/// Hebrew row the same way a `Scroll::Delta` of those lines does. While
/// the fraction is still on screen the shaped boxes (x, width, RTL) do
/// not move; only the pixels do.
#[test]
fn settled_smooth_scroll_matches_the_whole_line_bidi_frame() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::{Dimensions, Scroll};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 4 };
    let bytes: String = [
        "latin-aaa\r\n",
        "مرحبا واحد\r\n",
        "latin-bbb\r\n",
        "שלום שתיים\r\n",
        "latin-ccc\r\n",
        "مرحبا ثلاثة\r\n",
        "latin-ddd\r\n",
        "שלום ארבע\r\n",
    ]
    .concat();
    let term = || {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, bytes.as_bytes());
        t
    };
    let pane = (0, 0, 800, 200);
    type SpanBox = (i32, i32, bool);
    type RowGeom = ((usize, usize), Vec<SpanBox>);
    let frame = |renderer: &mut Renderer, term: &Term<VoidListener>, scroll_px: i32| {
        let mut out = Vec::new();
        let view = PaneView {
            rect: pane,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px,
            peek_dir: ParagraphDir::Default,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        };
        renderer.draw_pane(&mut out, &view, term);
        let mut geom: Vec<RowGeom> = renderer
            .cell_geometry
            .iter()
            .filter(|((_, row, _), _)| *row != crate::scroll::PEEK_ROW)
            .map(|((_, row, col), spans)| ((*row, *col), spans.to_vec()))
            .collect();
        geom.sort_by_key(|entry| entry.0);
        (out, geom)
    };
    let same_quads = |a: &[crate::gpu::Vertex], b: &[crate::gpu::Vertex]| {
        a.len() == b.len()
            && a.iter().zip(b).all(|(p, q)| {
                p.pos == q.pos && p.uv == q.uv && p.layer == q.layer && p.color == q.color
            })
    };

    let mut held = term();
    let (whole_now, geom_now) = frame(&mut renderer, &held, 0);
    let shift = crate::scroll::offset_px(0.5, renderer.cell_h);
    assert!(shift > 0, "half a line must be a visible pixel offset");
    let (_shifted, geom_shifted) = frame(&mut renderer, &held, shift);
    assert_eq!(
        geom_shifted, geom_now,
        "a fractional offset moved the Arabic/Hebrew shaping"
    );
    assert!(
        geom_now.iter().any(|(_, spans)| spans.iter().any(|s| s.2)),
        "the row was not shaped as RTL"
    );
    // settling the same half plus another half is one whole line
    let history = held.grid().history_size() as i32;
    assert!(history >= 1);
    let mut smooth = crate::scroll::PaneScroll::default();
    let mut offset = smooth.apply_pixels(0, history, 0.5);
    assert!(smooth.subline > 0.0);
    offset = smooth.apply_pixels(offset, history, 0.5);
    assert_eq!(smooth.subline, 0.0);
    assert_eq!(offset, 1);
    assert_eq!(crate::scroll::offset_px(smooth.subline, renderer.cell_h), 0);
    held.scroll_display(Scroll::Delta(offset));
    let (settled, geom_settled) = frame(&mut renderer, &held, 0);

    let mut jumped = term();
    jumped.scroll_display(Scroll::Delta(1));
    let (whole_line, geom_line) = frame(&mut renderer, &jumped, 0);
    assert!(
        same_quads(&settled, &whole_line),
        "settled smooth scroll diverged from a one-line wheel"
    );
    assert_eq!(geom_settled, geom_line);
    assert!(
        !same_quads(&settled, &whole_now),
        "scrolling one line should reveal a different row"
    );
}

/// The history line peeking in keeps its SCP direction, and a search hit
/// on that line is drawn in the sliver.
#[test]
fn the_peek_row_keeps_its_paragraph_direction_and_search_hit() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 40, rows: 4 };
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(
        &mut term,
        "aaa\r\nbbb\r\nA\u{645}\u{631}\u{62d}\u{628}\u{627}\r\nccc\r\nddd\r\neee\r\n".as_bytes(),
    );
    let above = &term.grid()[Line(-1)];
    assert_eq!(above[Column(0)].c, 'A', "the peek line is the mixed row");
    let shift = 12;
    let pane = (0, 40, 800, 160);
    let draw = |renderer: &mut Renderer, dir: ParagraphDir, search: bool| {
        let start = Point::new(Line(-1), Column(0));
        let end = Point::new(Line(-1), Column(2));
        let range = start..=end;
        let mut out = Vec::new();
        let view = PaneView {
            rect: pane,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: search.then_some(&range),
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: shift,
            peek_dir: dir,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        };
        renderer.draw_pane(&mut out, &view, &term);
        let geom: Vec<(i32, i32, bool)> = renderer
            .cell_geometry
            .iter()
            .filter(|((_, row, _), _)| *row == crate::scroll::PEEK_ROW)
            .flat_map(|(_, spans)| spans.iter().copied())
            .collect();
        let top = out
            .chunks(6)
            .filter(|q| q[0].pos[1] < pane.1 as f32 + shift as f32)
            .count();
        (geom, top, out.len())
    };
    let (ltr, _, _) = draw(&mut renderer, ParagraphDir::Default, false);
    let (rtl, _, _) = draw(&mut renderer, ParagraphDir::Rtl, false);
    assert!(!ltr.is_empty(), "the peek row was not shaped");
    assert_ne!(ltr, rtl, "an SCP RTL stamp must move the mixed peek row");
    let (_, plain, _) = draw(&mut renderer, ParagraphDir::Default, false);
    let (_, hit, _) = draw(&mut renderer, ParagraphDir::Default, true);
    assert!(
        hit > plain,
        "the search hit on the peek row added no quads ({hit} vs {plain})"
    );
}

/// The history line peeking in keeps its SGR 58 underline colour, as the
/// same line does once it scrolls fully into the viewport.
#[test]
fn the_peek_row_keeps_its_underline_colour() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 30, rows: 3 };
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(
        &mut term,
        "\x1b[4;58;2;255;0;0mabcdef\x1b[0m\r\nb\r\nc\r\nd".as_bytes(),
    );
    let shift = renderer.cell_h as i32 - 1;
    let mut out = Vec::new();
    let view = PaneView {
        rect: (0, 0, 600, 90),
        focused: false,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: false,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: shift,
        peek_dir: ParagraphDir::Default,
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
    };
    renderer.draw_pane(&mut out, &view, &term);
    let red = [1.0, 0.0, 0.0, 1.0];
    assert!(
        out.chunks(6)
            .any(|q| q[0].uv == [WHITE_UV, WHITE_UV] && q[0].color == red),
        "the peek row drew its underline without the SGR 58 colour"
    );
}

/// SGR 4:x draws its own shape and SGR 58 its own colour, on grid rows
/// and on BiDi rows alike. Strikethrough keeps the text colour.
#[test]
fn underline_kinds_and_colour_draw_their_own_shapes() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let size = crate::term::TermSize { cols: 30, rows: 3 };
    // (y, colour) of every solid th-tall quad: underline and strike pieces
    let quads = |r: &mut Renderer, bytes: &str| -> Vec<(i32, [f32; 4])> {
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes.as_bytes());
        let mut out = Vec::new();
        let view = PaneView {
            rect: (0, 0, 600, 90),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let th = (r.cell_h / 14.0).max(1.0) as i32;
        r.draw_pane(&mut out, &view, &t);
        out.chunks(6)
            .filter(|q| {
                q[0].layer == 0.0
                    && q[0].uv == [WHITE_UV, WHITE_UV]
                    && (q[5].pos[1] - q[0].pos[1]).round() as i32 == th
            })
            .map(|q| (q[0].pos[1].round() as i32, q[0].color))
            .collect()
    };
    let rows = |q: &[(i32, [f32; 4])]| {
        let mut ys: Vec<i32> = q.iter().map(|&(y, _)| y).collect();
        ys.sort_unstable();
        ys.dedup();
        ys.len()
    };
    let text = "abcdefgh\x1b[0m";
    let single = quads(&mut r, &format!("\x1b[4m{text}"));
    assert_eq!((single.len(), rows(&single)), (1, 1), "single: one bar");
    let double = quads(&mut r, &format!("\x1b[4:2m{text}"));
    assert_eq!((double.len(), rows(&double)), (2, 2), "double: two bars");
    let curly = quads(&mut r, &format!("\x1b[4:3m{text}"));
    assert!(rows(&curly) >= 2, "curly: the wave leaves one row");
    let dotted = quads(&mut r, &format!("\x1b[4:4m{text}"));
    let dashed = quads(&mut r, &format!("\x1b[4:5m{text}"));
    assert_eq!((rows(&dotted), rows(&dashed)), (1, 1));
    assert!(
        dotted.len() > dashed.len() && dashed.len() > 1,
        "dots outnumber dashes, both are broken ({} / {})",
        dotted.len(),
        dashed.len()
    );

    let red = [1.0, 0.0, 0.0, 1.0];
    let coloured = quads(&mut r, &format!("\x1b[4;58;2;255;0;0m{text}"));
    assert!(!coloured.is_empty() && coloured.iter().all(|&(_, c)| c == red));
    let struck = quads(&mut r, &format!("\x1b[9;58;2;255;0;0m{text}"));
    assert!(!struck.is_empty() && struck.iter().all(|&(_, c)| c != red));
    let arabic = quads(
        &mut r,
        "\x1b[4:3;58;2;255;0;0m\u{645}\u{631}\u{62d}\u{628}\u{627}\x1b[0m",
    );
    assert!(rows(&arabic) >= 2, "curly on the BiDi path");
    assert!(
        arabic.iter().all(|&(_, c)| c == red),
        "colour on the BiDi path"
    );
}

/// The top-right bar draws for any text, and widens for a text longer
/// than its 34-cell floor instead of letting it run out of the box.
#[test]
fn changing_only_arabic_letter_colors_preserves_connected_glyph_forms() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut cells: Vec<_> = "بببب"
        .chars()
        .enumerate()
        .map(|(col, c)| CellInfo {
            col,
            c,
            w: 1,
            zw: None,
            fg: FG,
            bg: BG,
            style: 0,
            ul: FG,
        })
        .collect();
    let shape = |r: &mut Renderer, cells: &[CellInfo]| {
        r.cache_hot.clear();
        r.cache_cold.clear();
        r.draw_line_bidi(
            &mut Vec::new(),
            (0, 0, 1000, 100),
            0,
            0,
            1000,
            cells,
            false,
            None,
            ParagraphDir::Default,
            None,
            true,
        );
        r.cache_hot
            .values()
            .flat_map(|cached| cached.buffer.layout_runs())
            .flat_map(|line| line.glyphs.iter())
            .map(|g| (g.start, g.end, g.font_id, g.glyph_id))
            .collect::<Vec<_>>()
    };
    let mono = shape(&mut r, &cells);
    assert!(
        mono.iter()
            .map(|g| g.3)
            .collect::<std::collections::HashSet<_>>()
            .len()
            >= 3,
        "a connected beh word must use initial/medial/final forms: {mono:?}"
    );
    for cell in &mut cells {
        if cell.col % 2 == 0 {
            cell.fg = (255, 80, 80);
        }
    }
    let colored = shape(&mut r, &cells);
    assert_eq!(
        colored, mono,
        "syntax colors must not disconnect Arabic letters"
    );
}

#[test]
fn arabic_search_bar_keeps_the_count_plus_after_its_digits() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let tail = crate::search_tail(crate::SearchStatus::Counted(crate::SearchCount {
        at: None,
        total: 1000,
        capped: true,
    }));
    let text = tail.clone();
    let corner = Corner::Find {
        query: "HISTORY-OLD-",
        regex: false,
        count: tail,
    };
    r.draw_chrome(&mut Vec::new(), 1600, 600, &[], Some(corner), None);
    let run = r
        .cache_hot
        .iter()
        .find(|(key, _)| key.0.iter().any(|seg| seg.text == text))
        .map(|(_, run)| run)
        .expect("actual chrome run");
    let x = |byte| {
        run.buffer
            .layout_runs()
            .flat_map(|line| line.glyphs.iter())
            .find(|g| g.start <= byte && byte < g.end)
            .unwrap()
            .x
    };
    assert!(x(text.find("1000").unwrap()) < x(text.rfind('+').unwrap()));
}

#[test]
fn the_search_has_the_right_corner_and_buttons_that_take_clicks() {
    for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(lang);
        for (dpi, width) in [(1.0, 360), (1.0, 1200), (1.5, 700), (2.0, 2400)] {
            let r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
            let lay = r.find_layout(width);
            let (x, y, w, h) = lay.card;
            assert!(x >= 0 && x + w <= width as i32);
            assert!(x + w / 2 > width as i32 / 2 || w * 2 > width as i32);
            let mut all = vec![lay.field];
            all.extend(lay.buttons.iter().copied().filter(|b| b.2 > 0));
            assert!(lay.buttons[3].2 > 0, "it can always be closed");
            for (i, a) in all.iter().enumerate() {
                assert!(a.0 >= x && a.0 + a.2 <= x + w && a.1 >= y && a.1 + a.3 <= y + h);
                for b in &all[..i] {
                    assert!(a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0, "{a:?} on {b:?}");
                }
            }
            for (i, b) in lay.buttons.iter().enumerate().filter(|(_, b)| b.2 > 0) {
                let at = ((b.0 + b.2 / 2) as f64, (b.1 + b.3 / 2) as f64);
                assert_eq!(lay.hit(at.0, at.1), Some(Some(i)));
            }
            assert_eq!(lay.hit((x - 5) as f64, (y + 5) as f64), None);
            let mid = (lay.field.0 + lay.field.2 / 2) as f64;
            assert_eq!(lay.hit(mid, (y + h / 2) as f64), Some(None));
        }
        // the panel is painted over the card and hit before it
        for (width, side_w) in [(1100, 260), (1100, 495), (500, 260)] {
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            r.side_w = side_w;
            let (panel, ..) = r
                .side_geo(side_w, (width, 700), crate::side::Section::Tabs, false)
                .panel;
            let (x, _, w, _) = r.find_layout(width as usize).card;
            assert!(x + w <= panel || x >= panel + side_w, "{width} {side_w}");
            assert!(x >= 0 && x + w <= width);
        }
    }
    crate::lang::set(crate::lang::Lang::Ar);
}

#[test]
fn every_hit_in_view_is_found_by_place() {
    use alacritty_terminal::index::{Column, Line, Point};
    let at = |l, c| Point::new(Line(l), Column(c));
    let all = [
        at(0, 2)..=at(0, 4),
        at(1, 8)..=at(2, 1),
        at(4, 0)..=at(4, 0),
    ];
    for (point, inside) in [
        (at(0, 1), false),
        (at(0, 2), true),
        (at(0, 4), true),
        (at(0, 5), false),
        (at(1, 9), true),
        (at(2, 1), true),
        (at(2, 2), false),
        (at(4, 0), true),
        (at(5, 0), false),
    ] {
        assert_eq!(in_a_match(&all, point), inside, "{point:?}");
    }
    assert!(!in_a_match(&[], at(0, 0)));
}

/// A tab with OSC 9;4 progress draws its bar (track + fill) and the
/// fill follows the percent; an error is red, indeterminate is full width.
#[test]
fn tab_bar_draws_agent_progress() {
    use crate::term::{Progress, ProgressState};
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let tab = |p: Option<Progress>| TabInfo {
        title: "claude".into(),
        color: None,
        busy: false,
        attention: false,
        active: true,
        progress: p,
        icon: crate::icons::TERMINAL,
    };
    // the bar's quads: 2px tall, on the tab's bottom edge (track, then fill)
    let (_, y, _, h) = r.tab_face(0, 0);
    let bar_y = (y + h - 2) as f32;
    let skin = r.skin;
    let quads = |r: &mut Renderer, p: Option<Progress>| -> Vec<(f32, [f32; 4])> {
        let mut out = Vec::new();
        r.draw_chrome(&mut out, 800, 400, &[tab(p)], None, None);
        out.chunks(6)
            .filter(|q| q[0].pos[1] == bar_y && q[5].pos[1] - q[0].pos[1] == 2.0)
            .map(|q| (q[1].pos[0] - q[0].pos[0], q[0].color))
            .collect()
    };
    assert!(quads(&mut r, None).is_empty(), "no bar without progress");
    let half = quads(
        &mut r,
        Some(Progress {
            state: ProgressState::Normal,
            percent: 50,
        }),
    );
    let full = quads(
        &mut r,
        Some(Progress {
            state: ProgressState::Normal,
            percent: 100,
        }),
    );
    assert_eq!(half.len(), 2, "track + fill");
    let (w50, _) = half[1];
    let (w100, c100) = full[1];
    assert!((w100 - 2.0 * w50).abs() <= 2.0, "50%={w50} 100%={w100}");
    assert_eq!(w100, full[0].0, "100% fills the track");
    assert_eq!(c100, c4(skin.accent, 255), "working = the accent");
    let err = quads(
        &mut r,
        Some(Progress {
            state: ProgressState::Error,
            percent: 30,
        }),
    );
    assert_eq!(err[1].1, c4(skin.danger, 255), "error = red");
    let ind = quads(
        &mut r,
        Some(Progress {
            state: ProgressState::Indeterminate,
            percent: 0,
        }),
    );
    assert_eq!(ind[1].0, ind[0].0, "indeterminate spans the track");
    assert_eq!(
        progress_label(Progress {
            state: ProgressState::Paused,
            percent: 5
        }),
        "⏸ 5%"
    );
}

/// Phase C2: an engaged tab drag draws a 2px insertion caret at
/// `drag_tab_x`; clearing the field on release removes it.
#[test]
fn tab_bar_draws_the_drag_insertion_caret() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let (_, top, _, h) = r.tab_face(0, 0);
    let (top, h) = (top as f32, h as f32);
    let carets = |r: &mut Renderer| -> Vec<f32> {
        let tab = TabInfo {
            title: "بيان".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: None,
            icon: crate::icons::TERMINAL,
        };
        let mut out = Vec::new();
        r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
        out.chunks(6)
            .filter(|q| {
                q[0].pos[1] == top
                    && q[1].pos[0] - q[0].pos[0] == 2.0
                    && q[5].pos[1] - q[0].pos[1] == h
            })
            .map(|q| q[0].pos[0])
            .collect()
    };
    assert!(carets(&mut r).is_empty(), "no caret without a drag");
    r.drag_tab_x = Some(120);
    assert_eq!(
        carets(&mut r),
        vec![119.0],
        "caret at the slot's leading edge"
    );
    r.drag_tab_x = None;
    assert!(carets(&mut r).is_empty(), "caret cleared on release");
}

/// The mark of an administrator window is a warning, so it is in the bar
/// with one tab and with more than fit, whichever way the bar runs.
#[test]
fn the_administrator_mark_has_its_place_in_both_directions() {
    use crate::lang::Lang;
    for lang in [Lang::Ar, Lang::En] {
        crate::lang::set(lang);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (count, width) in [(1, 620), (4, 620), (12, 620), (12, 1280)] {
            let tabs: Vec<_> = (0..count)
                .map(|i| TabInfo {
                    title: "project folder".into(),
                    color: None,
                    busy: false,
                    attention: false,
                    active: i == 0,
                    progress: None,
                    icon: crate::icons::TERMINAL,
                })
                .collect();
            let warn = c4(r.skin.warn, 255);
            let mut out = Vec::new();
            let label = crate::elevate::title_badge(true);
            r.draw_chrome(&mut out, width, 400, &tabs, None, label);
            let mark: Vec<_> = (out.iter().filter(|v| v.color == warn))
                .map(|v| v.pos[0])
                .collect();
            assert!(!mark.is_empty(), "{lang:?}: {count} tabs in {width}");
            let search = r.tabs_button_rect(width);
            for b in (r.tab_controls(width).into_iter().chain([search])).filter(|b| b.2 > 0) {
                let (from, to) = (b.0 as f32, (b.0 + b.2) as f32);
                assert!(mark.iter().all(|x| *x <= from || *x >= to), "{lang:?}");
            }
        }
    }
    crate::lang::set(Lang::Ar);
}

/// In a search field the caret is where the next letter goes: at the end
/// of what is typed, on the side that text runs to, and a long text shows
/// its last letter.
#[test]
fn the_search_caret_follows_the_text_that_is_typed() {
    use crate::lang::Lang;
    let rect = (0, 0, 400, 36);
    for lang in [Lang::Ar, Lang::En] {
        crate::lang::set(lang);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let accent = c4(r.skin.accent, 255);
        for (query, end_is_right) in [("cargo run", true), ("تبويب جديد", false)] {
            for times in [1, 12] {
                let query = vec![query; times].join(" ");
                let mut out = Vec::new();
                r.search_field(&mut out, rect, &query, "", true);
                let ink = c4(r.skin.text, 255);
                let xs = |c: [f32; 4]| -> Vec<f32> {
                    (out.iter().filter(|v| v.color == c))
                        .map(|v| v.pos[0])
                        .collect()
                };
                let (caret, text) = (xs(accent)[0], xs(ink));
                let left = text.iter().copied().fold(f32::MAX, f32::min);
                let right = text.iter().copied().fold(f32::MIN, f32::max);
                let (near, far) = if end_is_right {
                    (right, left)
                } else {
                    (left, right)
                };
                assert!(
                    (caret - near).abs() < 6.0 && (caret - far).abs() > 20.0,
                    "{lang:?} {query}: caret {caret}, text {left} to {right}"
                );
            }
        }
    }
    crate::lang::set(Lang::Ar);
}

/// Phase C3a: a pane swap drag outlines the target pane with a 2px
/// border; clearing the field removes it.
#[test]
fn chrome_outlines_the_pane_swap_target() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let strips = |r: &mut Renderer| -> Vec<(f32, f32, f32, f32)> {
        let tab = TabInfo {
            title: "x".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: None,
            icon: crate::icons::TERMINAL,
        };
        let mut out = Vec::new();
        r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
        out.chunks(6)
            .map(|q| {
                (
                    q[0].pos[0],
                    q[0].pos[1],
                    q[1].pos[0] - q[0].pos[0],
                    q[5].pos[1] - q[0].pos[1],
                )
            })
            .filter(|&t| {
                t == (10.0, 40.0, 200.0, 2.0)
                    || t == (10.0, 138.0, 200.0, 2.0)
                    || t == (10.0, 40.0, 2.0, 100.0)
                    || t == (208.0, 40.0, 2.0, 100.0)
            })
            .collect()
    };
    assert!(strips(&mut r).is_empty(), "no outline without a drag");
    r.pane_swap_rect = Some((10, 40, 200, 100));
    assert_eq!(strips(&mut r).len(), 4, "four border strips");
    r.pane_swap_rect = None;
    assert!(strips(&mut r).is_empty(), "outline cleared on release");
}

/// The quick actions share the menu's first line, a rule is thin, and
/// the first quick action is where reading starts.
#[test]
fn quick_actions_share_one_line_and_a_rule_is_thin() {
    use crate::menu::Shape::{Quick, Row, Rule};
    let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
        crate::lang::set(lang);
        let shapes = [Quick, Quick, Quick, Rule, Row, Row];
        let lay = r.menu_layout(1400, 900, &shapes, 0, (700.0, 200.0), 288);
        let at: Vec<Rect> = lay.rows.iter().map(|r| r.1).collect();
        assert!(at[..3].iter().all(|q| q.1 == at[0].1 && q.3 == at[0].3));
        assert_eq!(at[0].0 < at[1].0, !crate::lang::rtl());
        assert_eq!(at[3].1, at[0].1 + at[0].3);
        assert!(at[3].3 * 2 < at[4].3);
        assert_eq!(at[5].1, at[4].1 + at[4].3);
        let (_, y, _, h) = lay.card;
        assert!(at[5].1 + at[5].3 < y + h);
    }
    crate::lang::set(crate::lang::Lang::Ar);
}

/// A menu is as wide as its words are in this language: Russian and German
/// used to be cut by a width that fitted Arabic and English.
#[test]
fn no_menu_label_is_cut_in_any_language() {
    use crate::lang::{set, Lang};
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let keymap = crate::keybinds::effective_map(&crate::config::UserConfig::default());
    for lang in Lang::ALL {
        set(lang);
        r.language_changed();
        let menu = crate::context_menu_rows(true, 2, false, false, true);
        let history = crate::menu::HISTORY.iter();
        let history = history.map(|&a| (crate::PaletteRow::Builtin(a), a.label().to_string()));
        for (listed, quick) in [(menu, true), (history.collect::<Vec<_>>(), false)] {
            let shapes = crate::menu::shapes(&listed, quick);
            let hints: Vec<_> = (listed.iter())
                .map(|(row, _)| crate::row_shortcut(&keymap, row))
                .collect();
            let end = |row: &crate::PaletteRow| match row {
                crate::PaletteRow::Sub(_) => MenuEnd::Arrow,
                _ => MenuEnd::Nothing,
            };
            let needs: Vec<_> = (listed.iter().zip(&hints).zip(shapes))
                .map(|(((row, label), hint), shape)| MenuNeed {
                    label,
                    hint,
                    end: end(row),
                    quick: shape == crate::menu::Shape::Quick,
                })
                .collect();
            let width = r.menu_width(&needs);
            r.use_ui_metrics(true);
            let quicks = needs.iter().filter(|n| n.quick).count().max(1) as i32;
            let inner = width - r.px(pt::MENU_PAD) * 2;
            for need in &needs {
                let tail = match need.end {
                    MenuEnd::Arrow => r.px(pt::ICON) + (r.cell_h * 0.5).round() as i32,
                    _ => r.hint_width(need.hint),
                };
                let room = inner - r.px(20.0) - tail - r.em(pt::ICON) - r.px(11.0);
                // a quick action's name may be narrowed by a fifth
                let (room, size) = match need.quick {
                    true => ((inner / quicks - r.px(4.0)) * 5 / 4, QUICK_TEXT),
                    false => (room, 1.0),
                };
                let saved = r.apply_panel_fit(size);
                let seg = [Seg::plain(need.label, r.fg)];
                let wide = r.measure(&seg, true).ceil() as i32;
                r.restore_panel(saved);
                assert!(wide <= room, "{lang:?}: {} {wide} in {room}", need.label);
            }
            r.use_ui_metrics(false);
        }
    }
    set(Lang::Ar);
}

/// Tamil in Windows' font is wider than any script in the fonts here.
#[test]
fn long_first_actions_widen_a_menu_past_its_limit() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let label = "Select everything there is in here";
    let need = || MenuNeed {
        label,
        hint: "",
        end: MenuEnd::Nothing,
        quick: true,
    };
    let width = r.menu_width(&[need(), need(), need(), need()]);
    let cell = (width - r.px(pt::MENU_PAD) * 2) / 4 - r.px(4.0);
    let wide = r.ui_width(&[Seg::plain(label, (0, 0, 0))]) as f32 * QUICK_TEXT;
    assert!(width > r.em(520.0), "{width}");
    assert!(wide <= cell as f32 * 1.25, "{wide} in {cell}");
}

/// M44: a hint chip draws at its column on a grid row, and clearing the
/// chips removes it — the overlay costs nothing on a still frame.
#[test]
fn hint_chips_draw_at_their_cell_and_clear() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let verts = |r: &mut Renderer| -> usize {
        let tab = TabInfo {
            title: "x".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: None,
            icon: crate::icons::TERMINAL,
        };
        let mut out = Vec::new();
        r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
        out.len()
    };
    let base = verts(&mut r);
    r.hint_chips = vec![((10, 40, 200, 100), 0, 2, "a".into(), true)];
    assert!(verts(&mut r) > base, "chip drawn while armed");
    r.hint_chips = Vec::new();
    assert_eq!(verts(&mut r), base, "chip cleared with the hints");
}

/// The chrome's cell is smaller than the terminal's at most font sizes.
/// Chips measured with it drifted from their words, right and down.
#[test]
fn hint_chips_lie_on_the_terminals_grid() {
    let config = crate::config::UserConfig {
        font_size: Some(24.0),
        ..Default::default()
    };
    let mut r = Renderer::new(1.5, &config, 0.0);
    let (cell_w, cell_h) = (r.cell_w, r.cell_h);
    assert!((r.ui_cell_w() - cell_w).abs() > 1.0, "the cells differ");
    r.hint_chips = vec![((0, 0, 1900, 900), 10, 50, "a".into(), true)];
    r.use_ui_metrics(true);
    let mut out = Vec::new();
    r.draw_hint_chips(&mut out, (0, 0, 1920, 1080));
    let at = out[0].pos;
    assert_eq!(at[0], (50.0 * cell_w).round());
    assert_eq!(at[1], (10.0 * cell_h).round());
    assert_eq!(out[4].pos[1] - at[1], cell_h.ceil());
    assert_ne!(r.cell_w, cell_w, "the chrome goes on in its own metrics");
}

/// Lines that went by are let go; what is on screen is not shaped again.
#[test]
fn shaped_lines_that_went_by_are_dropped() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let on_screen = [Seg::plain("always here", FG)];
    for i in 0..200 {
        r.begin_frame();
        let key: RunKey = (
            on_screen.to_vec(),
            false,
            false,
            r.metrics.font_size.to_bits(),
            false,
        );
        let held = r.cache_hot.contains_key(&key) || r.cache_cold.contains_key(&key);
        assert!(held || i == 0, "shaped again at {i}");
        r.ensure_shaped(&on_screen, false);
        for row in 0..5 {
            let text = format!("{i}-{row} {}", "text ".repeat(40));
            r.ensure_shaped(&[Seg::plain(text, FG)], false);
        }
    }
    let held: usize = r
        .cache_hot
        .keys()
        .chain(r.cache_cold.keys())
        .map(run_chars)
        .sum();
    assert!(held < 3 * CACHE_CHARS, "{held} characters held");
    assert_eq!(
        r.hot_chars,
        r.cache_hot.keys().map(run_chars).sum::<usize>()
    );
}

/// The words of lines that went by are let go too, and a new line made of words
/// seen before shapes none of them.
#[test]
fn shaped_words_are_reused_and_dropped() {
    let mut r = test_renderer();
    r.ensure_shaped(&[Seg::plain("مرحبا بكم في بيان", FG)], false);
    let words = r.font_system.shape_run_cache.len();
    r.ensure_shaped(&[Seg::plain("بيان في بكم مرحبا", FG)], false);
    assert_eq!(r.font_system.shape_run_cache.len(), words);
    for frame in 0..40 {
        r.begin_frame();
        for row in 0..10 {
            let line: String = (0..50).map(|w| format!("س{frame}ك{row}ل{w} ")).collect();
            r.ensure_shaped(&[Seg::plain(line, FG)], false);
        }
    }
    r.begin_frame();
    let held = r.font_system.shape_run_cache.len();
    assert!(held <= CACHE_WORDS, "{held} words held");
}

/// A word taken from the cache is laid out as one shaped for its line: the same
/// bracket in both directions, after other text, in another colour and weight.
#[test]
fn a_word_from_the_cache_is_the_word_shaped() {
    let lines = [
        "(a) b",
        "(مرحبا) بكم",
        "قال (b) ثم (مرحبا)",
        "b (a) قال 123",
        "١٢٣ 123 (a)",
        "fi => مرحبا fi =>",
    ];
    let laid = |r: &mut Renderer, text: &str, fg, style| {
        let seg = Seg {
            text: text.into(),
            fg,
            style,
        };
        let key = r.ensure_shaped(&[seg, Seg::plain(" (مرحبا)", FG)], false);
        let runs = r.cache_hot[&key].buffer.layout_runs();
        runs.flat_map(|run| run.glyphs.to_vec())
            .map(|g| {
                let place = (g.start, g.end, g.x.to_bits(), g.w.to_bits());
                (g.glyph_id, g.font_id, g.color_opt, place)
            })
            .collect::<Vec<_>>()
    };
    let mut warm = test_renderer();
    for (fg, style) in [(FG, 0), ((0xff, 0, 0), 0), (FG, ST_BOLD)] {
        for text in lines {
            let mut cold = test_renderer();
            assert_eq!(
                laid(&mut warm, text, fg, style),
                laid(&mut cold, text, fg, style),
                "{text}"
            );
        }
    }
}

/// A command's light stays off the first letter wherever there is padding.
#[test]
fn a_commands_light_is_beside_the_text() {
    let pane = (14, 40, 300, 200);
    assert_eq!(light_rect(pane, 14), (9, 40, 3, 200));
    assert_eq!(light_rect(pane, 4), (10, 40, 3, 200));
    assert_eq!(light_rect(pane, 0), (14, 40, 3, 200));
    assert_eq!(light_rect(pane, -2).0, 14);
}

/// The kept command covers one row and never leaves its pane.
#[test]
fn a_kept_command_stays_on_the_panes_first_row() {
    let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
    let mut sticky = crate::term::Sticky {
        abs: 0,
        cmd: "cargo test ملف ".repeat(40).into(),
        exit: Some(1),
    };
    let pane = (50, 40, 300, 200);
    let band = sticky_rect(pane, r.cell_h);
    assert_eq!(band.3, r.cell_h.round() as i32 + 1);
    let mut out = Vec::new();
    r.draw_sticky(&mut out, pane, &sticky);
    let texts = out.len();
    assert!(texts > 6 * 6, "text is drawn, not only the band");
    let (left, right) = (band.0 as f32, (band.0 + band.2) as f32);
    let (top, bottom) = (band.1 as f32, (band.1 + band.3) as f32);
    for v in &out {
        assert!(v.pos[0] >= left && v.pos[0] <= right, "{:?}", v.pos);
        assert!(v.pos[1] >= top && v.pos[1] <= bottom, "{:?}", v.pos);
    }
    // a pane too narrow for any text still draws, and does not panic
    sticky.cmd = "ls".into();
    r.draw_sticky(&mut out, (0, 0, 10, 4), &sticky);
}

/// Solid rects always reference page 0 (the white texel lives there).
#[test]
fn solid_rects_target_page_zero() {
    let mut out = Vec::new();
    push_rect(
        &mut out,
        (0, 0, 100, 100),
        10,
        10,
        20,
        20,
        [1.0, 0.0, 0.0, 1.0],
    );
    assert!(out.iter().all(|v| v.layer == 0.0));
}

fn highlight_spans_whole(
    glyphs: &[crate::mouse::GlyphSpan],
    text: &str,
    b0: usize,
    b1: usize,
) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut open: Option<(f32, f32)> = None;
    let mut parts: Vec<(f32, f32, bool)> = Vec::new();
    for glyph in glyphs {
        let cluster = &text[glyph.start..glyph.end];
        let mut units: Vec<(usize, usize)> = Vec::new();
        let mut joined = false;
        for (i, c) in cluster.char_indices() {
            let glue = crate::bidi::is_combining(c)
                || c == '\u{200d}'
                || joined
                || matches!(c as u32, 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
            joined = c == '\u{200d}';
            match units.last_mut() {
                Some(u) if glue => u.1 = i + c.len_utf8(),
                _ => units.push((i, i + c.len_utf8())),
            }
        }
        let n = units.len().max(1);
        let w = glyph.w / n as f32;
        parts.clear();
        for (k, &(s, e)) in units.iter().enumerate() {
            let slot = if glyph.rtl { n - 1 - k } else { k };
            let (s, e) = (glyph.start + s, glyph.start + e);
            parts.push((glyph.x + w * slot as f32, w, e > b0 && s < b1));
        }
        // visual order inside the glyph, so a span stays contiguous
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(x, w, hit) in &parts {
            if hit {
                open = Some(open.map_or((x, x + w), |(lo, hi)| (lo.min(x), hi.max(x + w))));
            } else if let Some((lo, hi)) = open.take() {
                if hi > lo {
                    out.push((lo, hi - lo));
                }
            }
        }
    }
    if let Some((lo, hi)) = open {
        if hi > lo {
            out.push((lo, hi - lo));
        }
    }
    out
}

/// Passing over the glyphs of other cells must not change a box.
#[test]
fn a_cells_boxes_do_not_depend_on_the_glyphs_passed_over() {
    let pieces = [
        "ل",
        "ا",
        "لا",
        "لَا",
        "مَّ",
        "ab",
        " ",
        "١٢",
        "é",
        "e\u{301}",
        "👩\u{200d}💻",
        "-",
        "שלום",
    ];
    let mut seed = 7u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as usize % n
    };
    for _ in 0..3000 {
        let mut text = String::new();
        let mut glyphs = Vec::new();
        for _ in 0..next(14) {
            let start = text.len();
            text.push_str(pieces[next(pieces.len())]);
            glyphs.push(crate::mouse::GlyphSpan {
                x: next(40) as f32 * 2.5,
                w: next(4) as f32 * 5.0,
                start: if next(12) == 0 { text.len() } else { start },
                end: text.len(),
                rtl: next(2) == 0,
            });
        }
        let mut cuts: Vec<usize> = text.char_indices().map(|c| c.0).collect();
        cuts.push(text.len());
        let (a, b) = (cuts[next(cuts.len())], cuts[next(cuts.len())]);
        let (b0, b1) = (a.min(b), a.max(b));
        assert_eq!(
            highlight_spans(&glyphs, &text, b0, b1),
            highlight_spans_whole(&glyphs, &text, b0, b1),
            "{text:?} {b0}..{b1}"
        );
    }
}

#[test]
#[ignore = "measurement"]
fn measure_frame_building() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let word = [
        "fn main",
        "let x = 42;",
        "return Ok(())",
        "// note",
        "self.grid",
    ];
    let ar = ["مرحبا", "هذا نص", "عربي طويل", "للقياس", "السطر"];
    for kind in ["plain", "colour", "arabic"] {
        for (cols, rows) in [(120usize, 40usize), (200, 50)] {
            let mut r = test_renderer();
            let size = crate::term::TermSize { cols, rows };
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            let mut s = String::from("\x1b[H");
            for y in 0..rows {
                let (mut x, mut n) = (0, y);
                loop {
                    let w = if kind == "arabic" {
                        ar[n % 5]
                    } else {
                        word[n % 5]
                    };
                    let l = w.chars().count() + 1;
                    if x + l >= cols {
                        break;
                    }
                    if kind == "colour" {
                        s += &format!("\x1b[{}m", 31 + n % 6);
                    }
                    s += w;
                    s.push(' ');
                    x += l;
                    n += 1;
                }
                if y + 1 < rows {
                    s += "\r\n";
                }
            }
            p.advance(&mut t, s.as_bytes());
            let view = PaneView {
                rect: (
                    0,
                    0,
                    (cols as f32 * r.cell_w) as i32,
                    (rows as f32 * r.cell_h) as i32,
                ),
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: true,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut frame = crate::pane_frame::PaneFrame::new();
            let mut out = Vec::new();
            let (mut copy, mut build) = (Vec::new(), Vec::new());
            for i in 0..150u32 {
                // one letter changes in one row, as when typing
                p.advance(
                    &mut t,
                    format!("\x1b[5;5H{}", (b'a' + (i % 26) as u8) as char).as_bytes(),
                );
                let a = Instant::now();
                frame.capture_grid(&t);
                let b = Instant::now();
                r.begin_frame();
                out.clear();
                r.draw_pane_with_selection(&mut out, &view, &frame, None);
                if i >= 50 {
                    copy.push(b - a);
                    build.push(b.elapsed());
                }
            }
            copy.sort();
            build.sort();
            println!("FRAME {kind} {cols}x{rows} copy p50={:.0?} build p50={:.0?} p95={:.0?} quads={} bytes={}",
                copy[50], build[50], build[95], out.len() / 6, std::mem::size_of_val(out.as_slice()));
        }
    }
}

/// Pictures for a person to look at: Arabic beside Latin in each bundled
/// font, or in `BAYAN_PICTURE=family:size:scale,...`, as PNG files in the
/// folder `BAYAN_PICTURE_DIR`, the temp folder without one.
#[test]
#[ignore = "writes pictures, checks nothing"]
fn picture_of_terminal_fonts() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    const TEXT: &str = "\x1b[32mjagy@pc\x1b[0m \x1b[34m~/bayan\x1b[0m $ cargo test --release\r\n\
        fn main() { let x = a[0] != b && c >= 10; } // 0O 1lI\r\n\
        \x1b[1mbold text\x1b[0m  \x1b[3mitalic text\x1b[0m  \x1b[33mwarning:\x1b[0m unused -> value\r\n\
        مرحبًا بك في بيان، هذه جملة عربية طويلة للقراءة\r\n\
        \x1b[1mخط عريض\x1b[0m  مُحَمَّد يكتب cargo build ثم يقرأ النتيجة 175\r\n\
        ┌──────────┬───────┐  Привет  Ελληνικά\r\n\
        │ total    │  1024 │  $ git commit -m \"نص\"";
    let dir = std::env::var_os("BAYAN_PICTURE_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let wanted = std::env::var("BAYAN_PICTURE").unwrap_or_else(|_| {
        let all = crate::bundled_fonts::FAMILIES.iter();
        all.map(|f| format!("{}:16:1.5", f.name))
            .collect::<Vec<_>>()
            .join(",")
    });
    for one in wanted.split(',') {
        let mut parts = one.split(':');
        let family = parts.next().unwrap();
        let size: f32 = parts.next().unwrap().parse().unwrap();
        let scale: f32 = parts.next().unwrap().parse().unwrap();
        let cfg = crate::config::UserConfig {
            font_family: Some(family.into()),
            font_size: Some(size),
            ..Default::default()
        };
        let mut r = Renderer::new(scale, &cfg, 0.0);
        let (cols, rows) = (58, 7);
        let size_in_cells = crate::term::TermSize { cols, rows };
        let mut term = Term::new(Config::default(), &size_in_cells, VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut term, TEXT.as_bytes());
        let (w, h) = (
            (cols as f32 * r.cell_w).ceil() as u32 + 8,
            (rows as f32 * r.cell_h) as u32 + 8,
        );
        let view = PaneView {
            rect: (0, 0, w as i32, h as i32),
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&term);
        r.begin_frame();
        let mut out = Vec::new();
        r.draw_pane_with_selection(&mut out, &view, &frame, None);
        let bg = [r.bg.0, r.bg.1, r.bg.2].map(|c| f32::from(c) / 255.0);
        let mut canvas = crate::paint::Canvas::new(w, h, false);
        canvas.draw((0, h), |strip| {
            strip.clear([bg[0], bg[1], bg[2], 1.0]);
            strip.paint(&out, |layer| {
                Some(crate::paint::Texels {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    rgba: r.atlas.pages.get(layer as usize)?,
                })
            });
        });
        let file = dir.join(format!("{family}-{size}-{scale}.png"));
        let pixels = canvas.rows(0, h);
        image::save_buffer(&file, pixels, w, h, image::ExtendedColorType::Rgba8).unwrap();
        println!("{} cell {}x{}", file.display(), r.cell_w, r.cell_h);
    }
}

/// Not a strict assert (CI timing is flaky) — prints the win.
#[test]
fn measure_cache_speedup_probe() {
    let mut r = test_renderer();
    let rows: Vec<[Seg; 1]> = (0..40)
        .map(|i| {
            [Seg::plain(
                format!("line {i} of some shell output مع عربية"),
                FG,
            )]
        })
        .collect();
    let t0 = Instant::now();
    for row in &rows {
        r.measure(row, false);
    }
    let cold = t0.elapsed();
    let t1 = Instant::now();
    for _frame in 0..100 {
        for row in &rows {
            r.measure(row, false);
        }
    }
    let warm_100 = t1.elapsed();
    eprintln!("PROBE shape 40 rows cold  = {cold:?}");
    eprintln!(
        "PROBE 100 cached frames   = {warm_100:?} (per frame: {:?})",
        warm_100 / 100
    );
}

/// Grid rows go through a cache of their own, without colours. The picture has
/// to be the one the shaped line itself gives, colours included.
#[test]
fn a_grid_run_is_drawn_as_its_shaped_line() {
    let mut r = test_renderer();
    let words = ["fn main", "->", "!=", " ", "x", "0O 1lI", "中", "é", "ü≠"];
    let mut seed = 11u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as usize % n
    };
    let clip = (0, 0, 4000, 100);
    for round in 0..300 {
        let segs: Vec<Seg> = (0..1 + next(5))
            .map(|_| Seg {
                text: words[next(words.len())].into(),
                fg: (next(256) as u8, next(256) as u8, 7),
                style: [0, ST_BOLD, ST_ITALIC, ST_UNDERLINE][next(4)],
            })
            .collect();
        let left = next(2) == 0;
        let scale = [1.0, 0.7][next(2)];
        let (mut line, mut grid) = (Vec::new(), Vec::new());
        r.draw_run(&segs, left, &mut line, clip, 3.5, 9, scale);
        r.draw_grid_run(&segs, left, &mut grid, clip, 3.5, 9, |_| scale);
        let bytes = |v: &[Vertex]| bytemuck::cast_slice::<_, u8>(v).to_vec();
        assert!(bytes(&line) == bytes(&grid), "round {round}");
    }
}

/// Programs repaint the same text in other colours; that is no new shape.
#[test]
fn a_new_colour_does_not_shape_a_grid_run_again() {
    let mut r = test_renderer();
    for shade in 0..50 {
        let segs = ["let ", "x"].map(|t| Seg::plain(t, (shade, 0, 0)));
        r.grid_run(&segs, false);
    }
    assert_eq!(r.grid_runs.hot.len(), 1);
    r.begin_frame();
    for i in 0..CACHE_CHARS {
        r.begin_frame();
        r.grid_run(&[Seg::plain(format!("line {i}"), FG)], false);
    }
    let runs = &r.grid_runs;
    let held: usize = runs
        .hot
        .keys()
        .chain(runs.cold.keys())
        .map(|k| k.text.len())
        .sum();
    assert!(held < 3 * CACHE_CHARS, "{held} bytes held");
}

/// A page takes memory as it fills, and what was in it stays.
#[test]
fn an_atlas_page_grows_with_what_is_in_it() {
    let mut a = Atlas::new();
    assert_eq!(a.pages[0].len(), FIRST_ROWS as usize * ROW_BYTES);
    let (page, x, y) = a.alloc(4, 4).unwrap();
    let at = y as usize * ROW_BYTES + x as usize * 4;
    a.pages[page as usize][at] = 77;
    let mut rows = 0;
    while a.pages.len() == 1 {
        assert_eq!(a.pages[0][at], 77);
        assert_eq!(a.pages[0][0], 255, "the white texel");
        rows = a.pages[0].len() / ROW_BYTES;
        let (_, _, y) = a.alloc(ATLAS_SIZE - 8, 100).unwrap();
        let end = (y + 100) as usize * ROW_BYTES;
        assert!(a.pages.last().unwrap().len() >= end);
        // a new texture gets the rows there are, and never more
        for (_, bytes, rect) in a.uploads(true) {
            assert_eq!(bytes.len(), rect.y1 as usize * ROW_BYTES);
        }
    }
    assert_eq!(rows, ATLAS_SIZE as usize, "a full page is a whole one");
}

/// Sixteen screens by turns, every cell in colours of its own: what a program
/// that animates the whole screen writes. Time for a frame, and memory after.
/// `cargo test --release -- --ignored measure_colour_screens --nocapture`
#[test]
#[ignore = "measurement"]
fn measure_colour_screens() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    let (cols, rows) = (110usize, 32usize);
    let mut r = test_renderer();
    let mut t = Term::new(
        Config::default(),
        &crate::term::TermSize { cols, rows },
        VoidListener,
    );
    let mut p: Processor = Processor::new();
    let view = PaneView {
        rect: (
            0,
            0,
            (cols as f32 * r.cell_w) as i32,
            (rows as f32 * r.cell_h) as i32,
        ),
        focused: true,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: true,
        bordered: false,
        claude: false,
        claude_from: None,
        reorder: true,
        line_dir: &[],
        bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        search_match: None,
        search_all: &[],
        marks: &[],
        link_hover: None,
        link_tip: None,
        scroll_px: 0,
        peek_dir: ParagraphDir::Default,
    };
    let screens: Vec<String> = (0..16)
        .map(|f| {
            let mut s = String::new();
            for y in 0..rows {
                s += &format!("\x1b[{};1H", y + 1);
                for x in 0..cols {
                    let c = (33 + (x * 7 + y * 13 + f * 29) % 94) as u8 as char;
                    s += &format!(
                        "\x1b[38;2;{};{};{};48;2;{};{};{}m{c}",
                        x * 2,
                        y * 7,
                        f * 15,
                        y * 5,
                        f * 9,
                        x
                    );
                }
            }
            s
        })
        .collect();
    let mut frame = crate::pane_frame::PaneFrame::new();
    let mut out = Vec::new();
    let mut times = Vec::new();
    let before = crate::term::measure_probes::private_mb();
    for i in 0..480 {
        p.advance(&mut t, screens[i % 16].as_bytes());
        frame.capture_grid(&t);
        let from = Instant::now();
        r.begin_frame();
        out.clear();
        r.draw_pane_with_selection(&mut out, &view, &frame, None);
        times.push(from.elapsed());
    }
    let held = crate::term::measure_probes::private_mb() - before;
    times.sort();
    println!(
        "PROBE colour screens {cols}x{rows}: build p50={:.2?} p95={:.2?}, +{held:.1} MB held",
        times[240], times[456]
    );
}

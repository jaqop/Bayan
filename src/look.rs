//! Pictures of the interface, painted without a window: each scene is drawn
//! by the renderer, painted by `paint.rs` and written as a PPM file into
//! `BAYAN_LOOK`. Ignored in the default suite; run it to see a change:
//! `BAYAN_LOOK=out cargo test -- --ignored pictures_of_the_interface`.

use crate::render::settings::{MenuView, Row, Spot};
use crate::{askpass, gpu, lang, layout, menu, paint, render, theme, PaletteRow};
use alacritty_terminal::{
    event::VoidListener,
    term::{Config, Term},
    vte::ansi::Processor,
};
use std::{io::Write, path::Path};

const W: usize = 1280;
const H: usize = 800;
/// A dark contrast theme like the ones Windows has.
const NIGHT_SKY: crate::a11y::SystemColors = crate::a11y::SystemColors {
    window: (0, 0, 0),
    window_text: (0xff, 0xff, 0xff),
    highlight: (0xd6, 0xb4, 0xfd),
    highlight_text: (0x2b, 0x2b, 0x2b),
    hotlight: (0x80, 0x80, 0xff),
    gray_text: (0xa6, 0xa6, 0xa6),
    btn_face: (0, 0, 0),
};
const SHELL: &str = "\x1b[32mPS\x1b[0m \x1b[36mC:\\Projects\\shop\x1b[0m> git status -sb\r\n\
\x1b[32m## main\x1b[0m...\x1b[31morigin/main\x1b[0m [ahead 2]\r\n\
 \x1b[31mM\x1b[0m src/cart.rs\r\n\x1b[31m??\x1b[0m notes/today.md\r\n\r\n\
\x1b[32mPS\x1b[0m \x1b[36mC:\\Projects\\shop\x1b[0m> cargo test\r\n\
\x1b[1;32m   Compiling\x1b[0m shop v0.4.0 (C:\\Projects\\shop)\r\n\
\x1b[1;32m    Finished\x1b[0m test profile in 6.21s\r\n\
test cart::totals_add_up ... \x1b[32mok\x1b[0m\r\n\
test cart::empty_cart_is_free ... \x1b[32mok\x1b[0m\r\n\r\n\
\x1b[32mPS\x1b[0m \x1b[36mC:\\Projects\\shop\x1b[0m> echo \"مرحبا بك في بيان\"\r\nمرحبا بك في بيان\r\n\r\n\
\x1b[32mPS\x1b[0m \x1b[36mC:\\Projects\\shop\x1b[0m> ";

/// The card that asks for a password, or about a new server.
fn ask(r: &mut render::Renderer, out: &mut Vec<gpu::Vertex>, prompt: &str, typed: &str) {
    let asks = askpass::for_a_picture(prompt, typed);
    let card = asks.card().expect("the card is up");
    let (line, preview) = card.text();
    let card = render::PasteCard {
        lines: 0,
        chars: 0,
        reason: &line,
        preview: &preview,
        heading: Some(&card.title()),
        hint: None,
    };
    r.draw_paste_guard(out, W, H, &card);
}

fn save(r: &mut render::Renderer, verts: &[gpu::Vertex], bg: theme::Colors, to: &Path) {
    let pages: Vec<Vec<u8>> = r.atlas.uploads(true).map(|u| u.1.to_vec()).collect();
    let mut canvas = paint::Canvas::new(W as u32, H as u32, false);
    let (red, green, blue) = bg.bg;
    let clear = [red, green, blue, 255].map(|c| f32::from(c) / 255.0);
    canvas.draw((0, H as u32), |strip| {
        strip.clear(clear);
        strip.paint(verts, |page| {
            Some(paint::Texels {
                width: render::ATLAS_SIZE,
                height: render::ATLAS_SIZE,
                rgba: pages.get(page as usize)?,
            })
        });
    });
    let mut out = format!("P6 {W} {H} 255\n").into_bytes();
    for px in canvas.rows(0, H as u32).as_chunks::<4>().0 {
        out.extend_from_slice(&px[..3]);
    }
    let mut file = std::fs::File::create(to).expect("the folder exists");
    file.write_all(&out).expect("written");
}

fn tab(title: &str, icon: char, active: bool) -> render::TabInfo {
    render::TabInfo {
        title: title.into(),
        color: None,
        busy: false,
        attention: false,
        active,
        progress: None,
        icon,
    }
}

fn pane(
    r: &mut render::Renderer,
    out: &mut Vec<gpu::Vertex>,
    rect: render::Rect,
    focused: bool,
    bordered: bool,
) {
    let (cols, rows) = (
        (rect.2 as f32 / r.cell_w) as usize,
        (rect.3 as f32 / r.cell_h) as usize,
    );
    let size = crate::term::TermSize { cols, rows };
    let mut t = Term::new(Config::default(), &size, VoidListener);
    let mut p: Processor = Processor::new();
    p.advance(&mut t, SHELL.as_bytes());
    let view = render::PaneView {
        rect,
        focused,
        cursor: crate::config::CursorStyle::Block,
        cursor_on: focused,
        bordered,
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
        peek_dir: crate::bidi_ctl::ParagraphDir::Default,
    };
    r.draw_pane(out, &view, &t);
}

/// The window with its panes and four tabs, before anything opens over it.
fn window(r: &mut render::Renderer, side: i32, split: bool) -> Vec<gpu::Vertex> {
    let mut out = Vec::new();
    let (fw, fh) = (W as i32, H as i32);
    r.use_ui_metrics(false);
    r.side_open = side > 0;
    let sheet = r.sheet_rect(fw, fh, side);
    r.draw_frame(&mut out, fw, fh, sheet);
    let pad = 14;
    let content = (
        sheet.0 + pad,
        sheet.1 + pad,
        sheet.2 - pad * 2,
        sheet.3 - pad * 2,
    );
    let mut tree = layout::Node::single();
    if split {
        tree.split(0, crate::Orientation::Row, 1);
        tree.split(1, crate::Orientation::Column, 2);
    }
    let count = if split { 3 } else { 1 };
    let gaps = layout::Gaps {
        beside: 17,
        stacked: 17,
    };
    let lines: Vec<_> = (tree.dividers_spaced(content, gaps).iter())
        .map(|d| crate::divider_line(d, content, 8, pad))
        .collect();
    let rects = tree.rects_spaced(content, count, gaps);
    r.draw_dividers(
        &mut out,
        &lines,
        split.then(|| {
            let (x, y, w, h) = rects[0];
            (x - 8, y - 8, w + 16, h + 16)
        }),
    );
    for (i, rect) in rects.into_iter().enumerate() {
        pane(r, &mut out, rect, i == 0, split);
    }
    r.use_ui_metrics(true);
    let mut tabs = vec![
        tab("shop", menu::tab_icon("pwsh.exe", false), true),
        tab("مشروع بيان", menu::tab_icon("bash", true), false),
        tab("Ubuntu", menu::tab_icon("wsl.exe", false), false),
        tab("web-01", menu::tab_icon("ssh.exe", false), false),
    ];
    tabs[1].attention = true;
    tabs[2].busy = true;
    r.draw_chrome(&mut out, W, H, &tabs, None, None);
    out
}

fn agents() -> Vec<render::CockpitEntry> {
    let entry = |title: &str, attention: bool, active| render::CockpitEntry {
        title: title.into(),
        icon: if active {
            menu::tab_icon("pwsh.exe", false)
        } else {
            menu::tab_icon("bash", true)
        },
        status: "cargo test".into(),
        busy: !attention,
        attention,
        active,
        progress: None,
    };
    vec![entry("shop", false, true), entry("بيان", true, false)]
}

/// What changed in a project, at the file with this number.
fn changes(r: &mut render::Renderer, out: &mut Vec<gpu::Vertex>, w: usize, h: usize, file: usize) {
    let plan = "# الخطة\n\n- حساب عدد القطع في المجموع\n- لا يقل المجموع عن صفر\n- test the coupon";
    let mut view = crate::diff::sample("main", crate::diff::SAMPLE, &[("docs/plan.md", plan)]);
    let geo = r.diff_geo(w, h, view.digits(), true);
    view.lay(geo);
    view.show(file);
    if file > 0 {
        view.go(crate::diff::Go::Rows(2));
    }
    r.draw_diff(out, w, h, &view);
}

fn compose(r: &mut render::Renderer, out: &mut Vec<gpu::Vertex>, w: usize, h: usize, panes: usize) {
    use crate::compose::To;
    let mut c = crate::compose::Compose {
        panes,
        all: true,
        ..Default::default()
    };
    let text = "راجع الملف src/cart.rs وأصلح حساب المجموع عند وجود خصم.\n\
        لا تغيّر الواجهة، واكتب اختبارًا لكل حالة:\n\
        - empty cart\n- one item with a coupon larger than its price, which has to cost nothing and never less than that, whatever the count is";
    c.draft.insert(text);
    c.draft.place(0, false);
    c.draft.step(To::WordOn, false);
    c.draft.step(To::WordOn, true);
    r.lay_compose(w, h, &mut c);
    r.draw_compose(out, w, h, &c);
}

fn rows(listed: Vec<(PaletteRow, String)>, quick: bool) -> Vec<render::MenuRow> {
    let shapes = menu::shapes(&listed, quick);
    let keymap = crate::keybinds::effective_map(&crate::config::UserConfig::default());
    let row = |((row, label), shape): ((PaletteRow, String), menu::Shape)| render::MenuRow {
        quick: shape == menu::Shape::Quick,
        icon: menu::icon(&row, None),
        submenu: matches!(row, PaletteRow::Sub(_)),
        aside: false,
        swatch: None,
        hint: crate::row_shortcut(&keymap, &row),
        separator: matches!(row, PaletteRow::Separator),
        destructive: matches!(row, PaletteRow::CloseTabs(menu::Closing::This)),
        label,
    };
    listed.into_iter().zip(shapes).map(row).collect()
}

fn width(r: &mut render::Renderer, rows: &[render::MenuRow]) -> i32 {
    let mut needs = Vec::new();
    for row in rows {
        needs.push(render::MenuNeed {
            label: &row.label,
            hint: &row.hint,
            end: match row.submenu {
                true => render::MenuEnd::Arrow,
                false => render::MenuEnd::Nothing,
            },
            quick: row.quick,
        });
    }
    r.menu_width(&needs)
}

#[test]
#[ignore = "writes pictures to look at"]
fn pictures_of_the_interface() {
    let folder = std::env::var("BAYAN_LOOK").expect("BAYAN_LOOK names a folder");
    let only = std::env::var("BAYAN_LOOK_ONLY").unwrap_or_default();
    for (lang_name, language) in [("ar", lang::Lang::Ar), ("en", lang::Lang::En)] {
        lang::set(language);
        for (name, colors) in [
            ("dark", theme::DARK),
            ("light", theme::LIGHT),
            ("contrast", theme::DARK),
        ] {
            let cfg = crate::config::UserConfig {
                theme: Some(name.into()),
                ..Default::default()
            };
            let snapshot = match name {
                "contrast" => crate::a11y::A11ySnapshot {
                    high_contrast: true,
                    colors: NIGHT_SKY,
                    text_scale: 1.0,
                },
                _ => crate::a11y::A11ySnapshot::neutral(),
            };
            let mut colors = colors;
            if snapshot.high_contrast {
                colors.bg = NIGHT_SKY.window;
            }
            let mut r = render::Renderer::with_a11y(1.0, &cfg, 0.0, snapshot);
            type Draw = fn(&mut render::Renderer, &mut Vec<gpu::Vertex>);
            let scenes: [(&str, Draw); 30] = [
                ("window", |_, _| {}),
                ("split", |_, _| {}),
                ("search", |r, out| {
                    let find = render::Corner::Find {
                        query: "cart",
                        regex: false,
                        count: "\u{2066}2/17\u{2069}".into(),
                    };
                    r.draw_chrome(out, W, H, &[], Some(find), None);
                }),
                ("link", |r, out| {
                    let to = "good.example@evil.example\n/login?next=%2F";
                    r.draw_link_block(out, W, H, "xn--e1awd7f.example", to, true);
                }),
                ("error", |r, out| {
                    let title = lang::tr("(تعذّر التصيير)", "(could not render)");
                    let detail = "C:\\Users\\me\\out.txt: access denied";
                    r.draw_app_error(out, W as i32, H as i32, title, detail);
                }),
                ("menu", |r, out| {
                    let list = rows(crate::context_menu_rows(true, 2, false, false, true), true);
                    let wide = width(r, &list);
                    r.draw_menu(out, W, H, &list, 7, 0, (640.0, 160.0), wide, "");
                }),
                ("bar-menu", |r, out| {
                    let (x, y, w, h) = r.settings_button_rect(W);
                    let x = if lang::rtl() { x } else { x + w };
                    let list = rows(crate::bar_menu_rows(), false);
                    let wide = width(r, &list);
                    r.draw_menu(
                        out,
                        W,
                        H,
                        &list,
                        1,
                        0,
                        (x.into(), (y + h + 4).into()),
                        wide,
                        "",
                    );
                }),
                ("palette", |r, out| {
                    let all = crate::keybinds::Action::ALL
                        .map(|a| (PaletteRow::Builtin(a), a.label().into()));
                    let list = rows(crate::with_sections(all.into()), false);
                    r.draw_palette(out, W, H, "", &list, 1, crate::PaletteHead::Tabs(0));
                }),
                ("side", |r, out| {
                    use crate::side::{Section, Side};
                    let (size, list) = ((W as i32, H as i32), agents());
                    let geo = r.side_geo(260, size, Section::Tabs, false);
                    r.draw_side(out, &geo, Section::Tabs, &Side::default(), &list);
                }),
                ("side-trust", |r, out| {
                    use crate::side::{Kind, Row, Section, Side};
                    let ask = lang::tr(
                        "ثق بهذا المجلد واعرض تغييراته",
                        "Trust this folder and show its changes",
                    );
                    let row = Row {
                        name: ask.into(),
                        path: "C:\\Projects\\shop".into(),
                        depth: 0,
                        kind: Kind::Trust,
                    };
                    let mut side = Side::default();
                    side.title = "shop".into();
                    side.rows.push(row);
                    r.wrap_side_sentence(200, &side.rows);
                    let geo = r.side_geo(200, (W as i32, H as i32), Section::Changes, false);
                    r.draw_side(out, &geo, Section::Changes, &side, &[]);
                }),
                ("shortcuts", |r, out| {
                    let keymap = crate::keybinds::effective_map(&Default::default());
                    let row = |(a, c): &(crate::keybinds::Action, crate::keybinds::Chord)| {
                        render::ShortcutRow {
                            label: a.label().into(),
                            chord: c.display(),
                            custom: false,
                        }
                    };
                    let list: Vec<_> = keymap.iter().map(row).collect();
                    r.draw_shortcuts(out, W, H, &list, 2, false, None);
                }),
                ("notice", |r, out| {
                    let text = lang::tr("حُفظت الإعدادات", "Settings");
                    r.draw_config_notice(out, W as i32, H as i32, text, false);
                }),
                ("close", |r, out| {
                    r.draw_close_guard(out, W, H, "cargo test", true);
                }),
                ("paste", |r, out| {
                    let preview = vec!["cd C:\\Projects".into(), "cargo run --release ".repeat(9)];
                    let card = render::PasteCard {
                        lines: 2,
                        chars: 24,
                        reason: lang::tr("سيُنفَّذ عند اللصق", "Paste"),
                        preview: &preview,
                        heading: None,
                        hint: None,
                    };
                    r.draw_paste_guard(out, W, H, &card);
                }),
                ("ask-password", |r, out| {
                    ask(r, out, "me@example.com's password: ", "secret");
                }),
                ("ask-host", |r, out| {
                    let key = "The authenticity of host 'example.com (192.0.2.7)' can't be established.\n\
                        ED25519 key fingerprint is SHA256:0tCgz/MQNrVa3+/66w1B2JRAiyhGScgqiSA11nu4mlM.\n\
                        This key is not known by any other names.\n\
                        Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
                    ask(r, out, key, "");
                }),
                ("settings", |r, out| {
                    r.draw_settings(out, W, H, &render::cache_tests::settings_view());
                }),
                ("settings-keys", |r, out| {
                    let mut view = render::cache_tests::settings_view();
                    view.focus = Some(Spot::Part(Row::Theme, 4));
                    r.draw_settings(out, W, H, &view);
                }),
                ("tabs", |r, out| {
                    let title = |i| format!("project-folder-{i}");
                    let tab = |i| render::TabInfo {
                        title: title(i),
                        color: None,
                        busy: i == 3,
                        attention: i == 5,
                        active: i == 2,
                        progress: None,
                        icon: crate::icons::TERMINAL,
                    };
                    let tabs: Vec<_> = (0..9).map(tab).collect();
                    r.draw_chrome(out, W, H, &tabs, None, None);
                }),
                ("settings-font", |r, out| {
                    r.settings_page = 1;
                    let mut view = render::cache_tests::settings_view();
                    view.focus = Some(Spot::Part(Row::LineHeight, 0));
                    r.draw_settings(out, W, H, &view);
                    r.settings_page = 0;
                }),
                ("settings-behavior", |r, out| {
                    r.settings_page = 4;
                    let mut view = render::cache_tests::settings_view();
                    view.focus = Some(Spot::Page(4));
                    r.draw_settings(out, W, H, &view);
                    r.settings_page = 0;
                }),
                ("settings-narrow", |r, out| {
                    r.settings_page = 6;
                    let view = render::cache_tests::settings_view();
                    r.draw_settings(out, 560, 520, &view);
                    r.settings_page = 0;
                }),
                ("settings-list", |r, out| {
                    r.settings_page = 1;
                    let items: Vec<String> =
                        (1..=23).map(|i| format!("Cascadia Mono {i}")).collect();
                    let mut view = render::cache_tests::settings_view();
                    view.menu = Some(MenuView {
                        kind: 0,
                        query: "",
                        sel: 6,
                        current: Some(4),
                        scroll: 3,
                        items: &items,
                    });
                    r.draw_settings(out, W, H, &view);
                    r.settings_page = 0;
                }),
                ("settings-search", |r, out| {
                    let mut view = render::cache_tests::settings_view();
                    view.query = "cursor";
                    r.draw_settings(out, W, H, &view);
                }),
                ("diff", |r, out| changes(r, out, W, H, 0)),
                ("diff-scrolled", |r, out| changes(r, out, W, H, 3)),
                ("diff-narrow", |r, out| changes(r, out, 620, 440, 0)),
                ("compose", |r, out| compose(r, out, W, H, 3)),
                ("compose-narrow", |r, out| compose(r, out, 620, 440, 1)),
                ("cockpit", |r, out| {
                    let list = agents();
                    r.draw_cockpit(out, W, H, &list, 0);
                }),
            ];
            for (scene, draw) in scenes {
                if !scene.contains(&only) {
                    continue;
                }
                let side = match scene {
                    "side" => 260,
                    "side-trust" => 200,
                    _ => 0,
                };
                let mut verts = window(&mut r, side, scene == "split");
                draw(&mut r, &mut verts);
                let to = Path::new(&folder).join(format!("{scene}-{lang_name}-{name}.ppm"));
                save(&mut r, &verts, colors, &to);
            }
        }
    }
    lang::set(lang::Lang::Ar);
}

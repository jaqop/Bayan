//! Two engines, one input. The first gets the output in long reads, the second
//! a byte at a time while its history is packed, frozen and read back. The
//! screen, the history, the cursor and the answers must stay the same, and
//! nothing may panic.
//!
//! `0xFE` never occurs in UTF-8: with the two bytes after it, it stands for
//! something the window does (a resize, a scroll, a pass of the packer).
#![no_main]

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{cell::Cell, test::TermSize, Config, Term};
use alacritty_terminal::vte::ansi::Processor;
use libfuzzer_sys::fuzz_target;
use std::{cell::RefCell, fmt::Debug, rc::Rc};

#[derive(Clone, Default)]
struct Answers(Rc<RefCell<String>>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0.borrow_mut().push_str(&text);
        }
    }

    fn reply(&self, text: String) -> Option<String> {
        self.0.borrow_mut().push_str(&text);
        None
    }
}

struct Engine {
    term: Term<Answers>,
    parser: Processor,
    answers: Answers,
}

impl Engine {
    fn new() -> Self {
        let answers = Answers::default();
        let config = Config {
            scrolling_history: 30,
            kitty_keyboard: true,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &TermSize::new(20, 6), answers.clone()),
            parser: Processor::new(),
            answers,
        }
    }
}

/// What a cell holds. A link without an id gets one from a counter that both
/// engines share, so only its address is compared.
fn shown(cell: &Cell) -> impl PartialEq + Debug {
    (
        (cell.c, cell.zerowidth().map(<[char]>::to_vec)),
        (cell.fg, cell.bg, cell.flags, cell.underline_color()),
        cell.hyperlink().map(|link| link.uri().to_string()),
    )
}

fn same(a: &Engine, b: &Engine) {
    let (x, y) = (a.term.grid(), b.term.grid());
    assert_eq!(x.cursor.point, y.cursor.point, "cursor");
    assert_eq!(x.display_offset(), y.display_offset(), "scrolled");
    assert_eq!(x.total_lines(), y.total_lines(), "lines");
    assert_eq!(a.term.mode(), b.term.mode(), "modes");
    for line in x.topmost_line().0..x.screen_lines() as i32 {
        for column in 0..x.columns() {
            let at = |t: &Term<Answers>| shown(&t.grid()[Line(line)][Column(column)]);
            assert_eq!(at(&a.term), at(&b.term), "line {line}, column {column}");
        }
    }
    assert_eq!(*a.answers.0.borrow(), *b.answers.0.borrow(), "answers");
}

fuzz_target!(|data: &[u8]| {
    let (mut whole, mut bytes) = (Engine::new(), Engine::new());
    let mut rest = data;
    while !rest.is_empty() {
        let end = rest.iter().position(|&b| b == 0xFE).unwrap_or(rest.len());
        let (text, after) = rest.split_at(end);
        whole.parser.advance(&mut whole.term, text);
        for byte in text {
            bytes.parser.advance(&mut bytes.term, &[*byte]);
        }
        rest = after;
        if let [_, what, how, tail @ ..] = rest {
            rest = tail;
            match what % 4 {
                0 => {
                    let size = TermSize::new(2 + (how & 31) as usize, 1 + (how >> 5) as usize);
                    whole.term.resize(size);
                    let size = TermSize::new(2 + (how & 31) as usize, 1 + (how >> 5) as usize);
                    bytes.term.resize(size);
                }
                1 => {
                    let scroll = i32::from(*how as i8) / 4;
                    whole.term.scroll_display(Scroll::Delta(scroll));
                    bytes.term.scroll_display(Scroll::Delta(scroll));
                }
                2 => bytes.term.primary_grid_mut().pack_history(*how as usize),
                _ => bytes.term.primary_grid_mut().history_was_read(),
            }
        } else {
            rest = &[];
        }
    }
    // A held synchronized update is drawn after a time, not by a byte count.
    whole.parser.stop_sync(&mut whole.term);
    bytes.parser.stop_sync(&mut bytes.term);
    same(&whole, &bytes);
});

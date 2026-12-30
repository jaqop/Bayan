//! What the bundled console host sent and had on its own screen around real
//! resizes, replayed through the reader. The host keeps a copy of the screen
//! and writes by row and column, so after every step the two must agree.
//!
//! `tests/fixtures/host_resize.json` was recorded with cmd and Windows
//! PowerShell on the pinned host (`resources/conpty.json`), at a prompt long
//! enough to wrap. The host asks for the cursor after each resize, and the
//! answers it got are the ones this grid gives.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Processor;

use crate::term::{process_chunk, SessionMeta, TermSize};

/// One step: the size in force, what the host sent, and its screen after it.
#[derive(serde::Deserialize)]
struct Step {
    what: String,
    cols: usize,
    rows: usize,
    sent: String,
    screen: Vec<String>,
    cursor: (usize, usize),
}

#[derive(serde::Deserialize)]
struct Run {
    name: String,
    steps: Vec<Step>,
}

#[test]
fn the_screen_is_the_console_hosts_after_every_resize() {
    let runs = include_str!("../tests/fixtures/host_resize.json");
    let runs: Vec<Run> = serde_json::from_str(runs).unwrap();
    let mut wrong = String::new();
    for run in &runs {
        let first = &run.steps[0];
        let mut term = Term::new(
            Config {
                scrolling_history: 1000,
                ..Config::default()
            },
            &TermSize {
                cols: first.cols,
                rows: first.rows,
            },
            VoidListener,
        );
        let mut parser: Processor = Processor::new();
        let mut meta = SessionMeta::default();
        for step in &run.steps {
            term.resize(TermSize {
                cols: step.cols,
                rows: step.rows,
            });
            process_chunk(
                &mut parser,
                &mut term,
                &mut meta,
                &mut Vec::new(),
                step.sent.as_bytes(),
            );
            let grid = term.grid();
            let mut screen: Vec<String> = (0..grid.screen_lines() as i32)
                .map(|i| {
                    let row: String = (0..grid.columns())
                        .map(|c| grid[Line(i)][Column(c)].c)
                        .collect();
                    row.trim_end().to_string()
                })
                .collect();
            // the recording leaves out the blank rows at the end
            while screen.last().is_some_and(String::is_empty) {
                screen.pop();
            }
            let at = grid.cursor.point;
            let cursor = (at.column.0, at.line.0 as usize);
            if screen != step.screen || cursor != step.cursor {
                wrong += &format!(
                    "{} / {} {}x{}: cursor {cursor:?}, host {:?}\n",
                    run.name, step.what, step.cols, step.rows, step.cursor
                );
                for i in 0..screen.len().max(step.screen.len()) {
                    let (a, b) = (
                        screen.get(i).map_or("-", |s| s),
                        step.screen.get(i).map_or("-", |s| s),
                    );
                    if a != b {
                        wrong += &format!("  {i:2} {a:?}\n     {b:?}\n");
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

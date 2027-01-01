//! `App`'s methods, one file per subject. The struct itself and the types it
//! holds are in `main.rs`; pointer, keyboard and scrolling are in `input.rs`,
//! `keyroute.rs` and `scroll.rs`.

mod agents;
mod clipboard;
mod compose;
mod connections;
mod context_menus;
mod control;
mod detached;
mod diff_view;
mod frame;
mod links;
mod lua;
pub(crate) mod new_terminal;
mod palette;
mod panes;
mod pointer;
mod preferences;
mod project_lists;
mod prompt_picker;
mod reader;
mod restore;
mod search;
mod settings_file;
mod settings_panel;
mod sftp_panel;
mod side_panel;
mod suggestions;
mod tab_drag;
mod tabs;
mod window;

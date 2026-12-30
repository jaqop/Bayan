//! The oh-my-posh prompt picker.

use crate::*;

impl App {
    /// Open the prompt picker. Each preview is one oh-my-posh subprocess (up
    /// to 3 s), so they render on a `bayan-posh` worker and stream in through
    /// `UserEvent::PoshPreview` (BAYAN-006). Only the featured themes and the
    /// selected one render on open (R-04): rendering a theme runs it, and a
    /// downloaded pack is ~100 files nobody asked to run. The rest render
    /// when highlighted. A burst keeps the newest highlight and reports the
    /// ones it skipped, so coming back asks again. Closing or reopening
    /// stops the worker.
    pub(crate) fn open_posh(&mut self) {
        if self.elevated {
            let (title, body) = elevate::prompt_picker_notice();
            self.blocked_link = Some(BlockedLink::error(title, body));
            self.request_redraw();
            return;
        }
        use std::sync::atomic::Ordering;
        let names = posh::available();
        // Its themes stay on disk when it is removed. A list of styles that
        // cannot be drawn, or a command that does nothing, says neither.
        if names.is_empty() || posh::posh_exe().is_none() {
            let title = tr("لم يُعثر على oh-my-posh", "oh-my-posh was not found");
            self.report_error(title, "winget install JanDeDobbeleer.OhMyPosh");
            return;
        }
        let cur = posh::current();
        let sel = cur
            .and_then(|c| names.iter().position(|n| *n == c))
            .unwrap_or(0);
        let generation = POSH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        // (row, theme, eager). Eager rows all render; highlight requests
        // collapse to the newest, so holding an arrow key does not queue a
        // subprocess per row passed over. Skipped highlights come back as
        // PoshDropped and their claims are cleared.
        let (tx, rx) = std::sync::mpsc::channel::<(usize, String, bool)>();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new()
            .name("bayan-posh".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut burst = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        burst.push(next);
                    }
                    let (run, dropped) = collapse_posh_requests(burst);
                    if POSH_GENERATION.load(Ordering::SeqCst) != generation {
                        return; // the picker closed or reopened
                    }
                    if !dropped.is_empty()
                        && proxy
                            .send_event(UserEvent::PoshDropped(generation, dropped))
                            .is_err()
                    {
                        return; // the event loop is gone
                    }
                    for (i, name, _) in run {
                        if POSH_GENERATION.load(Ordering::SeqCst) != generation {
                            return; // the picker closed or reopened
                        }
                        let preview = posh::preview(&name);
                        if proxy
                            .send_event(UserEvent::PoshPreview(generation, i, preview))
                            .is_err()
                        {
                            return; // the event loop is gone
                        }
                    }
                }
            });
        let mut asked = vec![false; names.len()];
        for i in posh::eager_previews(&names, sel) {
            asked[i] = true;
            let _ = tx.send((i, names[i].clone(), true));
        }
        self.posh = Some(PoshPicker {
            previews: vec![None; names.len()],
            asked,
            names,
            sel,
            generation,
            work: tx,
        });
        self.request_redraw();
    }

    /// Ask the worker for the highlighted theme's preview, once.
    pub(crate) fn request_posh_preview(&mut self) {
        let Some(p) = self.posh.as_mut() else { return };
        let i = p.sel;
        let have = p.previews.get(i).is_some_and(Option::is_some);
        if !claim_posh_preview(&mut p.asked, have, i) {
            return;
        }
        let _ = p.work.send((i, p.names[i].clone(), false));
    }

    /// Close the picker and stop its preview worker.
    pub(crate) fn close_posh(&mut self) {
        POSH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.posh = None;
    }

    pub(crate) fn posh_input(&mut self, event: &KeyEvent) {
        use winit::keyboard::{Key, NamedKey};
        let Some(p) = self.posh.as_mut() else { return };
        let n = p.names.len();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.close_posh(),
            Key::Named(NamedKey::ArrowDown) => {
                p.sel = keyroute::cycle(p.sel, 1, n);
                self.request_posh_preview();
            }
            Key::Named(NamedKey::ArrowUp) => {
                p.sel = keyroute::cycle(p.sel, -1, n);
                self.request_posh_preview();
            }
            Key::Named(NamedKey::Enter) => {
                let name = p.names[p.sel].clone();
                self.close_posh();
                if self.elevated {
                    let (title, body) = elevate::prompt_picker_notice();
                    self.blocked_link = Some(BlockedLink::error(title, body));
                } else {
                    match posh::set_theme(&name) {
                        Ok(()) => eprintln!("bayan: prompt theme set to {name} (new tabs)"),
                        Err(e) => eprintln!("bayan: prompt theme failed: {e}"),
                    }
                }
            }
            _ => {}
        }
        self.request_redraw();
    }
}

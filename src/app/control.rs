//! Requests from `bayan --ctl`.

use crate::*;

impl App {
    /// One control-API request: parse, apply, serialize. Every failure is
    /// an error response, never a partial action followed by silence.
    pub(crate) fn ctl_handle(&mut self, line: &str, el: &ActiveEventLoop) -> String {
        let request = match ctl::parse_request(line) {
            Ok(request) => request,
            Err(message) => return ctl::error_response(&message),
        };
        match self.ctl_apply(request, el) {
            Ok(mut value) => {
                value["ok"] = serde_json::json!(true);
                value.to_string()
            }
            Err(message) => ctl::error_response(&message),
        }
    }

    pub(crate) fn ctl_apply(
        &mut self,
        request: ctl::Request,
        el: &ActiveEventLoop,
    ) -> Result<serde_json::Value, String> {
        use serde_json::json;
        match request {
            ctl::Request::List => Ok(self.ctl_list()),
            ctl::Request::Focus { tab, pane } => {
                self.ctl_target(tab, pane)?;
                self.switch_tab(tab);
                if let Some(pi) = pane {
                    self.focus_pane_at(pi);
                }
                self.sync_focus(None);
                Ok(json!({}))
            }
            ctl::Request::NewTab { cwd } => {
                // the same folder gate a launch gets: no arbitrary path
                let dir = match cwd {
                    Some(raw) => Some(cli::gate_start_dir(&raw)?),
                    None => None,
                };
                let before = self.tabs.len();
                self.spawn_tab(dir);
                if self.tabs.len() == before {
                    return Err("the tab did not start".into());
                }
                // not always the last one: `new_tab_position`
                Ok(json!({"tab": self.active}))
            }
            ctl::Request::ClosePane { tab, pane } => {
                self.ctl_target(tab, Some(pane))?;
                self.remove_pane(tab, pane, el);
                Ok(json!({}))
            }
            ctl::Request::Split {
                tab,
                pane,
                vertical,
            } => {
                self.ctl_target(tab, Some(pane))?;
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                let before = self.tabs[tab].panes.len();
                self.perform_action(
                    if vertical {
                        keybinds::Action::SplitV
                    } else {
                        keybinds::Action::SplitH
                    },
                    el,
                );
                if self.tabs.get(tab).is_none_or(|t| t.panes.len() == before) {
                    return Err("the pane did not split".into());
                }
                Ok(json!({}))
            }
            ctl::Request::Send { tab, pane, text } => {
                self.ctl_target(tab, Some(pane))?;
                if self.pending_paste.is_some() {
                    // the card may hold text the user is still editing
                    return Err("a confirmation is open in the window".into());
                }
                self.switch_tab(tab);
                self.focus_pane_at(pane);
                self.sync_focus(None);
                // the ordinary paste guard: risky text waits on the card,
                // and the response says so instead of pretending it ran.
                // The request names one pane, so `Drop`: never the panes a
                // broadcast types into.
                self.arm_pending_drop(text, None);
                Ok(json!({"pending": self.pending_paste.is_some()}))
            }
            ctl::Request::Batch { hosts, command } => {
                let dir = win32::system32_dir();
                let mut opened = 0usize;
                let mut failed: Vec<String> = Vec::new();
                for token in &hosts {
                    match ssh::prepare_launch(
                        dir.as_deref(),
                        |p| p.is_file(),
                        token,
                        self.ssh_identity.path(),
                    ) {
                        Ok(launch) => {
                            // the remote command is one argv element after
                            // the destination — never typed into a local shell
                            let mut args = launch.args.clone();
                            args.push(command.clone());
                            let line = ssh::command_line(&launch.program, &args);
                            let mut argv = vec![launch.program.to_string_lossy().into_owned()];
                            argv.extend(args);
                            let before = self.tabs.len();
                            self.spawn_tab_named(
                                None,
                                &line,
                                Some(&argv),
                                Some(launch.title.clone()),
                            );
                            if self.tabs.len() > before {
                                opened += 1;
                            } else {
                                failed.push(token.clone());
                            }
                        }
                        Err(_) => failed.push(token.clone()),
                    }
                }
                Ok(json!({"opened": opened, "failed": failed}))
            }
        }
    }

    /// Index validation before any state changes: an out-of-range target
    /// is an error, not a clamp onto a different pane.
    pub(crate) fn ctl_target(&self, tab: usize, pane: Option<usize>) -> Result<(), String> {
        let t = self.tabs.get(tab).ok_or("tab index out of range")?;
        if let Some(pi) = pane {
            if pi >= t.panes.len() {
                return Err("pane index out of range".into());
            }
        }
        Ok(())
    }

    /// The session snapshot `list` returns: tabs, panes, focus, commands.
    pub(crate) fn ctl_list(&self) -> serde_json::Value {
        use serde_json::json;
        let tabs: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ti, t)| {
                json!({
                    "index": ti,
                    "title": t.label(),
                    "focused": ti == self.active,
                    "panes": t.panes.iter().enumerate().map(|(pi, p)| json!({
                        "index": pi,
                        "id": p.id,
                        "focused": pi == t.focused,
                        "command": p.command,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({ "tabs": tabs })
    }
}

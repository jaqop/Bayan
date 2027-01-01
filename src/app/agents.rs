//! What the window does for an agent (`agent.rs`): the card, and the tabs it opens, types in, reads and closes.

use crate::*;
use agent::{Answer, Ask};
use serde_json::{json, Value};

impl App {
    /// Open the agents' pipe when the setting asks for it, never in an
    /// administrator window. Once open it stays; while the setting is off
    /// every request is refused, and whoever was let in is forgotten.
    pub(crate) fn serve_agents(&mut self) {
        if !self.config.agent_tabs_on() {
            self.agents.forget();
            return;
        }
        if self.elevated || self.agents_served {
            return;
        }
        match agent::serve(self.proxy.clone()) {
            Ok(()) => self.agents_served = true,
            Err(error) if cfg!(windows) => {
                let name = Row::AgentTabs.label_in(lang::get());
                self.report_error(name, &error);
            }
            Err(_) => {}
        }
    }

    pub(crate) fn toggle_agent_tabs(&mut self) {
        let on = !self.config.agent_tabs_on();
        self.remember(on, |c, v| c.agent_tabs = Some(v));
        self.save_config();
        self.serve_agents();
    }

    /// One request of the program Windows named `pid`.
    pub(crate) fn agent_handle(&mut self, pid: u32, line: &str, el: &ActiveEventLoop) -> String {
        let done = agent::parse(line).and_then(|(token, ask)| {
            if let Ask::Close { tab } = ask {
                let pane = self.agent_of(&token, pid)?.own(tab)?;
                if let Some((ti, pi)) = self.find_pane(pane) {
                    self.remove_pane(ti, pi, el);
                }
                self.agent_of(&token, pid)?.panes.retain(|&p| p != pane);
                return Ok(json!({}));
            }
            self.agent_apply(pid, &token, ask)
        });
        match done {
            Ok(mut value) => {
                value["ok"] = json!(true);
                value.to_string()
            }
            Err(message) => ctl::error_response(&message),
        }
    }

    /// The agent behind a request, once the user has let it in.
    fn agent_of(&mut self, token: &str, pid: u32) -> Result<&mut agent::Agent, String> {
        if !self.config.agent_tabs_on() || self.elevated {
            return Err("off".into());
        }
        let agent = self.agents.of(token, pid).ok_or("unknown")?;
        match agent.answer {
            Answer::Yes => Ok(agent),
            _ => Err("not allowed".into()),
        }
    }

    pub(crate) fn agent_apply(&mut self, pid: u32, token: &str, ask: Ask) -> Result<Value, String> {
        match ask {
            Ask::Hello { name } => {
                let all = process::processes().unwrap_or_default();
                let token = self.agent_arrives(pid, name, &all)?;
                return Ok(json!({ "token": token }));
            }
            Ask::Allowed => return self.agent_answer(pid, token),
            _ => {}
        }
        let agent = self.agent_of(token, pid)?;
        match ask {
            Ask::Open { cwd } => {
                let (name, home, panes) = (agent.name.clone(), agent.home, agent.panes.clone());
                let open = panes.iter().filter(|&&p| self.find_pane(p).is_some());
                if open.count() >= agent::MAX_TABS {
                    return Err(format!(
                        "{} tabs are open already: close one first",
                        agent::MAX_TABS
                    ));
                }
                // the same folder gate a launch gets: no arbitrary path
                let cwd = cwd.map(|raw| cli::gate_start_dir(&raw)).transpose()?;
                let pane = self.open_behind(cwd, name, home)?;
                self.agent_of(token, pid)?.panes.push(pane);
                Ok(json!({ "tab": pane }))
            }
            Ask::Write {
                tab,
                text,
                enter,
                command,
            } => {
                let pane = agent.own(tab)?;
                if let Some((ti, pi)) = self.find_pane(pane).filter(|_| command) {
                    self.tabs[ti].panes[pi].session.agent_types(&text);
                }
                let mut bytes = text.into_bytes();
                if enter {
                    bytes.push(b'\r');
                }
                self.agent_types(pane, &bytes)
            }
            Ask::Key { tab, key } => {
                let pane = agent.own(tab)?;
                let (ti, pi) = self.find_pane(pane).ok_or("closed")?;
                let mode = self.tabs[ti].panes[pi].session.mode_flags();
                let bytes = agent::key_bytes(&key, mode.contains(TermMode::APP_CURSOR))
                    .ok_or_else(|| format!("unknown key {key:?}"))?;
                self.agent_types(pane, &bytes)
            }
            Ask::Read { tab, lines, output } => {
                let pane = agent.own(tab)?;
                let (ti, pi) = self.find_pane(pane).ok_or("closed")?;
                let pane = &mut self.tabs[ti].panes[pi];
                let text = if output {
                    pane.session.agent_output(lines)
                } else {
                    pane.session.recent_text(lines)
                };
                let (text, cut) = agent::tail(&text, agent::MAX_READ);
                let mut answer = agent_state(pane);
                answer["text"] = json!(text);
                answer["cut"] = json!(cut);
                Ok(answer)
            }
            Ask::List => {
                let panes = agent.panes.clone();
                let tabs: Vec<Value> = panes
                    .into_iter()
                    .filter_map(|id| {
                        let (ti, pi) = self.find_pane(id)?;
                        let pane = &mut self.tabs[ti].panes[pi];
                        let mut tab = agent_state(pane);
                        tab["tab"] = json!(id);
                        tab["folder"] = json!(pane.session.spawn_cwd());
                        Some(tab)
                    })
                    .collect();
                Ok(json!({ "tabs": tabs }))
            }
            // answered before this, or in `agent_handle`
            Ask::Hello { .. } | Ask::Allowed | Ask::Close { .. } => Err("unexpected".into()),
        }
    }

    /// Straight to the pane, wherever the user is: no focus moves, and a
    /// broadcast of the user's stays theirs.
    fn agent_types(&mut self, pane: u64, bytes: &[u8]) -> Result<Value, String> {
        let (ti, pi) = self.find_pane(pane).ok_or("closed")?;
        let pane = &mut self.tabs[ti].panes[pi];
        if pane.ended.is_some() {
            return Err("the program in this tab has ended".into());
        }
        let before = agent_state(pane);
        pane.session.write(bytes);
        Ok(before)
    }

    /// A program asks to be let in: put the card up. It has to have been
    /// started in a pane of this window.
    pub(crate) fn agent_arrives(
        &mut self,
        pid: u32,
        name: String,
        all: &[process::Process],
    ) -> Result<String, String> {
        if !self.config.agent_tabs_on() || self.elevated {
            return Err("off".into());
        }
        // the card must not take the place of another, nor the keys from what
        // the user is writing in a list or in the settings
        if self.overlay_blocks_mouse() || self.compose.open {
            return Err("busy".into());
        }
        let home = ports::pane_of(pid, all, &self.shells()).ok_or("outside")?;
        let token = shellint::random_hex().ok_or("no random key")?;
        let alive = |pid| all.iter().any(|p| p.id == pid);
        (self.agents).arrive(token.clone(), pid, name.clone(), home, alive)?;
        let tab = self.find_pane(home).map(|(ti, _)| self.tabs[ti].label());
        let text = format!("{name} · {}", tab.unwrap_or_default());
        self.approve_not_before = Some(Instant::now() + LUA_APPROVE_DELAY);
        self.pending_paste = Some(PendingPaste {
            kind: PendingKind::Agent,
            pane: None,
            lines: 1,
            chars: text.chars().count(),
            text,
            reason: tr(
                "سيشغّل أوامر، في التبويبات التي يفتحها فقط.",
                "It will run commands, only in the tabs it opens.",
            )
            .into(),
            lua: None,
            scroll: 0,
            saw_end: true,
            editing: false,
        });
        self.agent_card = Some(token.clone());
        if !self.window_focused() {
            let asks = PendingKind::Agent.heading().unwrap_or_default();
            self.toast_from_pty(asks, &name);
        }
        self.request_redraw();
        Ok(token)
    }

    fn agent_answer(&mut self, pid: u32, token: &str) -> Result<Value, String> {
        let card = self.pending_paste.as_ref();
        let asked = card.is_some_and(|p| p.kind == PendingKind::Agent)
            && self.agent_card.as_deref() == Some(token);
        let agent = self.agents.of(token, pid).ok_or("unknown")?;
        if agent.answer == Answer::Waiting && !asked {
            agent.answer = Answer::No; // the card is gone without an answer
        }
        Ok(match agent.answer {
            Answer::Waiting => json!({ "answer": "waiting" }),
            Answer::Yes => json!({ "answer": "yes" }),
            Answer::No => json!({ "answer": "no" }),
        })
    }

    /// The user answered the card.
    pub(crate) fn answer_agent(&mut self, yes: bool) {
        if let Some(token) = self.agent_card.take() {
            let answer = if yes { Answer::Yes } else { Answer::No };
            self.agents.answered(&token, answer);
        }
    }

    /// A key other than Enter and Esc on this card: the user is still typing
    /// to the program behind it, so the Enter that ends the line is not a yes.
    pub(crate) fn typing_over_card(&mut self) {
        let card = self.pending_paste.as_ref();
        if card.is_some_and(|p| p.kind == PendingKind::Agent) {
            self.approve_not_before = Some(Instant::now() + LUA_APPROVE_DELAY);
        }
    }

    /// Each pane with the process of its shell.
    pub(crate) fn shells(&self) -> Vec<(u64, u32)> {
        let panes = self.tabs.iter().flat_map(|tab| &tab.panes);
        panes
            .filter_map(|pane| Some((pane.id, pane.session.process_id()?)))
            .collect()
    }

    /// A new tab behind the one on screen, in the group of the agent's own.
    fn open_behind(&mut self, cwd: Option<String>, name: String, home: u64) -> Result<u64, String> {
        let profile = self.start_profile.clone();
        let command = match &profile {
            Some(profile) => profile.command.clone(),
            None => self.spawn_shell(),
        };
        let cwd = cwd.as_deref().and_then(term::accept_local_cwd);
        let pane = self
            .spawn_pane_launch(cwd.as_deref(), &command, None, profile.as_ref())
            .ok_or("the tab did not start")?;
        let id = pane.id;
        let group = self.find_pane(home).map(|(ti, _)| self.tabs[ti].group);
        let group = group.unwrap_or_else(|| self.active_group());
        self.adopt_behind(cwd, pane, Some(name), profile, group);
        Ok(id)
    }

    /// The palette's row: the setting on, and the command that tells Claude
    /// Code where Bayan is written at the prompt. Enter stays the user's.
    pub(crate) fn connect_claude(&mut self) {
        if self.elevated {
            self.report_error(
                tr("نافذة مسؤول", "Administrator window"),
                Row::AgentTabs.label_in(lang::get()),
            );
            return;
        }
        if !self.config.agent_tabs_on() {
            self.toggle_agent_tabs();
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string());
        match exe.and_then(|exe| cli::exe_display(&exe)) {
            Ok(exe) => self.write_at_prompt(None, |shell| connect_line(&exe, shell)),
            Err(error) => self.report_error(Row::AgentTabs.label_in(lang::get()), &error),
        }
    }
}

/// PowerShell takes a bare `--` for itself when `claude` is the script npm
/// installs, so there it is quoted.
fn connect_line(exe: &str, shell: shellint::ShellKind) -> String {
    let dashes = match shell {
        shellint::ShellKind::PowerShell => "'--'",
        _ => "--",
    };
    format!("claude mcp add --scope user bayan {dashes} \"{exe}\" --mcp")
}

/// What goes on in a pane, as an agent is told.
fn agent_state(pane: &mut Pane) -> Value {
    // an answer typed into a program counts as a command typed ahead until
    // two looks find nothing running
    let ahead = pane.session.look_ahead(Instant::now()).is_some();
    let state = match pane.work() {
        awake::Work::Idle => "idle",
        awake::Work::Command => "busy",
        awake::Work::Program => "program",
        awake::Work::Unknown => "unknown",
        awake::Work::Ended => "ended",
    };
    let (prompts, exit) = pane.session.last_end();
    // the code of the command before is not one of the command that runs
    let exit = exit.filter(|_| state == "idle");
    json!({ "state": state, "prompts": prompts, "exit": exit, "ahead": ahead })
}

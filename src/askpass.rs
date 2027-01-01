//! Passwords and unknown host keys for the connections that have no terminal
//! of their own: SFTP batches and port forwards.
//!
//! OpenSSH asks through a helper program (`SSH_ASKPASS`), and that helper is
//! `bayan.exe` again. It hands the question to the window that started the
//! connection over a named pipe, the window shows a card, and the answer goes
//! back to ssh on the helper's output. It is never on a command line, in an
//! environment variable or on disk.
//!
//! The pipe has a random name and the mux's one-user DACL. Names of pipes can
//! be listed, so a question must also carry the key of a connection that is
//! running now; the key dies with that connection.
//!
//! ssh itself refuses a host key that changed, before it asks anything. The
//! card can only accept a key ssh has never seen.

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

const PIPE_ENV: &str = "BAYAN_ASK_PIPE";
const KEY_ENV: &str = "BAYAN_ASK_KEY";
/// Longest answer. The buffer is made at once and never grows, because a
/// buffer that grows leaves its old bytes behind.
const MAX_SECRET: usize = 1024;
/// Keys that were on their way to something else when the card came up answer
/// nothing: it listens after this long without one.
const QUIET: Duration = Duration::from_millis(600);

/// Text that is wiped when dropped, and never printed.
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new() -> Self {
        Self(Vec::with_capacity(MAX_SECRET))
    }

    /// Add typed or pasted text. Control characters are left out: ssh reads
    /// one line. Text that does not fit is left out whole.
    pub fn push(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.0.len() + c.len_utf8() > MAX_SECRET {
                return;
            }
            let mut buf = [0u8; 4];
            self.0.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            wipe(&mut buf);
        }
    }

    pub fn pop(&mut self) {
        let at = self.0.iter().rposition(|b| b & 0xc0 != 0x80).unwrap_or(0);
        wipe(&mut self.0[at..]);
        self.0.truncate(at);
    }

    pub fn chars(&self) -> usize {
        self.0.iter().filter(|&&b| b & 0xc0 != 0x80).count()
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    fn copy(&self) -> Self {
        let mut copy = Self::new();
        copy.0.extend_from_slice(&self.0);
        copy
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrite with zeros in a way the compiler may not leave out.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: `b` is a valid, exclusive reference to one byte.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// What ssh wants to know.
#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    /// A server ssh has no key for. The lines that say which.
    NewHost(Vec<String>),
    /// A password, a passphrase or a code.
    Secret {
        text: String,
        /// The server wrote `text`, not ssh.
        by_server: bool,
        /// The same question comes with every SFTP step, so the answer may be
        /// kept while the browser is open.
        keep: bool,
    },
    /// Nothing the card should make easy to accept.
    Refuse,
}

/// `marked` says that this ssh marks a server's words, so that anything without
/// the mark is ssh's own.
pub fn classify(prompt: &str, marked: bool) -> Kind {
    let shown = |s: &str| crate::link::preview(s.trim(), 200);
    if prompt.starts_with("The authenticity of host ") {
        // The title names the host. The fingerprint is there to be compared,
        // so it has a row to itself.
        let lines = prompt.lines().map(str::trim);
        return Kind::NewHost(
            lines
                .skip(1)
                .filter(|l| !l.is_empty() && !l.starts_with("Are you sure"))
                // the picture of `VisualHostKey`, which would push out what
                // ssh says after it, such as a mismatch in DNS
                .filter(|l| !l.starts_with(['+', '|']))
                .flat_map(|l| match l.split_once(" key fingerprint is ") {
                    Some((kind, print)) => vec![kind, print.trim_end_matches('.')],
                    None => vec![l],
                })
                .take(8)
                .map(shown)
                .collect(),
        );
    }
    // the key of the name and the key of the address disagree
    if prompt.starts_with("Are you sure you want to continue connecting") {
        return Kind::Refuse;
    }
    // "(user@host) text": ssh puts the first part before the server's words
    let server = prompt.strip_prefix('(').filter(|_| marked);
    if let Some((who, said)) = server.and_then(|p| p.split_once(") ")) {
        return Kind::Secret {
            text: shown(said),
            by_server: true,
            keep: who.contains('@') && said.trim().eq_ignore_ascii_case("password:"),
        };
    }
    let by_ssh = marked
        && (prompt.ends_with("'s password: ") || prompt.starts_with("Enter passphrase for key "));
    Kind::Secret {
        text: shown(prompt),
        by_server: !by_ssh,
        keep: by_ssh,
    }
}

/// Who asks, where ssh says so: with a jump host it is not always the server
/// the user named, and that server must not get the other one's password.
fn asker(prompt: &str) -> Option<String> {
    let who = if let Some(rest) = prompt.strip_prefix("The authenticity of host '") {
        let who = rest.split_once('\'')?.0;
        // "[h]:2200 ([h]:2200)" when the name is an address
        match who.split_once(" (") {
            Some((name, address)) if address.trim_end_matches(')') == name => name,
            _ => who,
        }
    } else if let Some(rest) = prompt.strip_prefix('(') {
        rest.split_once(") ")?.0
    } else {
        prompt.strip_suffix("'s password: ")?
    };
    Some(crate::link::preview(who, 80))
}

/// One question on its way to the window. Dropping it is "no".
pub struct Question {
    run: u64,
    prompt: String,
    /// As in [`classify`].
    marked: bool,
    reply: mpsc::Sender<Secret>,
}

/// The time a connection spent waiting for a person, which is not its fault,
/// and whether that person ended it.
#[derive(Default)]
pub struct Waited(Mutex<(Duration, u32, Option<Instant>)>, AtomicBool);

impl Waited {
    fn begin(&self) {
        if let Ok(mut w) = self.0.lock() {
            w.1 += 1;
            w.2.get_or_insert_with(Instant::now);
        }
    }

    fn end(&self) {
        if let Ok(mut w) = self.0.lock() {
            w.1 = w.1.saturating_sub(1);
            if w.1 == 0 {
                let since = w.2.take();
                w.0 += since.map_or(Duration::ZERO, |since| since.elapsed());
            }
        }
    }

    /// `None` once the connection is to end.
    pub fn total(&self) -> Option<Duration> {
        if self.1.load(Ordering::Acquire) {
            return None;
        }
        let w = self.0.lock().ok()?;
        Some(w.0 + w.2.map_or(Duration::ZERO, |since| since.elapsed()))
    }
}

type Runs = Arc<Mutex<HashMap<String, (u64, Arc<Waited>)>>>;

/// The pipe the helpers dial. One per window, made with the first connection.
pub struct Server {
    pipe: String,
    runs: Runs,
    next: u64,
}

/// One connection that may ask. Its key is good until this is dropped.
pub struct Run {
    pub id: u64,
    pub waited: Arc<Waited>,
    pipe: String,
    key: String,
    runs: Runs,
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.runs.lock() {
            runs.remove(&self.key);
        }
    }
}

impl Server {
    pub fn start(ask: impl Fn(Question) + Clone + Send + 'static) -> Result<Self, String> {
        let random = crate::shellint::random_hex().ok_or("no random name")?;
        let pipe = format!(r"\\.\pipe\bayan-ask-{random}");
        let runs = Runs::default();
        let known = Arc::clone(&runs);
        crate::ctl::serve_pipe(&pipe, "bayan-ask", move |_, line, write| {
            match line
                .ok()
                .and_then(|line| wait_for_answer(&line, &known, &ask))
            {
                Some(secret) => {
                    write(b"+");
                    write(secret.bytes());
                    write(b"\n");
                }
                None => write(b"-\n"),
            }
        })?;
        Ok(Self {
            pipe,
            runs,
            next: 0,
        })
    }

    /// End a connection whose program watches its [`Waited`].
    pub fn stop(&self, run: u64) {
        if let Ok(runs) = self.runs.lock() {
            for (_, waited) in runs.values().filter(|(id, _)| *id == run) {
                waited.1.store(true, Ordering::Release);
            }
        }
    }

    /// Let one connection ask. `None` when no key can be made: it then runs
    /// as before, with keys only.
    pub fn run(&mut self) -> Option<Run> {
        let key = crate::shellint::random_hex()?;
        self.next += 1;
        let waited = Arc::new(Waited::default());
        let entry = (self.next, Arc::clone(&waited));
        self.runs.lock().ok()?.insert(key.clone(), entry);
        Some(Run {
            id: self.next,
            waited,
            pipe: self.pipe.clone(),
            key,
            runs: Arc::clone(&self.runs),
        })
    }
}

/// Whether the ssh on this computer marks a server's words. When its version
/// cannot be read, they count as unmarked. Asked once, on a pipe thread.
fn client_marks() -> bool {
    static MARKS: OnceLock<bool> = OnceLock::new();
    *MARKS.get_or_init(|| {
        let dir = crate::win32::system32_dir();
        let exe = crate::ssh::resolve_openssh(dir.as_deref(), |p| p.is_file());
        let version = exe.and_then(|exe| {
            let mut cmd = Command::new(exe);
            cmd.arg("-V");
            let none = || Some(Duration::ZERO);
            crate::process::run_with_stdin(cmd, Vec::new(), Duration::from_secs(5), &none)
        });
        version.is_some_and(|out| marks(&String::from_utf8_lossy(&out.stderr)))
    })
}

/// The mark, "(user@host) ", came with OpenSSH 8.5.
fn marks(version: &str) -> bool {
    let number = version.trim().strip_prefix("OpenSSH_").and_then(|v| {
        let v = v.strip_prefix("for_Windows_").unwrap_or(v);
        let (major, rest) = v.split_once('.')?;
        let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
    });
    number.is_some_and(|n| n >= (8, 5))
}

fn wait_for_answer(line: &str, runs: &Runs, ask: &impl Fn(Question)) -> Option<Secret> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let prompt = v.get("prompt")?.as_str()?.to_string();
    let (run, waited) = runs.lock().ok()?.get(v.get("key")?.as_str()?)?.clone();
    let (reply, answer) = mpsc::channel();
    waited.begin();
    ask(Question {
        run,
        prompt,
        marked: client_marks(),
        reply,
    });
    // ends when the card is answered, or dropped with its connection
    let answer = answer.recv().ok();
    waited.end();
    answer
}

impl Run {
    /// Make `cmd` ask through this program.
    pub fn arm(&self, cmd: &mut Command) -> std::io::Result<()> {
        cmd.env("SSH_ASKPASS", std::env::current_exe()?)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(PIPE_ENV, &self.pipe)
            .env(KEY_ENV, &self.key);
        // clients before 8.4 do not know the line above and look here
        if std::env::var_os("DISPLAY").is_none() {
            cmd.env("DISPLAY", "bayan");
        }
        Ok(())
    }
}

pub fn is_helper() -> bool {
    std::env::var_os(PIPE_ENV).is_some() && std::env::var_os(KEY_ENV).is_some()
}

/// `Some` when ssh started this process to ask a question. It is looked at
/// before the command line is, because the one argument is text a server may
/// have written.
pub fn helper() -> Option<std::process::ExitCode> {
    let (pipe, key) = (std::env::var(PIPE_ENV).ok()?, std::env::var(KEY_ENV).ok()?);
    // ssh wants a notice shown or an agent's key confirmed: not for this card
    if std::env::var_os("SSH_ASKPASS_PROMPT").is_some() {
        return Some(std::process::ExitCode::FAILURE);
    }
    let prompt = std::env::args_os().nth(1).unwrap_or_default();
    let prompt = prompt.to_string_lossy();
    let line = serde_json::json!({ "key": key, "prompt": prompt }).to_string();
    let answer = crate::ctl::round_trip_name(&pipe, &line);
    let Some(secret) = answer.as_deref().ok().and_then(|a| a.strip_prefix('+')) else {
        return Some(std::process::ExitCode::FAILURE);
    };
    use std::io::Write;
    let mut out = std::io::stdout();
    let sent = out
        .write_all(secret.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    Some(match sent {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    })
}

/// Answers of one open SFTP browser, by the exact question. They are wiped
/// when the browser drops this.
pub type Kept = Arc<Mutex<HashMap<String, Secret>>>;

struct Asking {
    host: String,
    kept: Weak<Mutex<HashMap<String, Secret>>>,
    /// Questions answered from `kept`, or stored there, in this connection.
    /// One that comes again was answered wrong.
    used: HashSet<String>,
    /// The user said no. Its questions stay open until it has ended: ssh takes
    /// "no" for an empty password and would send that to the server.
    refused: bool,
    held: Vec<mpsc::Sender<Secret>>,
}

pub struct Card {
    pub run: u64,
    pub host: String,
    pub kind: Kind,
    pub entry: Secret,
    prompt: String,
    reply: mpsc::Sender<Secret>,
    quiet_since: Instant,
    awake: bool,
}

impl Card {
    /// Whether a key pressed now was meant for this card.
    pub fn hears(&mut self, now: Instant) -> bool {
        self.awake |= now.saturating_duration_since(self.quiet_since) >= QUIET;
        self.quiet_since = now;
        self.awake
    }

    /// The line under the title, the lines below it.
    pub fn text(&self) -> (String, Vec<String>) {
        match &self.kind {
            Kind::NewHost(lines) => (
                crate::lang::tr(
                    "قارن هذا المفتاح بما أعطاك إياه صاحب الخادم",
                    "Compare this key with the one the server's owner gave you",
                )
                .to_string(),
                lines.clone(),
            ),
            Kind::Secret {
                text, by_server, ..
            } => {
                let line = if *by_server {
                    crate::lang::trf(
                        "الخادم يقول: {text}",
                        "The server says: {text}",
                        &[("text", text)],
                    )
                } else {
                    text.clone()
                };
                let dots = "•".repeat(self.entry.chars().min(40));
                (line, vec![format!("{dots}▌")])
            }
            Kind::Refuse => (String::new(), Vec::new()),
        }
    }

    pub fn title(&self) -> String {
        match &self.kind {
            Kind::NewHost(_) => crate::lang::trf(
                "خادم جديد: تثق بـ {host}؟",
                "New server: trust {host}?",
                &[("host", &self.host)],
            ),
            _ => crate::lang::trf(
                "كلمة السر لـ {host}",
                "Password for {host}",
                &[("host", &self.host)],
            ),
        }
    }
}

/// The window's side: the connections that may ask and the cards that wait.
#[derive(Default)]
pub struct Asks {
    runs: HashMap<u64, Asking>,
    cards: VecDeque<Card>,
    /// A card with letters in it went away on its own at this time.
    cut_off: Option<Instant>,
}

impl Asks {
    /// A connection to `host` starts. `kept` is the browser's store, if any.
    pub fn begin(&mut self, run: u64, host: &str, kept: Option<&Kept>) {
        self.runs.insert(
            run,
            Asking {
                host: crate::link::preview(host, 80),
                kept: kept.map(Arc::downgrade).unwrap_or_default(),
                used: HashSet::new(),
                refused: false,
                held: Vec::new(),
            },
        );
    }

    /// It ended. True when the user had said no, who then needs no error.
    /// `logged_in` is false when it never got in, which proves its answers
    /// wrong; a folder that may not be read does not.
    pub fn end(&mut self, run: u64, logged_in: bool, now: Instant) -> bool {
        self.drop_cards(run, now);
        let Some(asking) = self.runs.remove(&run) else {
            return false;
        };
        if let Some(kept) = asking.kept.upgrade().filter(|_| !logged_in) {
            if let Ok(mut kept) = kept.lock() {
                kept.retain(|prompt, _| !asking.used.contains(prompt));
            }
        }
        asking.refused
    }

    /// A question arrived. True when it needs a card.
    pub fn arrive(&mut self, q: Question, now: Instant) -> bool {
        let Some(asking) = self.runs.get_mut(&q.run) else {
            return false;
        };
        if asking.refused {
            asking.held.push(q.reply);
            return false;
        }
        let kind = classify(&q.prompt, q.marked);
        if kind == Kind::Refuse {
            return false;
        }
        let may_keep = matches!(kind, Kind::Secret { keep: true, .. });
        if let Some(kept) = asking.kept.upgrade().filter(|_| may_keep) {
            if let Ok(mut kept) = kept.lock() {
                if !asking.used.insert(q.prompt.clone()) {
                    kept.remove(&q.prompt);
                } else if let Some(secret) = kept.get(&q.prompt) {
                    let _ = q.reply.send(secret.copy());
                    return false;
                }
            }
        }
        self.cards.push_back(Card {
            run: q.run,
            // a name in unmarked text may be one the server made up
            host: asker(&q.prompt)
                .filter(|_| q.marked || matches!(kind, Kind::NewHost(_)))
                .unwrap_or_else(|| asking.host.clone()),
            kind,
            entry: Secret::new(),
            prompt: q.prompt,
            reply: q.reply,
            quiet_since: now,
            awake: false,
        });
        true
    }

    pub fn card(&self) -> Option<&Card> {
        self.cards.front()
    }

    pub fn card_mut(&mut self) -> Option<&mut Card> {
        self.cards.front_mut()
    }

    /// Enter: send what was typed, or trust the new key.
    pub fn accept(&mut self, now: Instant) {
        let Some(card) = self.cards.pop_front() else {
            return;
        };
        let answer = match card.kind {
            Kind::NewHost(_) => {
                let mut yes = Secret::new();
                yes.push("yes");
                yes
            }
            _ => card.entry,
        };
        if matches!(card.kind, Kind::Secret { keep: true, .. }) {
            let kept = self.runs.get(&card.run).and_then(|a| a.kept.upgrade());
            if let Some(kept) = kept {
                if let Ok(mut kept) = kept.lock() {
                    kept.insert(card.prompt, answer.copy());
                }
            }
        }
        let _ = card.reply.send(answer);
        self.wait_again(now);
    }

    /// Esc: no, and no to whatever else this connection asks. The caller ends
    /// the connection.
    pub fn refuse(&mut self, now: Instant) -> Option<u64> {
        let run = self.cards.front()?.run;
        self.refuse_run(run, now);
        self.cut_off = None;
        Some(run)
    }

    /// The same for a connection nobody waits for any more.
    pub fn refuse_run(&mut self, run: u64, now: Instant) {
        let held = self.drop_cards(run, now);
        if let Some(asking) = self.runs.get_mut(&run) {
            asking.refused = true;
            asking.held.extend(held);
        }
    }

    /// Take a connection's cards away. The rest of an answer being typed must
    /// reach neither the next card nor the terminal.
    fn drop_cards(&mut self, run: u64, now: Instant) -> Vec<mpsc::Sender<Secret>> {
        let front = self.cards.front().filter(|c| c.run == run);
        let typed = front.map(|c| c.entry.chars() > 0);
        let (gone, stay) = self.cards.drain(..).partition(|c| c.run == run);
        self.cards = stay;
        if let Some(typed) = typed {
            self.cut_off = typed.then_some(now);
            self.wait_again(now);
        }
        let gone: VecDeque<Card> = gone;
        gone.into_iter().map(|c| c.reply).collect()
    }

    /// Whether a key pressed now still belongs to a card that went away.
    pub fn cut_off(&self, now: Instant) -> bool {
        self.cut_off
            .is_some_and(|at| now.saturating_duration_since(at) < QUIET)
    }

    /// Such a key was pressed.
    pub fn swallow(&mut self, now: Instant) {
        self.cut_off = self.cut_off(now).then_some(now);
    }

    /// The front card listens only after a pause from now: the key that
    /// answered one card must not answer the next, and keys typed while a card
    /// lay hidden were not for it.
    pub fn wait_again(&mut self, now: Instant) {
        if let Some(next) = self.cards.front_mut() {
            (next.quiet_since, next.awake) = (now, false);
        }
    }
}

/// A card as ssh would raise it, for the pictures of `look.rs`.
#[cfg(test)]
pub fn for_a_picture(prompt: &str, typed: &str) -> Asks {
    let mut asks = Asks::default();
    asks.begin(1, "me@example.com", None);
    let (reply, prompt) = (mpsc::channel().0, prompt.to_string());
    let question = Question {
        run: 1,
        prompt,
        marked: true,
        reply,
    };
    asks.arrive(question, Instant::now());
    asks.card_mut().expect("the card is up").entry.push(typed);
    asks
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "ana@h.example's password: ";
    const NEW_HOST: &str = "The authenticity of host 'h (1.2.3.4)' can't be established.\n\
        ED25519 key fingerprint is SHA256:abc.\n\
        This key is not known by any other names.\n\
        Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    fn question(run: u64, prompt: &str) -> (Question, mpsc::Receiver<Secret>) {
        let (reply, answer) = mpsc::channel();
        let prompt = prompt.to_string();
        let question = Question {
            run,
            prompt,
            marked: true,
            reply,
        };
        (question, answer)
    }

    fn typed(asks: &mut Asks, text: &str) {
        asks.card_mut().unwrap().entry.push(text);
        asks.accept(Instant::now());
    }

    fn said(answer: &mpsc::Receiver<Secret>) -> Option<String> {
        let secret = answer.try_recv().ok()?;
        Some(String::from_utf8(secret.bytes().to_vec()).unwrap())
    }

    #[test]
    fn a_question_is_told_apart_by_who_wrote_it() {
        let Kind::NewHost(lines) = classify(NEW_HOST, true) else {
            panic!("not a new host");
        };
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[..2], ["ED25519", "SHA256:abc"]);
        assert_eq!(
            classify(
                "Are you sure you want to continue connecting (yes/no)? ",
                true
            ),
            Kind::Refuse
        );
        let secret = |text: &str, by_server, keep| Kind::Secret {
            text: text.into(),
            by_server,
            keep,
        };
        assert_eq!(
            classify(PASSWORD, true),
            secret("ana@h.example's password:", false, true)
        );
        assert_eq!(
            classify("Enter passphrase for key 'C:\\k': ", true),
            secret("Enter passphrase for key 'C:\\k':", false, true)
        );
        assert_eq!(
            classify("(ana@h) Password: ", true),
            secret("Password:", true, true)
        );
        // a code is good once, and unmarked text may be the server's
        assert_eq!(
            classify("(ana@h) Code: ", true),
            secret("Code:", true, false)
        );
        assert_eq!(
            classify("Password: ", true),
            secret("Password:", true, false)
        );
        // a server cannot dress its text as ssh's own question
        let fake = format!("(eve@jump) {NEW_HOST}");
        assert!(matches!(
            classify(&fake, true),
            Kind::Secret {
                by_server: true,
                keep: false,
                ..
            }
        ));
        let Kind::Secret { text, .. } = classify("(e@j) a\u{202e}b\x1b[2J", true) else {
            panic!("not a secret");
        };
        assert!(!text.contains(['\u{202e}', '\x1b']));
    }

    #[test]
    fn the_card_names_the_server_that_asks() {
        let who = |prompt: &str| asker(prompt).unwrap_or_default();
        assert_eq!(who("eve@jump's password: "), "eve@jump");
        assert_eq!(who("(eve@jump) Password for bank: "), "eve@jump");
        assert_eq!(who(NEW_HOST), "h (1.2.3.4)");
        let same = NEW_HOST.replace("h (1.2.3.4)", "[::1]:22 ([::1]:22)");
        assert_eq!(who(&same), "[::1]:22");
        assert_eq!(asker("Enter passphrase for key 'C:\\k': "), None);
        let mut asks = Asks::default();
        asks.begin(1, "bank", None);
        let (q, _answer) = question(1, "(eve@jump) Password: ");
        assert!(asks.arrive(q, Instant::now()));
        assert!(asks.card().unwrap().title().contains("eve@jump"));
    }

    #[test]
    fn an_ssh_that_marks_nothing_is_not_believed() {
        for yes in [
            "OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2",
            "OpenSSH_8.5p1\r\n",
            "OpenSSH_10.0p2",
        ] {
            assert!(marks(yes), "{yes}");
        }
        for no in [
            "OpenSSH_for_Windows_8.1p1, LibreSSL 3.0.2",
            "OpenSSH_8.4",
            "",
            "OpenSSH_x.y",
        ] {
            assert!(!marks(no), "{no}");
        }
        let kept = Kept::default();
        let mut asks = Asks::default();
        let now = Instant::now();
        asks.begin(1, "bank", Some(&kept));
        let (q, _answer) = question(1, PASSWORD);
        assert!(asks.arrive(q, now));
        typed(&mut asks, "right");
        // the same words again, from who knows whom
        asks.begin(2, "bank", Some(&kept));
        let (q, answer) = question(2, PASSWORD);
        assert!(asks.arrive(Question { marked: false, ..q }, now));
        assert!(said(&answer).is_none());
        let card = asks.card().unwrap();
        assert!(card.title().contains("bank") && !card.title().contains("ana"));
        assert!(matches!(
            card.kind,
            Kind::Secret {
                by_server: true,
                keep: false,
                ..
            }
        ));
    }

    #[test]
    fn a_secret_is_one_line_and_loses_its_last_letter_whole() {
        let mut s = Secret::new();
        s.push("سرّ\r\n1");
        assert_eq!(s.bytes(), "سرّ1".as_bytes());
        assert_eq!(s.chars(), 4);
        s.pop();
        s.pop();
        assert_eq!(s.bytes(), "سر".as_bytes());
        let room = s.0.capacity();
        s.push(&"x".repeat(MAX_SECRET * 2));
        assert_eq!((s.bytes().len(), s.0.capacity()), (MAX_SECRET, room));
        let mut bytes = *b"abc";
        wipe(&mut bytes);
        assert_eq!(bytes, [0; 3]);
    }

    #[test]
    fn the_browser_asks_once_and_a_wrong_answer_is_not_used_again() {
        let kept = Kept::default();
        let mut asks = Asks::default();
        let now = Instant::now();
        asks.begin(1, "h", Some(&kept));
        let (q, answer) = question(1, PASSWORD);
        assert!(asks.arrive(q, now));
        typed(&mut asks, "right");
        assert_eq!(said(&answer).as_deref(), Some("right"));
        assert!(!asks.end(1, true, now));
        // the next step answers itself, and only that exact question
        asks.begin(2, "h", Some(&kept));
        let (q, answer) = question(2, PASSWORD);
        assert!(!asks.arrive(q, now));
        assert_eq!(said(&answer).as_deref(), Some("right"));
        let (q, _answer) = question(2, "eve@h.example's password: ");
        assert!(asks.arrive(q, now));
        // asked again in one connection: the kept answer was wrong
        let (q, answer) = question(2, PASSWORD);
        assert!(asks.arrive(q, now));
        assert!(said(&answer).is_none());
        asks.end(2, false, now);
        assert!(kept.lock().unwrap().is_empty());
        // a forward has no browser: nothing is kept
        asks.begin(3, "h", None);
        let (q, _answer) = question(3, PASSWORD);
        assert!(asks.arrive(q, now));
        typed(&mut asks, "once");
        asks.end(3, true, now);
        assert!(kept.lock().unwrap().is_empty());
    }

    #[test]
    fn no_means_no_for_the_whole_connection() {
        let mut asks = Asks::default();
        let now = Instant::now();
        asks.begin(1, "h", None);
        let (q, answer) = question(1, NEW_HOST);
        assert!(asks.arrive(q, now));
        assert_eq!(asks.refuse(now), Some(1));
        assert!(asks.card().is_none());
        let (q, second) = question(1, PASSWORD);
        assert!(!asks.arrive(q, now));
        // "no" would send an empty password: it waits for ssh to be gone
        let open = Err(mpsc::TryRecvError::Empty);
        assert_eq!(answer.try_recv().map(drop), open);
        assert_eq!(second.try_recv().map(drop), open);
        assert!(asks.end(1, false, now), "the user knows why it ended");
        assert!(answer.recv().is_err() && second.recv().is_err());
        // an unknown connection gets no card, and one that ends takes its own
        let (q, _answer) = question(9, PASSWORD);
        assert!(!asks.arrive(q, now));
        asks.begin(2, "h", None);
        let (q, answer) = question(2, PASSWORD);
        assert!(asks.arrive(q, now));
        asks.end(2, false, now);
        assert!(asks.card().is_none() && answer.recv().is_err());
    }

    #[test]
    fn keys_meant_for_something_else_do_not_answer() {
        let mut asks = Asks::default();
        let t = Instant::now();
        let after = |ms| t + Duration::from_millis(ms);
        asks.begin(1, "h", None);
        let (q, answer) = question(1, NEW_HOST);
        let (second, _a) = question(1, PASSWORD);
        assert!(asks.arrive(q, t) && asks.arrive(second, t));
        let card = asks.card_mut().unwrap();
        assert!(!card.hears(after(300)));
        assert!(!card.hears(after(800)), "still typing");
        assert!(card.hears(after(1500)));
        assert!(card.hears(after(1510)));
        asks.accept(after(1510));
        assert_eq!(said(&answer).as_deref(), Some("yes"));
        assert!(!asks.card_mut().unwrap().hears(after(1600)));
        // it lay under another card for long, and has just come into view
        asks.wait_again(after(9000));
        assert!(!asks.card_mut().unwrap().hears(after(9100)));
        assert!(asks.card_mut().unwrap().hears(after(9800)));
    }

    #[test]
    fn the_rest_of_a_cut_off_password_goes_nowhere() {
        let mut asks = Asks::default();
        let t = Instant::now();
        let after = |ms| t + Duration::from_millis(ms);
        for (run, host) in [(1, "a"), (2, "b")] {
            asks.begin(run, host, None);
            let (q, _answer) = question(run, PASSWORD);
            assert!(asks.arrive(q, t));
        }
        asks.card_mut().unwrap().entry.push("hal");
        asks.end(1, false, after(5000));
        // the next card has waited long, and still does not take them
        let next = asks.card_mut().unwrap();
        assert_eq!(next.run, 2);
        assert!(!next.hears(after(5100)));
        next.entry.push("x");
        asks.end(2, false, after(9000));
        // nor does the terminal, while they keep coming
        assert!(asks.cut_off(after(9100)));
        asks.swallow(after(9500));
        assert!(asks.cut_off(after(9900)));
        assert!(!asks.cut_off(after(10200)));
        // an empty card took no letters
        asks.begin(3, "c", None);
        let (q, _answer) = question(3, PASSWORD);
        assert!(asks.arrive(q, t));
        asks.end(3, false, after(20000));
        assert!(!asks.cut_off(after(20001)));
    }

    #[test]
    fn what_dns_says_about_a_key_is_not_pushed_out_by_its_picture() {
        let art = "+--[ED25519 256]--+\n".to_string() + &"|  o.. |\n".repeat(9);
        let dns = "No matching host key fingerprint found in DNS.";
        let prompt = NEW_HOST.replace("abc.\n", &format!("abc.\n{art}{dns}\n"));
        let Kind::NewHost(lines) = classify(&prompt, true) else {
            panic!("not a new host");
        };
        assert!(lines.iter().any(|l| l == dns));
        assert!(!lines.iter().any(|l| l.contains('|')));
    }

    #[test]
    fn waiting_for_a_person_is_counted_apart() {
        let w = Waited::default();
        assert_eq!(w.total().unwrap(), Duration::ZERO);
        w.begin();
        std::thread::sleep(Duration::from_millis(20));
        assert!(w.total().unwrap() >= Duration::from_millis(20));
        w.end();
        let total = w.total().unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(w.total().unwrap(), total);
    }

    /// Over the real pipe: the right key gets the answer, any other none, and
    /// a key is dead once its connection is.
    #[cfg(windows)]
    #[test]
    fn only_a_running_connection_may_ask() {
        let (asked, window) = mpsc::channel();
        let mut server = Server::start(move |q| drop(asked.send(q))).unwrap();
        let run = server.run().unwrap();
        let ask = |key: &str| {
            let line = serde_json::json!({ "key": key, "prompt": PASSWORD }).to_string();
            crate::ctl::round_trip_name(&run.pipe, &line).unwrap()
        };
        assert_eq!(ask("0123456789abcdef0123456789abcdef"), "-");
        let user = std::thread::spawn(move || {
            let q: Question = window.recv().unwrap();
            let mut secret = Secret::new();
            secret.push("سر +1");
            q.reply.send(secret).unwrap();
            window
        });
        assert_eq!(ask(&run.key), "+سر +1");
        let window = user.join().unwrap();
        assert!(run.waited.total().is_some());
        server.stop(run.id + 1);
        assert!(run.waited.total().is_some());
        server.stop(run.id);
        assert!(run.waited.total().is_none());
        let (pipe, key) = (run.pipe.clone(), run.key.clone());
        drop(run);
        let line = serde_json::json!({ "key": key, "prompt": PASSWORD }).to_string();
        assert_eq!(crate::ctl::round_trip_name(&pipe, &line).unwrap(), "-");
        assert!(window.try_recv().is_err());
    }
}

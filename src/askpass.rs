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
use std::sync::{mpsc, Arc, Mutex, Weak};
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

pub fn classify(prompt: &str) -> Kind {
    let shown = |s: &str| crate::link::preview(s.trim(), 200);
    if prompt.starts_with("The authenticity of host ") {
        // The title names the host. The fingerprint is there to be compared,
        // so it has a row to itself.
        let lines = prompt.lines().map(str::trim);
        return Kind::NewHost(
            lines
                .skip(1)
                .filter(|l| !l.is_empty() && !l.starts_with("Are you sure"))
                .flat_map(|l| match l.split_once(" key fingerprint is ") {
                    Some((kind, print)) => vec![kind, print.trim_end_matches('.')],
                    None => vec![l],
                })
                .take(6)
                .map(shown)
                .collect(),
        );
    }
    // the key of the name and the key of the address disagree
    if prompt.starts_with("Are you sure you want to continue connecting") {
        return Kind::Refuse;
    }
    // "(user@host) text": ssh puts the first part before the server's words
    if let Some((who, said)) = prompt.strip_prefix('(').and_then(|p| p.split_once(") ")) {
        return Kind::Secret {
            text: shown(said),
            by_server: true,
            keep: who.contains('@') && said.trim().eq_ignore_ascii_case("password:"),
        };
    }
    let by_ssh =
        prompt.ends_with("'s password: ") || prompt.starts_with("Enter passphrase for key ");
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
    reply: mpsc::Sender<Secret>,
}

/// The time a connection spent waiting for a person, which is not its fault.
#[derive(Default)]
pub struct Waited(Mutex<(Duration, u32, Option<Instant>)>);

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

    pub fn total(&self) -> Duration {
        self.0.lock().map_or(Duration::ZERO, |w| {
            w.0 + w.2.map_or(Duration::ZERO, |since| since.elapsed())
        })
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
        crate::ctl::serve_pipe(&pipe, "bayan-ask", move |line, write| {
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

fn wait_for_answer(line: &str, runs: &Runs, ask: &impl Fn(Question)) -> Option<Secret> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let prompt = v.get("prompt")?.as_str()?.to_string();
    let (run, waited) = runs.lock().ok()?.get(v.get("key")?.as_str()?)?.clone();
    let (reply, answer) = mpsc::channel();
    waited.begin();
    ask(Question { run, prompt, reply });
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
    refused: bool,
}

pub struct Card {
    run: u64,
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
            },
        );
    }

    /// It ended. True when the user had said no, who then needs no error.
    pub fn end(&mut self, run: u64, ok: bool) -> bool {
        self.cards.retain(|c| c.run != run);
        let Some(asking) = self.runs.remove(&run) else {
            return false;
        };
        if let Some(kept) = asking.kept.upgrade().filter(|_| !ok) {
            if let Ok(mut kept) = kept.lock() {
                kept.retain(|prompt, _| !asking.used.contains(prompt));
            }
        }
        asking.refused
    }

    /// A question arrived. True when it needs a card.
    pub fn arrive(&mut self, q: Question, now: Instant) -> bool {
        let Some(asking) = self.runs.get_mut(&q.run).filter(|a| !a.refused) else {
            return false;
        };
        let kind = classify(&q.prompt);
        if kind == Kind::Refuse {
            return false;
        }
        if let Some(kept) = asking.kept.upgrade() {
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
            host: asker(&q.prompt).unwrap_or_else(|| asking.host.clone()),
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

    /// Esc: no, and no to whatever else this connection asks.
    pub fn refuse(&mut self, now: Instant) {
        let Some(card) = self.cards.pop_front() else {
            return;
        };
        if let Some(asking) = self.runs.get_mut(&card.run) {
            asking.refused = true;
        }
        self.cards.retain(|c| c.run != card.run);
        self.wait_again(now);
    }

    /// The key that answered one card must not answer the next.
    fn wait_again(&mut self, now: Instant) {
        if let Some(next) = self.cards.front_mut() {
            (next.quiet_since, next.awake) = (now, false);
        }
    }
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
        (Question { run, prompt, reply }, answer)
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
        let Kind::NewHost(lines) = classify(NEW_HOST) else {
            panic!("not a new host");
        };
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[..2], ["ED25519", "SHA256:abc"]);
        assert_eq!(
            classify("Are you sure you want to continue connecting (yes/no)? "),
            Kind::Refuse
        );
        let secret = |text: &str, by_server, keep| Kind::Secret {
            text: text.into(),
            by_server,
            keep,
        };
        assert_eq!(
            classify(PASSWORD),
            secret("ana@h.example's password:", false, true)
        );
        assert_eq!(
            classify("Enter passphrase for key 'C:\\k': "),
            secret("Enter passphrase for key 'C:\\k':", false, true)
        );
        assert_eq!(
            classify("(ana@h) Password: "),
            secret("Password:", true, true)
        );
        // a code is good once, and unmarked text may be the server's
        assert_eq!(classify("(ana@h) Code: "), secret("Code:", true, false));
        assert_eq!(classify("Password: "), secret("Password:", true, false));
        // a server cannot dress its text as ssh's own question
        let fake = format!("(eve@jump) {NEW_HOST}");
        assert!(matches!(
            classify(&fake),
            Kind::Secret {
                by_server: true,
                keep: false,
                ..
            }
        ));
        let Kind::Secret { text, .. } = classify("(e@j) a\u{202e}b\x1b[2J") else {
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
        assert!(!asks.end(1, true));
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
        asks.end(2, false);
        assert!(kept.lock().unwrap().is_empty());
        // a forward has no browser: nothing is kept
        asks.begin(3, "h", None);
        let (q, _answer) = question(3, PASSWORD);
        assert!(asks.arrive(q, now));
        typed(&mut asks, "once");
        asks.end(3, true);
        assert!(kept.lock().unwrap().is_empty());
    }

    #[test]
    fn no_means_no_for_the_whole_connection() {
        let mut asks = Asks::default();
        let now = Instant::now();
        asks.begin(1, "h", None);
        let (q, answer) = question(1, NEW_HOST);
        assert!(asks.arrive(q, now));
        asks.refuse(now);
        assert!(asks.card().is_none());
        assert!(matches!(
            answer.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        let (q, answer) = question(1, PASSWORD);
        assert!(!asks.arrive(q, now));
        assert!(answer.recv().is_err());
        assert!(asks.end(1, false), "the user knows why it ended");
        // an unknown connection gets no card, and one that ends takes its own
        let (q, _answer) = question(9, PASSWORD);
        assert!(!asks.arrive(q, now));
        asks.begin(2, "h", None);
        let (q, answer) = question(2, PASSWORD);
        assert!(asks.arrive(q, now));
        asks.end(2, false);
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
    }

    #[test]
    fn waiting_for_a_person_is_counted_apart() {
        let w = Waited::default();
        assert_eq!(w.total(), Duration::ZERO);
        w.begin();
        std::thread::sleep(Duration::from_millis(20));
        assert!(w.total() >= Duration::from_millis(20));
        w.end();
        let total = w.total();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(w.total(), total);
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
        let (pipe, key) = (run.pipe.clone(), run.key.clone());
        drop(run);
        let line = serde_json::json!({ "key": key, "prompt": PASSWORD }).to_string();
        assert_eq!(crate::ctl::round_trip_name(&pipe, &line).unwrap(), "-");
        assert!(window.try_recv().is_err());
    }
}

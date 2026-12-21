//! The debugger across programs: a game in its own window (Play) or an
//! exported game talks to the editor over a local TCP connection.
//!
//! The editor listens ([`EditorLink`], port [`DEFAULT_PORT`] or the next
//! free one); the game connects ([`GameLink`]) when started with
//! `--debug HOST:PORT` (the editor adds it for Play in a window) or with
//! the `RAIL_DEBUG=HOST:PORT` environment variable. Messages are lines of
//! tab-separated fields:
//!
//! - editor → game: `bp FILE LINE FILE LINE …`, `step continue|over|into|out`
//! - game → editor: `hello NAME`, `paused …` (where it stopped, the call
//!   stack, variables), `running`
//!
//! The game applies commands to its own [`super::debug`] state between
//! frames, so the script engine works exactly as in the Game tab.

use super::debug::{self, Paused, Step};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};

/// The port the editor listens on first (it tries the next ones if taken).
pub const DEFAULT_PORT: u16 = 6007;

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some('r') => o.push('\r'),
            Some(c) => o.push(c),
            None => {}
        }
    }
    o
}

fn line(fields: &[String]) -> String {
    let mut s = fields.iter().map(|f| esc(f)).collect::<Vec<_>>().join("\t");
    s.push('\n');
    s
}

fn step_name(s: Step) -> &'static str {
    match s {
        Step::Continue => "continue",
        Step::Over => "over",
        Step::Into => "into",
        Step::Out => "out",
    }
}

fn step_from(s: &str) -> Option<Step> {
    Some(match s {
        "continue" => Step::Continue,
        "over" => Step::Over,
        "into" => Step::Into,
        "out" => Step::Out,
        _ => return None,
    })
}

/// A message from the editor to the game.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Breakpoints(Vec<(String, u32)>),
    Step(Step),
}

impl Command {
    pub fn encode(&self) -> String {
        match self {
            Command::Breakpoints(list) => {
                let mut f = vec!["bp".to_string()];
                for (file, l) in list {
                    f.push(file.clone());
                    f.push(l.to_string());
                }
                line(&f)
            }
            Command::Step(s) => line(&["step".into(), step_name(*s).into()]),
        }
    }

    pub fn decode(text: &str) -> Option<Command> {
        let f: Vec<String> = text.trim_end_matches(['\n', '\r']).split('\t').map(unesc).collect();
        match f.first()?.as_str() {
            "bp" => {
                let mut list = Vec::new();
                for pair in f[1..].chunks(2) {
                    if let [file, l] = pair {
                        list.push((file.clone(), l.parse().ok()?));
                    }
                }
                Some(Command::Breakpoints(list))
            }
            "step" => Some(Command::Step(step_from(f.get(1)?)?)),
            _ => None,
        }
    }
}

/// A message from the game to the editor.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The game connected (its name).
    Hello(String),
    Paused(Paused),
    Running,
}

impl Event {
    pub fn encode(&self) -> String {
        match self {
            Event::Hello(name) => line(&["hello".into(), name.clone()]),
            Event::Running => line(&["running".into()]),
            Event::Paused(p) => {
                let mut f = vec!["paused".to_string(), p.file.clone(), p.line.to_string(), (p.at_breakpoint as u8).to_string()];
                f.push(p.stack.len().to_string());
                for (func, file, l) in &p.stack {
                    f.extend([func.clone(), file.clone(), l.to_string()]);
                }
                for vars in [&p.locals, &p.members] {
                    f.push(vars.len().to_string());
                    for (n, v) in vars {
                        f.extend([n.clone(), v.clone()]);
                    }
                }
                line(&f)
            }
        }
    }

    pub fn decode(text: &str) -> Option<Event> {
        let f: Vec<String> = text.trim_end_matches(['\n', '\r']).split('\t').map(unesc).collect();
        match f.first()?.as_str() {
            "hello" => Some(Event::Hello(f.get(1).cloned().unwrap_or_default())),
            "running" => Some(Event::Running),
            "paused" => {
                let mut it = f.into_iter().skip(1);
                let mut next = || it.next();
                let file = next()?;
                let line: u32 = next()?.parse().ok()?;
                let at_breakpoint = next()? == "1";
                let n: usize = next()?.parse().ok()?;
                let mut stack = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    stack.push((next()?, next()?, next()?.parse().ok()?));
                }
                let vars = |next: &mut dyn FnMut() -> Option<String>| -> Option<Vec<(String, String)>> {
                    let n: usize = next()?.parse().ok()?;
                    let mut v = Vec::with_capacity(n.min(4096));
                    for _ in 0..n {
                        v.push((next()?, next()?));
                    }
                    Some(v)
                };
                let locals = vars(&mut next)?;
                let members = vars(&mut next)?;
                Some(Event::Paused(Paused { file, line, node: None, stack, locals, members, at_breakpoint }))
            }
            _ => None,
        }
    }
}

/// Read lines from `stream` on a thread; `None` is sent when it closes.
fn reader(stream: &TcpStream) -> std::io::Result<Receiver<Option<String>>> {
    let read = stream.try_clone()?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for l in BufReader::new(read).lines() {
            match l {
                Ok(l) => {
                    if tx.send(Some(l)).is_err() {
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(None);
    });
    Ok(rx)
}

/// The game's end: connects to the editor and follows its commands.
pub struct GameLink {
    stream: TcpStream,
    rx: Receiver<Option<String>>,
    /// What the editor was last told (None: nothing yet).
    told: Option<Option<(String, u32, usize)>>,
    closed: bool,
}

impl GameLink {
    /// Connect to the editor at `addr` ("127.0.0.1:6007").
    pub fn connect(addr: &str, name: &str) -> std::io::Result<GameLink> {
        let stream = TcpStream::connect(addr)?;
        let _ = stream.set_nodelay(true);
        let rx = reader(&stream)?;
        let mut link = GameLink { stream, rx, told: None, closed: false };
        link.send(&Event::Hello(name.to_string()));
        Ok(link)
    }

    /// The address to connect to: `--debug HOST:PORT` in `args`, else the
    /// `RAIL_DEBUG` environment variable.
    pub fn address(args: &[String]) -> Option<String> {
        let from_args = args.iter().position(|a| a == "--debug").and_then(|i| args.get(i + 1)).cloned();
        from_args.or_else(|| std::env::var("RAIL_DEBUG").ok()).filter(|s| !s.trim().is_empty())
    }

    fn send(&mut self, e: &Event) {
        if self.closed {
            return;
        }
        if self.stream.write_all(e.encode().as_bytes()).and_then(|_| self.stream.flush()).is_err() {
            self.closed = true;
        }
    }

    /// Still connected?
    pub fn connected(&self) -> bool {
        !self.closed
    }

    /// Between frames: apply the editor's commands, then tell it about a
    /// new stop (or that the game runs again). When the editor goes away,
    /// breakpoints are dropped and a stopped game goes on.
    pub fn pump(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg.as_deref().and_then(Command::decode) {
                Some(Command::Breakpoints(list)) => debug::set_breakpoints(list),
                Some(Command::Step(s)) => debug::request(s),
                None if msg.is_none() => self.closed = true,
                None => {}
            }
        }
        if self.closed {
            debug::set_breakpoints(Vec::new());
            debug::request(Step::Continue);
            return;
        }
        let now = debug::paused();
        let key = now.as_ref().map(|p| (p.file.clone(), p.line, p.stack.len()));
        if self.told.as_ref() != Some(&key) {
            // A resume asked but not yet taken still shows as paused.
            if now.is_some() && debug::with(|d| d.resume.is_some()) {
                return;
            }
            self.told = Some(key);
            match now {
                Some(p) => self.send(&Event::Paused(p)),
                None => self.send(&Event::Running),
            }
        }
    }
}

impl Drop for GameLink {
    fn drop(&mut self) {
        // The reader thread holds a copy of the socket: close it for both.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The editor's end: listens for games and talks to the newest one.
pub struct EditorLink {
    listener: TcpListener,
    pub port: u16,
    conn: Option<(TcpStream, Receiver<Option<String>>)>,
    /// The connected game's name (None: no game connected).
    pub game: Option<String>,
    /// Where the connected game is stopped (None: running).
    pub paused: Option<Paused>,
    /// Breakpoints last sent (sent again to a new game).
    sent: Option<Vec<(String, u32)>>,
}

impl EditorLink {
    /// Listen on 127.0.0.1, `port` or one of the next 20.
    pub fn listen(port: u16) -> std::io::Result<EditorLink> {
        let mut last = None;
        for p in port..port.saturating_add(20) {
            match TcpListener::bind(("127.0.0.1", p)) {
                Ok(listener) => {
                    listener.set_nonblocking(true)?;
                    let port = listener.local_addr()?.port();
                    return Ok(EditorLink { listener, port, conn: None, game: None, paused: None, sent: None });
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no free port")))
    }

    /// The address a game should connect to.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Accept a new game and read what the connected one sent. Returns the
    /// events (a lost game shows as `game` becoming None).
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if let Ok((stream, _)) = self.listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_nodelay(true);
            if let Ok(rx) = reader(&stream) {
                if let Some((old, _)) = self.conn.replace((stream, rx)) {
                    let _ = old.shutdown(Shutdown::Both);
                }
                self.game = Some(String::new());
                self.paused = None;
                if let Some(list) = self.sent.clone() {
                    self.send(&Command::Breakpoints(list));
                }
            }
        }
        let mut lost = false;
        if let Some((_, rx)) = &self.conn {
            while let Ok(msg) = rx.try_recv() {
                let Some(text) = msg else {
                    lost = true;
                    break;
                };
                if let Some(e) = Event::decode(&text) {
                    out.push(e);
                }
            }
        }
        for e in &out {
            match e {
                Event::Hello(n) => self.game = Some(n.clone()),
                Event::Paused(p) => self.paused = Some(p.clone()),
                Event::Running => self.paused = None,
            }
        }
        if lost {
            self.conn = None;
            self.game = None;
            self.paused = None;
        }
        out
    }

    fn send(&mut self, c: &Command) {
        let failed = match &mut self.conn {
            Some((s, _)) => s.write_all(c.encode().as_bytes()).and_then(|_| s.flush()).is_err(),
            None => false,
        };
        if failed {
            self.conn = None;
            self.game = None;
            self.paused = None;
        }
    }

    /// Breakpoints for the game (now, and for each game that connects).
    pub fn set_breakpoints(&mut self, list: &[(String, u32)]) {
        self.sent = Some(list.to_vec());
        self.send(&Command::Breakpoints(list.to_vec()));
    }

    /// Go on from a stop in the connected game.
    pub fn step(&mut self, s: Step) {
        if self.paused.is_some() {
            self.send(&Command::Step(s));
            // Shown as running until the game stops again.
            self.paused = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let c = Command::Breakpoints(vec![("scripts/a b.rail".into(), 3), ("x\tod\\d.rail".into(), 40)]);
        assert_eq!(Command::decode(&c.encode()), Some(c));
        assert_eq!(Command::decode(&Command::Step(Step::Out).encode()), Some(Command::Step(Step::Out)));
        let p = Paused {
            file: "main.rail".into(),
            line: 7,
            node: None,
            stack: vec![("ready".into(), "main.rail".into(), 3), ("f".into(), "main.rail".into(), 7)],
            locals: vec![("s".into(), "\"a\nb\"".into())],
            members: vec![],
            at_breakpoint: true,
        };
        let e = Event::Paused(p);
        assert_eq!(Event::decode(&e.encode()), Some(e));
        assert_eq!(Event::decode(&Event::Running.encode()), Some(Event::Running));
        assert!(Event::decode("nonsense").is_none());
        assert_eq!(GameLink::address(&["--debug".into(), "127.0.0.1:9".into()]).as_deref(), Some("127.0.0.1:9"));
    }

    #[test]
    fn a_game_and_the_editor_talk() {
        let mut ed = EditorLink::listen(DEFAULT_PORT + 50).unwrap();
        ed.set_breakpoints(&[("main.rail".into(), 4)]);
        // The game runs on its own thread (its debugger state is per thread).
        let addr = ed.address();
        let (to_test, from_game) = channel();
        let (to_game, steps) = channel::<()>();
        let game = std::thread::spawn(move || {
            debug::reset();
            let mut link = GameLink::connect(&addr, "Test Game").unwrap();
            // Wait for the breakpoints.
            for _ in 0..500 {
                link.pump();
                if debug::active() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            to_test.send(debug::with(|d| d.breakpoints.clone())).unwrap();
            // Pretend a script stopped.
            debug::with(|d| d.paused = Some(Paused { file: "main.rail".into(), line: 4, at_breakpoint: true, ..Default::default() }));
            link.pump();
            steps.recv().unwrap();
            for _ in 0..500 {
                link.pump();
                if debug::with(|d| d.resume.is_some()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            to_test.send(vec![("resume".into(), debug::with(|d| d.resume == Some(Step::Over)) as u32)]).unwrap();
        });
        let mut hello = false;
        for _ in 0..500 {
            for e in ed.poll() {
                hello |= e == Event::Hello("Test Game".into());
            }
            if ed.paused.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(hello);
        assert_eq!(from_game.recv().unwrap(), vec![("main.rail".to_string(), 4)]);
        assert_eq!(ed.paused.as_ref().map(|p| p.line), Some(4));
        ed.step(Step::Over);
        to_game.send(()).unwrap();
        assert_eq!(from_game.recv().unwrap(), vec![("resume".to_string(), 1)]);
        game.join().unwrap();
        // The game went away.
        for _ in 0..500 {
            ed.poll();
            if ed.game.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(ed.game.is_none());
    }
}

mod commands;
mod input;
mod ui;
mod view;

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use uuid::Uuid;

use crate::claude::{self, Saved};
use crate::config::{Config, Notify, Restore};
use crate::frame::Frame;
use crate::layout::Divider;
use crate::process;
use crate::proto::{self, Attach, Bye, Request, SpaceInfo, Target, ToClient, ToServer};
use crate::session::{Effect, Kind, Live, Session, Sid, Spawn, Status, now};
use crate::space::{Space, Store, Tab};
use view::{ListKind, Overlay, View, inner, pane_rects};

const FRAME: Duration = Duration::from_millis(12);
const BEAT: Duration = Duration::from_millis(120);
const POLL: Duration = Duration::from_millis(400);
const START_GAP: Duration = Duration::from_millis(250);
const SAVE_DELAY: Duration = Duration::from_millis(300);
const SAVE_AGAIN: Duration = Duration::from_secs(20);
const KILL_AFTER: Duration = Duration::from_secs(4);
const HANDOVER: Duration = Duration::from_secs(5);
const QUIET_START: Duration = Duration::from_secs(8);
const LEAVE_WAIT: Duration = Duration::from_millis(2500);
const LINGER: Duration = Duration::from_secs(10);

pub enum Msg {
    Accepted(UnixStream),
    From(u64, ToServer),
    Gone(u64),
    Sent(u64),
    Output(Sid, Uuid, Vec<u8>),
    /// A session's process, which run of it, its process id and exit code.
    Exited(Sid, Uuid, u32, u32),
    Toast(u64, String),
    /// Saved conversations for a client, and whether these are all of them.
    Saved(u64, Vec<Saved>, bool),
    Signal,
}

enum Drag {
    Divider(Divider),
    Tab(usize),
    Session(Sid),
    Select(Sid, ratatui::layout::Rect),
    /// The program under the pointer follows the drag itself.
    Program(Sid, ratatui::layout::Rect),
}

struct Client {
    pid: Option<u32>,
    /// The chat whose terminal the client runs in.
    from_chat: Option<String>,
    out: Sender<Vec<u8>>,
    unsent: Arc<AtomicUsize>,
    view: Option<View>,
    drawn: Option<Frame>,
    dirty: bool,
    /// Escape codes to send with the next frame.
    extra: Vec<u8>,
    bell: bool,
    /// Text to put on the clipboard with the next frame.
    copy: Option<String>,
    focused: bool,
    last_input: Instant,
    takes_back: bool,
    /// The conversation this client brought in, which its terminal no longer shows.
    adopted: Option<String>,
    truecolor: bool,
    notify_code: u16,
    drag: Option<Drag>,
    click: (Instant, u16, u16, u8),
    /// Leave once the focused session has finished its command, or at this time.
    leave_by: Option<Instant>,
    /// The session to end before this client goes, and its conversation.
    leaving: Option<(Sid, String)>,
}

impl Client {
    fn send(&self, msg: &ToClient) {
        let mut bytes = Vec::new();
        if proto::send(&mut bytes, msg).is_ok() {
            self.unsent.fetch_add(1, Ordering::Relaxed);
            let _ = self.out.send(bytes);
        }
    }
}

struct Queued {
    sid: Sid,
    /// Until when to wait for another process to let go of the conversation.
    until: Instant,
}

pub struct Server {
    config: Config,
    store: Store,
    spaces: Vec<Space>,
    was_running: HashMap<Sid, ()>,
    clients: HashMap<u64, Client>,
    next_client: u64,
    env: HashMap<String, String>,
    tx: SyncSender<Msg>,
    rx: Receiver<Msg>,
    queue: VecDeque<Queued>,
    next_start: Instant,
    next_poll: Instant,
    next_beat: Instant,
    last_draw: Instant,
    beat: usize,
    save_at: Option<Instant>,
    /// Processes asked to end, and when to stop waiting for them.
    ending: Vec<(u32, Instant)>,
    /// Which session a Claude process started inside a shell belongs to.
    owners: HashMap<u32, Option<Sid>>,
    layout_changed: bool,
    shutdown: Option<Instant>,
    /// What to tell the clients once everything has stopped.
    farewell: String,
    /// Saved spaces that could not be read, for the next client to see.
    problems: Vec<String>,
    idle_since: Option<Instant>,
}

pub fn run() -> Result<()> {
    close_inherited();
    let path = crate::paths::socket()?;
    let state = crate::paths::state();
    std::fs::create_dir_all(&state)?;
    let lock = std::fs::File::create(state.join("lock"))?;
    let limit = Instant::now() + KILL_AFTER * 2;
    while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        // Another server is either running or on its way out.
        if UnixStream::connect(&path).is_ok() || Instant::now() > limit {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).context("cannot open the Couplet socket")?;

    let (tx, rx) = sync_channel(256);
    let accepted = tx.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if accepted.send(Msg::Accepted(stream)).is_err() {
                break;
            }
        }
    });
    let signals = tx.clone();
    std::thread::spawn(move || {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        if let Ok(mut set) = signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]) {
            for _ in set.forever() {
                let _ = signals.send(Msg::Signal);
            }
        }
    });

    let config = Config::load().unwrap_or_else(|e| {
        eprintln!("{e}");
        Config::parse("").expect("the defaults are valid")
    });
    let mut server = Server::new(config, Store::new(state.join("spaces")), tx, rx);
    server.serve();
    let _ = std::fs::remove_file(path);
    drop(lock);
    Ok(())
}

/// Drops files the starting process left open, so the server does not hold
/// its pipes or terminal.
fn close_inherited() {
    let max = match unsafe { libc::sysconf(libc::_SC_OPEN_MAX) } {
        n @ 1..=65536 => n as i32,
        _ => 65536,
    };
    for fd in 3..max {
        unsafe { libc::close(fd) };
    }
}

impl Server {
    fn new(config: Config, store: Store, tx: SyncSender<Msg>, rx: Receiver<Msg>) -> Self {
        let mut spaces = Vec::new();
        let mut was_running = HashMap::new();
        let (saved, problems) = store.load();
        for (space, running) in saved {
            was_running.extend(running.into_iter().map(|id| (id, ())));
            spaces.push(space);
        }
        let now = Instant::now();
        Self {
            config,
            store,
            spaces,
            was_running,
            clients: HashMap::new(),
            next_client: 1,
            env: HashMap::new(),
            tx,
            rx,
            queue: VecDeque::new(),
            next_start: now,
            next_poll: now,
            next_beat: now,
            last_draw: now,
            beat: 0,
            save_at: None,
            ending: Vec::new(),
            owners: HashMap::new(),
            layout_changed: false,
            shutdown: None,
            farewell: String::new(),
            problems,
            idle_since: Some(now),
        }
    }

    fn serve(&mut self) {
        loop {
            let wait = self.deadline().saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(wait) {
                Ok(msg) => {
                    self.handle(msg);
                    let start = Instant::now();
                    while start.elapsed() < FRAME {
                        match self.rx.try_recv() {
                            Ok(msg) => self.handle(msg),
                            Err(_) => break,
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if self.tick() {
                return self.say_goodbye();
            }
        }
    }

    /// Tells the clients that the server ends, and waits until they have it.
    fn say_goodbye(&mut self) {
        for c in self.clients.values().filter(|c| c.view.is_some()) {
            c.send(&ToClient::Bye(Bye {
                message: Some(self.farewell.clone()),
                take_back: c.adopted.clone(),
                running: 0,
            }));
        }
        let limit = Instant::now() + Duration::from_millis(500);
        while Instant::now() < limit
            && self
                .clients
                .values()
                .any(|c| c.unsent.load(Ordering::Relaxed) > 0)
        {
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(msg @ (Msg::Sent(_) | Msg::Gone(_))) => self.handle(msg),
                Err(RecvTimeoutError::Disconnected) => return,
                _ => {}
            }
        }
    }

    fn deadline(&self) -> Instant {
        let now = Instant::now();
        let mut next = now + Duration::from_secs(5);
        if let Some(limit) = self.shutdown {
            return self
                .ending
                .iter()
                .map(|(_, t)| *t)
                .fold(limit, Instant::min);
        }
        let mut at = |t: Instant| next = next.min(t);
        if self.clients.values().any(|c| c.dirty && c.can_draw()) {
            at(self.last_draw + FRAME);
        }
        if self.watches() {
            at(self.next_poll);
        }
        if !self.queue.is_empty() {
            at(self.next_start);
        }
        if self.beating() {
            at(self.next_beat);
        }
        if let Some(t) = self.save_at {
            at(t);
        }
        for (_, t) in &self.ending {
            at(*t);
        }
        if let Some(t) = self.idle_since {
            at(t + LINGER);
        }
        for view in self.clients.values().filter_map(|c| c.view.as_ref()) {
            if let Some((_, t)) = &view.toast {
                at(*t);
            }
            for t in [view.prefix_until, view.menu_at].into_iter().flatten() {
                at(t);
            }
        }
        for live in self
            .spaces
            .iter()
            .flat_map(|s| &s.sessions)
            .filter_map(|s| s.live.as_ref())
        {
            if let Some(t) = live.sync_deadline() {
                at(t);
            }
        }
        next
    }

    /// Whether the Claude processes on this machine matter to a session here.
    fn watches(&self) -> bool {
        self.any_live() || self.sessions().any(|s| s.status == Status::Elsewhere)
    }

    fn any_live(&self) -> bool {
        self.sessions().any(|s| s.live.is_some())
    }

    fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.spaces.iter().flat_map(|s| &s.sessions)
    }

    fn session(&self, id: Sid) -> Option<&Session> {
        self.sessions().find(|s| s.id == id)
    }

    fn session_mut(&mut self, id: Sid) -> Option<&mut Session> {
        self.spaces.iter_mut().find_map(|s| s.session_mut(id))
    }

    /// The session in which a conversation is running.
    fn holder(&self, conversation: &str) -> Option<Sid> {
        self.sessions()
            .filter(|s| s.live.as_ref().is_some_and(|l| l.exited.is_none()))
            .find(|s| s.claude_id.as_deref() == Some(conversation))
            .map(|s| s.id)
    }

    fn known(&self, conversation: &str) -> Option<Sid> {
        self.holder(conversation).or_else(|| {
            self.sessions()
                .find(|s| s.claude_id.as_deref() == Some(conversation))
                .map(|s| s.id)
        })
    }

    fn space_of(&self, id: Sid) -> Option<usize> {
        self.spaces.iter().position(|s| s.session(id).is_some())
    }

    fn space_at(&self, id: Uuid) -> Option<usize> {
        self.spaces.iter().position(|s| s.id == id)
    }

    /// Whether a client's screen has a moving status sign on it.
    fn beating(&self) -> bool {
        self.clients
            .values()
            .filter_map(|c| c.view.as_ref())
            .any(|v| {
                self.space_at(v.space).is_some_and(|i| {
                    self.spaces[i]
                        .sessions
                        .iter()
                        .any(|s| matches!(s.status, Status::Working | Status::Opening))
                })
            })
    }

    fn redraw(&mut self) {
        for c in self.clients.values_mut() {
            c.dirty = true;
        }
    }

    fn touch(&mut self, space: usize) {
        self.spaces[space].unsaved = true;
        self.redraw();
    }

    fn toast(&mut self, cid: u64, text: impl Into<String>) {
        if let Some(c) = self.clients.get_mut(&cid) {
            if let Some(v) = &mut c.view {
                v.toast = Some((text.into(), Instant::now() + Duration::from_secs(4)));
            }
            c.dirty = true;
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Accepted(stream) => self.accept(stream),
            Msg::From(cid, msg) => self.on_message(cid, msg),
            Msg::Gone(cid) => {
                self.end_find(cid);
                self.clients.remove(&cid);
                self.layout_changed = true;
            }
            Msg::Sent(cid) => {
                if let Some(c) = self.clients.get(&cid) {
                    c.unsent.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Msg::Output(sid, run, bytes) => self.output(sid, run, &bytes),
            Msg::Exited(sid, run, pid, code) => self.exited(sid, run, pid, code),
            Msg::Toast(cid, text) => self.toast(cid, text),
            Msg::Saved(cid, saved, all) => self.show_saved(cid, saved, all),
            Msg::Signal => self.stop_all("The Couplet server was asked to stop."),
        }
    }

    fn accept(&mut self, stream: UnixStream) {
        let cid = self.next_client;
        self.next_client += 1;
        let Ok(mut reader) = stream.try_clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            while let Ok(msg) = proto::recv(&mut reader) {
                if tx.send(Msg::From(cid, msg)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Gone(cid));
        });
        let (out, queue) = channel::<Vec<u8>>();
        let tx = self.tx.clone();
        let mut writer = stream;
        std::thread::spawn(move || {
            for bytes in queue {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
                let _ = tx.send(Msg::Sent(cid));
            }
        });
        let now = Instant::now();
        self.clients.insert(
            cid,
            Client {
                out,
                pid: None,
                from_chat: None,
                unsent: Arc::default(),
                view: None,
                drawn: None,
                dirty: false,
                extra: Vec::new(),
                bell: false,
                copy: None,
                focused: true,
                last_input: now,
                takes_back: false,
                adopted: None,
                truecolor: true,
                notify_code: 777,
                drag: None,
                click: (now, 0, 0, 0),
                leave_by: None,
                leaving: None,
            },
        );
    }

    fn on_message(&mut self, cid: u64, msg: ToServer) {
        match msg {
            ToServer::Hello(_) => {
                if let Some(c) = self.clients.get(&cid) {
                    c.send(&ToClient::Hello(proto::VERSION));
                }
            }
            ToServer::Attach(a) => self.attach(cid, *a),
            ToServer::Input(_) if self.shutdown.is_some() => {}
            ToServer::Input(event) => self.input(cid, event),
            ToServer::Ask(request) => {
                let reply = self.answer(request);
                if let Some(c) = self.clients.get(&cid) {
                    c.send(&reply);
                }
            }
        }
    }

    fn answer(&mut self, request: Request) -> ToClient {
        match request {
            Request::List => {
                let mut list: Vec<SpaceInfo> = self.spaces.iter().map(info).collect();
                list.sort_by_key(|s| std::cmp::Reverse(s.last_used));
                ToClient::Spaces(list)
            }
            Request::Stop => {
                let n = self.sessions().filter(|s| s.live.is_some()).count();
                self.stop_all("The Couplet server was stopped.");
                let noun = if n == 1 { "session" } else { "sessions" };
                ToClient::Done(Ok(format!(
                    "Stopped {n} {noun}. `couplet` opens them again."
                )))
            }
            Request::Leave(session) => {
                let sid = Uuid::parse_str(&session).ok();
                let watching: Vec<u64> = self
                    .clients
                    .iter()
                    .filter(|(_, c)| {
                        let space = c.view.as_ref().and_then(|v| self.space_at(v.space));
                        space.is_some_and(|i| sid.is_some_and(|s| self.on_screen(i, s)))
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for cid in watching {
                    if let Some(c) = self.clients.get_mut(&cid) {
                        c.leave_by = Some(Instant::now() + LEAVE_WAIT);
                    }
                }
                ToClient::Done(Ok(String::new()))
            }
            Request::Holds(id) => {
                let held = self.holder(&id).is_some()
                    || self.queue.iter().any(|q| {
                        let s = self.sessions().find(|s| s.id == q.sid);
                        s.is_some_and(|s| s.claude_id.as_ref() == Some(&id))
                    });
                ToClient::Done(Ok(if held { "yes" } else { "no" }.into()))
            }
            Request::Delete(name) => match self.spaces.iter().find(|s| s.name == name) {
                Some(space) => {
                    let id = space.id;
                    self.delete_space(id);
                    ToClient::Done(Ok(format!("Deleted {name}. Its conversations are kept.")))
                }
                None => ToClient::Done(Err(format!("There is no space called {name}."))),
            },
        }
    }

    fn attach(&mut self, cid: u64, a: Attach) {
        if self.shutdown.is_some() {
            if let Some(c) = self.clients.get(&cid) {
                c.send(&ToClient::Bye(Bye {
                    message: Some("The Couplet server is stopping. Try again.".into()),
                    take_back: a.adopt,
                    ..Bye::default()
                }));
            }
            return;
        }
        let problem = match Config::load() {
            Ok(config) => {
                self.config = config;
                None
            }
            Err(e) => Some(e),
        };
        self.env = claude::clean_env(a.env.iter().cloned());
        claude::use_dir(self.env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from));
        let folder = a.cwd.clone();
        let adopted_in = a
            .adopt
            .as_deref()
            .and_then(|id| self.space_of(self.known(id)?))
            .map(|at| self.spaces[at].id);
        let latest = |spaces: &[Space], keep: &dyn Fn(&Space) -> bool| {
            let hit = spaces
                .iter()
                .filter(|s| keep(s))
                .max_by_key(|s| s.last_used);
            hit.map(|s| s.id)
        };
        let found = match &a.target {
            Target::Folder => adopted_in.or_else(|| latest(&self.spaces, &|s| s.root == folder)),
            Target::Recent | Target::Pick => latest(&self.spaces, &|_| true),
            Target::Named(name) => match latest(&self.spaces, &|s| s.name == *name) {
                Some(id) => Some(id),
                None => {
                    if let Some(c) = self.clients.get(&cid) {
                        c.send(&ToClient::Bye(Bye {
                            message: Some(format!("There is no space called {name}.")),
                            take_back: a.adopt,
                            ..Bye::default()
                        }));
                    }
                    return;
                }
            },
            Target::New(_) => None,
        };
        let made = found.is_none();
        let id = found.unwrap_or_else(|| {
            let name = match &a.target {
                Target::New(Some(name)) => name.clone(),
                _ => folder_name(&folder),
            };
            self.add_space(&name, folder.clone())
        });
        let program = |name: &str| a.env.iter().any(|(k, v)| k == "TERM_PROGRAM" && v == name);
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        c.pid = Some(a.pid);
        let chat = a.env.iter().find(|(k, _)| k == "CLAUDE_CODE_SESSION_ID");
        c.from_chat = chat.map(|(_, id)| id.clone());
        c.takes_back = a.takes_back;
        c.adopted = a.adopt.clone();
        c.truecolor = a.truecolor;
        c.notify_code = if program("iTerm.app") { 9 } else { 777 };
        c.last_input = Instant::now();
        let mut view = View::new(a.cols, a.rows, id, a.cwd);
        (view.fg, view.bg) = (a.fg, a.bg);
        c.view = Some(view);
        self.idle_since = None;
        self.open_space(id);
        let adopted = a
            .adopt
            .is_some_and(|conversation| self.adopt(cid, id, conversation, &folder));
        if made && !adopted {
            self.start_new(id, Kind::Claude, folder);
        }
        if matches!(a.target, Target::Pick) {
            self.show_spaces(cid);
        }
        let unread = std::mem::take(&mut self.problems);
        if let Some(problem) = problem.or_else(|| unread.into_iter().next()) {
            self.toast(cid, problem);
        }
        self.layout_changed = true;
        self.redraw();
    }

    fn add_space(&mut self, name: &str, root: PathBuf) -> Uuid {
        let taken = |n: &str| self.spaces.iter().any(|s| s.name == n);
        let mut unique = name.to_string();
        let mut n = 2;
        while taken(&unique) {
            unique = format!("{name}-{n}");
            n += 1;
        }
        let space = Space::new(unique, root);
        let id = space.id;
        self.spaces.push(space);
        id
    }

    /// Makes a space current and starts what was running in it.
    fn open_space(&mut self, id: Uuid) {
        let Some(at) = self.space_at(id) else { return };
        let space = &mut self.spaces[at];
        space.last_used = now();
        space.unsaved = true;
        if !space.opened {
            space.opened = true;
            let shown: Vec<Sid> = space.tab().map_or(Vec::new(), |t| {
                t.panes.values().flatten().copied().collect()
            });
            let mut start = shown.clone();
            if self.config.restore == Restore::All {
                let rest = space
                    .sessions
                    .iter()
                    .map(|s| s.id)
                    .filter(|s| !shown.contains(s))
                    .filter(|s| self.was_running.contains_key(s) || space.place_of(*s).is_some());
                start.extend(rest);
            }
            for sid in start {
                self.enqueue(sid);
            }
        }
        self.start_shown(at);
        self.layout_changed = true;
        self.redraw();
    }

    /// With `restore = "tab"`, starts the sessions of the tab now in view.
    fn start_shown(&mut self, at: usize) {
        if self.config.restore != Restore::Tab {
            return;
        }
        let space = &self.spaces[at];
        let ids: Vec<Sid> = space.tab().map_or(Vec::new(), |t| {
            t.panes
                .values()
                .flatten()
                .filter(|id| self.was_running.contains_key(id))
                .copied()
                .collect()
        });
        for sid in ids {
            self.enqueue(sid);
        }
    }

    fn enqueue(&mut self, sid: Sid) {
        self.was_running.remove(&sid);
        if self.queue.iter().any(|q| q.sid == sid) {
            return;
        }
        if let Some(s) = self.session_mut(sid)
            && s.live.is_none()
        {
            s.set_status(Status::Opening);
            self.queue.push_back(Queued {
                sid,
                until: Instant::now() + HANDOVER,
            });
        }
    }

    /// Starts a session as soon as another process has let go of its conversation.
    fn wait_for(&mut self, sid: Sid) {
        self.queue.retain(|q| q.sid != sid);
        self.queue.push_front(Queued {
            sid,
            until: Instant::now() + HANDOVER,
        });
        self.redraw();
    }

    /// Brings in the conversation a client came from. Returns whether it could.
    fn adopt(&mut self, cid: u64, space: Uuid, conversation: String, cwd: &Path) -> bool {
        let Some(mut at) = self.space_at(space) else {
            return false;
        };
        let Some(transcript) = claude::transcript(&conversation) else {
            self.toast(cid, "This chat is not saved, so it cannot open here");
            return false;
        };
        let sid = self.known(&conversation).unwrap_or_else(|| {
            let mut s = Session::new(Kind::Claude, cwd.to_path_buf());
            s.auto_name = claude::title(&transcript);
            s.claude_id = Some(conversation);
            let id = s.id;
            self.spaces[at].sessions.push(s);
            id
        });
        if let Some(owner) = self.space_of(sid).filter(|owner| *owner != at) {
            at = owner;
            self.switch_space(cid, self.spaces[owner].id);
        }
        self.place(at, sid);
        if let Some(s) = self.session_mut(sid)
            && s.live.is_none()
        {
            s.cwd = cwd.to_path_buf();
            s.set_status(Status::Opening);
            self.wait_for(sid);
        }
        true
    }

    /// Brings a session into view: where it is, in an empty focused pane, or in a new tab.
    fn place(&mut self, at: usize, sid: Sid) {
        let space = &mut self.spaces[at];
        if let Some((tab, pane)) = space.place_of(sid) {
            space.show_tab(tab);
            if let Some(t) = space.tab_mut() {
                if t.focus != pane {
                    t.zoom = false;
                }
                t.focus = pane;
            }
        } else if let Some(t) = space.tab_mut().filter(|t| t.focused().is_none()) {
            t.panes.insert(t.focus, Some(sid));
        } else {
            let next = if space.tabs.is_empty() {
                0
            } else {
                space.active + 1
            };
            space.tabs.insert(next, Tab::new(Some(sid)));
            space.active = next;
        }
        self.layout_changed = true;
        self.touch(at);
    }

    fn start_new(&mut self, space: Uuid, kind: Kind, cwd: PathBuf) -> Option<Sid> {
        let at = self.space_at(space)?;
        let session = Session::new(kind, cwd);
        let sid = session.id;
        self.spaces[at].sessions.push(session);
        self.place(at, sid);
        self.start(sid);
        Some(sid)
    }

    fn pane_size(&self, sid: Sid) -> (u16, u16) {
        let fallback = (100, 30);
        let Some(at) = self.space_of(sid) else {
            return fallback;
        };
        let space = &self.spaces[at];
        let Some(view) = self.leader(space.id) else {
            return fallback;
        };
        let body = view.areas().body;
        let rect = space.place_of(sid).and_then(|(tab, pane)| {
            pane_rects(&space.tabs[tab], body)
                .into_iter()
                .find(|(p, _)| *p == pane)
        });
        let area = inner(rect.map_or(body, |(_, r)| r), body);
        (area.width, area.height)
    }

    /// The client whose size a space takes: the one last used.
    fn leader(&self, space: Uuid) -> Option<&View> {
        self.clients
            .values()
            .filter(|c| c.view.as_ref().is_some_and(|v| v.space == space))
            .max_by_key(|c| c.last_input)
            .and_then(|c| c.view.as_ref())
    }

    /// Starts a session's process, unless another Claude process has the conversation.
    fn start(&mut self, sid: Sid) {
        let size = self.pane_size(sid);
        let Some(at) = self.space_of(sid) else { return };
        let root = self.spaces[at].root.clone();
        let (claude_argv, shell) = (self.config.claude.clone(), self.shell());
        let id = self.sessions().find(|s| s.id == sid);
        let id = id.and_then(|s| s.claude_id.clone());
        let taken = id.is_some_and(|id| self.holder(&id).is_some_and(|other| other != sid));
        let Some(s) = self.spaces[at].session_mut(sid) else {
            return;
        };
        if s.live.as_ref().is_some_and(|l| l.exited.is_none()) {
            return;
        }
        s.live = None;
        s.stopping = false;
        s.waiting_for = None;
        let argv = match s.kind {
            Kind::Shell => {
                s.claude_id = None;
                vec![shell]
            }
            Kind::Claude => {
                let mut argv = claude_argv;
                let id = s
                    .claude_id
                    .get_or_insert_with(|| Uuid::new_v4().to_string())
                    .clone();
                if taken || claude::running().iter().any(|r| r.session_id == id) {
                    s.set_status(Status::Elsewhere);
                    self.touch(at);
                    return;
                }
                if claude::transcript(&id).is_some() {
                    (s.fork_of, s.worktree) = (None, None);
                    argv.extend(["--resume".into(), id]);
                } else {
                    // Nothing was said yet, or it was said under another Claude folder.
                    // The id stays, so the conversation can still be found there.
                    if let Some(from) = s.fork_of.clone() {
                        argv.extend(["--resume".into(), from, "--fork-session".into()]);
                    }
                    if let Some(name) = s.worktree.clone() {
                        argv.push(match name.as_str() {
                            "" => "--worktree".into(),
                            _ => format!("--worktree={name}"),
                        });
                    }
                    argv.extend(["--session-id".into(), id]);
                }
                argv
            }
        };
        if !s.cwd.is_dir() {
            s.cwd = if root.is_dir() {
                root
            } else {
                crate::paths::home()
            };
        }
        let program = argv[0].clone();
        let spec = Spawn {
            argv,
            cwd: &s.cwd,
            env: &self.env,
            size,
            scrollback: self.config.scrollback,
        };
        match Live::spawn(sid, spec, &self.tx) {
            Ok(live) => {
                s.live = Some(live);
                s.set_status(match s.kind {
                    Kind::Claude => Status::Opening,
                    Kind::Shell => Status::Running,
                });
                self.next_poll = self.next_poll.min(Instant::now() + POLL / 4);
            }
            Err(e) => {
                eprintln!("cannot start {program}: {e:#}");
                s.set_status(Status::Failed(127));
                let text = format!("Cannot start {program}: {e}");
                for cid in self.clients.keys().copied().collect::<Vec<_>>() {
                    self.toast(cid, text.clone());
                }
            }
        }
        self.layout_changed = true;
        self.touch(at);
    }

    fn shell(&self) -> String {
        let own = self.config.shell.clone();
        own.or_else(|| self.env.get("SHELL").cloned())
            .unwrap_or_else(|| "/bin/sh".into())
    }

    fn output(&mut self, sid: Sid, run: Uuid, bytes: &[u8]) {
        let Some(at) = self.space_of(sid) else { return };
        let space_id = self.spaces[at].id;
        let (fg, bg) = self.leader(space_id).map_or((None, None), |v| (v.fg, v.bg));
        let visible = self.on_screen(at, sid);
        let Some(live) = self.spaces[at]
            .session_mut(sid)
            .and_then(|s| s.live.as_mut())
        else {
            return;
        };
        if live.run != run {
            return;
        }
        let effects = live.feed(bytes, fg, bg);
        for c in self.clients.values_mut() {
            if !c.view.as_ref().is_some_and(|v| v.space == space_id) || !visible {
                continue;
            }
            c.dirty = true;
            for effect in &effects {
                match effect {
                    Effect::Copy(text) => c.copy = Some(text.clone()),
                    Effect::Bell => c.bell = true,
                }
            }
        }
    }

    fn on_screen(&self, at: usize, sid: Sid) -> bool {
        let Some(tab) = self.spaces[at].tab() else {
            return false;
        };
        match tab.pane_of(sid) {
            Some(pane) => !tab.zoom || tab.focus == pane,
            None => false,
        }
    }

    /// Whether a person has this session in front of them.
    fn watched(&self, at: usize, sid: Sid) -> bool {
        let id = self.spaces[at].id;
        let looking = |c: &Client| c.focused && c.view.as_ref().is_some_and(|v| v.space == id);
        self.clients.values().any(looking) && self.on_screen(at, sid)
    }

    fn exited(&mut self, sid: Sid, run: Uuid, pid: u32, code: u32) {
        self.ending.retain(|(p, _)| *p != pid);
        let Some(at) = self.space_of(sid) else { return };
        let Some(s) = self.spaces[at].session_mut(sid) else {
            return;
        };
        let Some(live) = s.live.as_mut().filter(|l| l.run == run) else {
            return;
        };
        live.exited = Some(code);
        let ran = live.started.elapsed();
        let asked = s.stopping;
        s.stopping = false;
        s.waiting_for = None;
        if self.shutdown.is_some() {
            s.live = None;
            return;
        }
        let kept = s.kind == Kind::Claude
            && s.claude_id
                .as_deref()
                .is_some_and(|id| claude::transcript(id).is_some());

        let leaver = self
            .clients
            .iter()
            .find(|(_, c)| c.leaving.as_ref().is_some_and(|(id, _)| *id == sid))
            .map(|(id, _)| *id);
        if let Some(cid) = leaver {
            s.live = None;
            s.set_status(Status::Stopped);
            self.touch(at);
            let taken = self.clients.get_mut(&cid).and_then(|c| c.leaving.take());
            self.bye(cid, taken.map(|(_, id)| id));
            return;
        }

        let broken =
            code != 0 && !asked && (s.kind == Kind::Claude || ran < Duration::from_secs(1));
        if broken {
            s.set_status(Status::Failed(code));
        } else if kept {
            s.live = None;
            s.set_status(Status::Stopped);
            self.spaces[at].close_pane_of(sid);
        } else {
            self.spaces[at].close_pane_of(sid);
            self.spaces[at].sessions.retain(|s| s.id != sid);
        }
        self.layout_changed = true;
        self.touch(at);
    }

    /// Reads what the Claude processes say about themselves.
    fn poll(&mut self) {
        let mut running = claude::running();
        running.sort_by_key(|r| r.started_at);
        let mut parents = None;
        let mut found: HashMap<Sid, usize> = HashMap::new();
        let direct: HashMap<u32, Sid> = self
            .sessions()
            .filter_map(|s| Some((s.live.as_ref().filter(|l| l.exited.is_none())?.pid, s.id)))
            .collect();
        self.owners
            .retain(|pid, _| running.iter().any(|r| r.pid == *pid));
        for (i, r) in running.iter().enumerate() {
            let owner = direct.get(&r.pid).copied().or_else(|| {
                let cached = self.owners.get(&r.pid).copied();
                cached.unwrap_or_else(|| {
                    let parents = parents.get_or_insert_with(process::parents);
                    let hit = direct
                        .iter()
                        .find(|(pid, _)| process::descends_from(parents, r.pid, **pid))
                        .map(|(_, sid)| *sid);
                    self.owners.insert(r.pid, hit);
                    hit
                })
            });
            // Claude can start further Claude processes. The pane shows its own, or the first.
            if direct.contains_key(&r.pid) {
                found.extend(owner.map(|sid| (sid, i)));
            } else if let Some(sid) = owner {
                found.entry(sid).or_insert(i);
            }
        }

        let mut news = Vec::new();
        for at in 0..self.spaces.len() {
            let branch = crate::git::branch(&self.spaces[at].root);
            if self.spaces[at].branch != branch {
                self.spaces[at].branch = branch;
                self.redraw();
            }
            for i in 0..self.spaces[at].sessions.len() {
                let sid = self.spaces[at].sessions[i].id;
                let watched = self.watched(at, sid);
                let s = &mut self.spaces[at].sessions[i];
                let Some(live) = s.live.as_ref().filter(|l| l.exited.is_none()) else {
                    let id = s.claude_id.as_ref();
                    if s.status == Status::Elsewhere
                        && !running.iter().any(|r| Some(&r.session_id) == id)
                    {
                        s.set_status(Status::Stopped);
                        self.touch(at);
                    }
                    continue;
                };
                let entry = found
                    .get(&sid)
                    .map(|i| &running[*i])
                    // A leftover file of an earlier process with the same number.
                    .filter(|r| r.started_at / 1000 + 5 >= live.started_at);
                let branch = crate::git::branch(&s.cwd);
                let mut changed = s.branch != branch;
                s.branch = branch;
                let before = s.status;
                match entry {
                    Some(r) => {
                        if s.claude_id.as_ref() != Some(&r.session_id) {
                            s.claude_id = Some(r.session_id.clone());
                            changed = true;
                        }
                        if r.title().is_some_and(|t| s.auto_name.as_ref() != Some(t)) {
                            s.auto_name = r.title().cloned();
                            changed = true;
                        }
                        if s.kind == Kind::Claude && s.cwd != r.cwd && r.cwd.is_dir() {
                            s.cwd = r.cwd.clone();
                            s.worktree = None;
                            changed = true;
                        }
                        changed |= s.waiting_for != r.waiting_for;
                        s.waiting_for = r.waiting_for.clone();
                        let status = match r.status.as_deref() {
                            Some("busy") => Status::Working,
                            Some("waiting") => Status::NeedsYou,
                            Some("idle") if before == Status::Working && !watched => Status::Done,
                            Some("idle") if before == Status::Done && !watched => Status::Done,
                            Some("idle") => Status::Idle,
                            _ => before,
                        };
                        changed |= s.set_status(status);
                    }
                    None if s.kind == Kind::Shell => {
                        s.claude_id = None;
                        let front = live.foreground().and_then(process::name);
                        if front.is_some() && s.auto_name != front {
                            s.auto_name = front;
                            changed = true;
                        }
                        if let Some(cwd) = process::cwd(live.pid).filter(|c| *c != s.cwd) {
                            s.cwd = cwd;
                            changed = true;
                        }
                        changed |= s.set_status(Status::Running);
                    }
                    // At a question before the session proper, or a Claude that keeps no record.
                    None if before == Status::Opening && live.started.elapsed() > QUIET_START => {
                        changed |= s.set_status(Status::Idle);
                    }
                    None => {}
                }
                if s.status != before && !watched {
                    match s.status {
                        Status::NeedsYou => news.push((at, s.title().to_string(), "needs input")),
                        Status::Done => news.push((at, s.title().to_string(), "is done")),
                        _ => {}
                    }
                }
                if changed {
                    self.touch(at);
                }
            }
        }
        for (at, title, what) in news {
            self.announce(at, &title, what);
        }
        let now = Instant::now();
        let ready: Vec<u64> = self
            .clients
            .iter()
            .filter(|(cid, c)| {
                c.leave_by.is_some_and(|t| {
                    now >= t || !c.takes_back || self.to_take_back(**cid).is_some()
                })
            })
            .map(|(cid, _)| *cid)
            .collect();
        for cid in ready {
            self.leave(cid);
        }
    }

    fn announce(&mut self, at: usize, title: &str, what: &str) {
        let name = self.spaces[at].name.clone();
        let latest = self
            .clients
            .iter()
            .filter(|(_, c)| c.view.is_some())
            .max_by_key(|(_, c)| c.last_input)
            .map(|(id, _)| *id);
        let Some(cid) = latest else { return };
        self.toast(cid, format!("{title} {what}"));
        let clean = |t: &str| -> String {
            t.chars()
                .map(|c| if c.is_control() || c == ';' { ' ' } else { c })
                .collect()
        };
        let (title, name) = (clean(title), clean(&name));
        if let Some(c) = self.clients.get_mut(&cid).filter(|c| c.extra.len() < 4096) {
            let code = match (self.config.notify, c.notify_code) {
                (Notify::Off, _) => return,
                (Notify::Bell, _) => "\x07".to_string(),
                (Notify::Desktop, 9) => format!("\x1b]9;{title} {what} ({name})\x1b\\"),
                (Notify::Desktop, _) => {
                    format!("\x1b]777;notify;Couplet {name};{title} {what}\x1b\\")
                }
            };
            c.extra.extend(code.into_bytes());
        }
    }

    /// Runs what is due. Returns true when the server should end.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        self.kill_overdue(now);
        if let Some(limit) = self.shutdown {
            return now >= limit || !self.any_live();
        }
        if now >= self.next_poll && self.watches() {
            self.poll();
            self.stop_unused();
            self.next_poll = now + POLL;
        }
        if now >= self.next_start && !self.queue.is_empty() {
            self.start_next(now);
        }
        for at in 0..self.spaces.len() {
            for i in 0..self.spaces[at].sessions.len() {
                let sid = self.spaces[at].sessions[i].id;
                let watched = self.watched(at, sid);
                let s = &mut self.spaces[at].sessions[i];
                if watched && s.status == Status::Done {
                    s.status = Status::Idle;
                    self.redraw();
                }
                let s = &mut self.spaces[at].sessions[i];
                if let Some(live) = &mut s.live
                    && live.sync_deadline().is_some_and(|t| now >= t)
                {
                    live.end_sync();
                    self.redraw();
                }
            }
        }
        for c in self.clients.values_mut() {
            let Some(v) = &mut c.view else { continue };
            if v.toast.as_ref().is_some_and(|(_, t)| now >= *t) {
                v.toast = None;
                c.dirty = true;
            }
            if v.prefix_until.is_some_and(|t| now >= t) {
                v.set_prefix(false);
                c.dirty = true;
            }
            if v.menu_at.is_some_and(|t| now >= t) {
                v.menu_at = None;
                v.menu = true;
                c.dirty = true;
            }
        }
        if now >= self.next_beat {
            self.next_beat = now + BEAT;
            if self.beating() {
                self.beat = self.beat.wrapping_add(1);
                self.redraw();
            }
        }
        if std::mem::take(&mut self.layout_changed) {
            for at in 0..self.spaces.len() {
                if self.leader(self.spaces[at].id).is_some() {
                    self.start_shown(at);
                }
            }
            self.fit();
        }
        self.update_focus();
        self.save(now);
        if now >= self.last_draw + FRAME {
            self.draw(now);
        }
        if self.clients.is_empty() && !self.any_live() && self.queue.is_empty() {
            let since = *self.idle_since.get_or_insert(now);
            return now >= since + LINGER && self.save_at.is_none();
        }
        self.idle_since = None;
        false
    }

    fn start_next(&mut self, now: Instant) {
        self.next_start = now + START_GAP;
        let Some(q) = self.queue.pop_front() else {
            return;
        };
        let session = self.sessions().find(|s| s.id == q.sid);
        let id = session.and_then(|s| s.claude_id.clone());
        let held = now < q.until
            && id.is_some_and(|id| claude::running().iter().any(|r| r.session_id == id));
        if held {
            self.next_start = now + START_GAP / 3;
            self.queue.push_back(q);
        } else {
            self.start(q.sid);
        }
    }

    fn kill_overdue(&mut self, now: Instant) {
        self.ending.retain(|(pid, limit)| {
            if now >= *limit {
                process::signal_group(*pid, libc::SIGKILL);
            }
            now < *limit
        });
    }

    fn end_session(&mut self, sid: Sid) {
        self.queue.retain(|q| q.sid != sid);
        self.was_running.remove(&sid);
        if let Some(s) = self.session_mut(sid) {
            if let Some(pid) = s.stop() {
                self.ending.push((pid, Instant::now() + KILL_AFTER));
            } else if s.status == Status::Opening && s.live.is_none() {
                s.set_status(Status::Stopped);
            }
        }
    }

    /// Ends idle sessions that have been in no pane for a while.
    fn stop_unused(&mut self) {
        let limit = self.config.idle_stop_minutes * 60;
        if limit == 0 {
            return;
        }
        let unused: Vec<Sid> = self
            .spaces
            .iter()
            .flat_map(|space| {
                space.sessions.iter().filter(move |s| {
                    matches!(s.status, Status::Idle | Status::Done)
                        && !s.stopping
                        && space.place_of(s.id).is_none()
                        && now().saturating_sub(s.since) >= limit
                })
            })
            .map(|s| s.id)
            .collect();
        for sid in unused {
            self.end_session(sid);
        }
    }

    /// Gives every program the size of its pane.
    fn fit(&mut self) {
        for at in 0..self.spaces.len() {
            let Some(body) = self.leader(self.spaces[at].id).map(|v| v.areas().body) else {
                continue;
            };
            let mut sizes = Vec::new();
            for tab in &self.spaces[at].tabs {
                for (pane, r) in pane_rects(tab, body) {
                    if let Some(sid) = tab.panes.get(&pane).copied().flatten() {
                        sizes.push((sid, inner(r, body)));
                    }
                }
            }
            for (sid, r) in sizes {
                if let Some(live) = self.spaces[at]
                    .session_mut(sid)
                    .and_then(|s| s.live.as_mut())
                {
                    live.resize((r.width, r.height));
                }
            }
        }
        self.redraw();
    }

    fn update_focus(&mut self) {
        let mut focused = Vec::new();
        for c in self.clients.values().filter(|c| c.focused) {
            let Some(v) = c
                .view
                .as_ref()
                .filter(|v| !v.side_focus && v.overlay.is_none())
            else {
                continue;
            };
            if let Some(at) = self.space_at(v.space) {
                focused.extend(self.spaces[at].focused());
            }
        }
        for s in self.spaces.iter_mut().flat_map(|s| &mut s.sessions) {
            if let Some(live) = &mut s.live {
                live.set_focused(focused.contains(&s.id));
            }
        }
    }

    fn save(&mut self, now: Instant) {
        if self.save_at.is_none() {
            if self.spaces.iter().any(|s| s.unsaved) {
                self.save_at = Some(now + SAVE_DELAY);
            }
            return;
        }
        if self.save_at.is_some_and(|t| now >= t) {
            self.save_now();
        }
    }

    fn save_now(&mut self) {
        self.save_at = None;
        let mut failed = None;
        for space in self.spaces.iter_mut().filter(|s| s.unsaved) {
            let waits = |id: &Sid| self.was_running.contains_key(id);
            match self.store.save(space, &waits) {
                Ok(()) => space.unsaved = false,
                Err(e) => failed = Some(format!("Cannot save {}: {e}", space.name)),
            }
        }
        if let Some(text) = failed {
            eprintln!("{text}");
            self.save_at = Some(Instant::now() + SAVE_AGAIN);
            for cid in self.clients.keys().copied().collect::<Vec<_>>() {
                self.toast(cid, text.clone());
            }
        }
    }

    fn draw(&mut self, now: Instant) {
        let clock = crate::session::now();
        let waiting = self
            .sessions()
            .filter(|s| s.status == Status::NeedsYou)
            .count();
        self.end_stray_finds();
        for c in self.clients.values_mut() {
            if !c.dirty || !c.can_draw() {
                continue;
            }
            let Some(v) = &mut c.view else { continue };
            let Some(space) = self.spaces.iter().find(|s| s.id == v.space) else {
                continue;
            };
            let scene = ui::Scene {
                space,
                waiting,
                config: &self.config,
                now: clock,
                beat: self.beat,
            };
            let frame = ui::draw(&scene, v);
            let mut bytes = frame.diff(c.drawn.as_ref(), c.truecolor);
            bytes.append(&mut c.extra);
            if let Some(text) = c.copy.take() {
                bytes.extend(copy_code(&text));
            }
            if std::mem::take(&mut c.bell) {
                bytes.push(7);
            }
            c.drawn = Some(frame);
            c.dirty = false;
            if !bytes.is_empty() {
                c.send(&ToClient::Output(bytes));
            }
            self.last_draw = now;
        }
    }

    fn leave(&mut self, cid: u64) {
        if self.clients.get(&cid).is_none_or(|c| c.leaving.is_some()) {
            return;
        }
        if let Some((sid, id)) = self.to_take_back(cid) {
            if let Some(c) = self.clients.get_mut(&cid) {
                c.leaving = Some((sid, id));
            }
            self.end_session(sid);
            return;
        }
        let unused = self.unused_adopted(cid);
        self.bye(cid, unused);
    }

    /// The conversation a client brought in, when it is not running here after all.
    fn unused_adopted(&mut self, cid: u64) -> Option<String> {
        let id = self.clients.get(&cid)?.adopted.clone()?;
        if self.holder(&id).is_some() {
            return None;
        }
        // It may still be waiting for its turn to start.
        if let Some(sid) = self.known(&id) {
            self.end_session(sid);
        }
        Some(id)
    }

    /// Lets clients go that wait for one of these sessions to end.
    fn release(&mut self, ended: &[Sid]) {
        let waiting: Vec<(u64, String)> = self
            .clients
            .iter()
            .filter_map(|(cid, c)| Some((*cid, c.leaving.as_ref()?)))
            .filter(|(_, (sid, _))| ended.contains(sid))
            .map(|(cid, (_, id))| (cid, id.clone()))
            .collect();
        for (cid, id) in waiting {
            self.bye(cid, Some(id));
        }
    }

    /// The focused conversation, when the terminal the client came from can go on with it.
    fn to_take_back(&self, cid: u64) -> Option<(Sid, String)> {
        let c = self.clients.get(&cid).filter(|c| c.takes_back)?;
        let v = c.view.as_ref()?;
        let space = &self.spaces[self.space_at(v.space)?];
        let s = space.session(space.focused()?)?;
        let quiet = matches!(s.status, Status::Idle | Status::Done);
        let id = s.claude_id.clone()?;
        let fits = s.kind == Kind::Claude && quiet && s.cwd == v.cwd && !s.stopping;
        (fits && claude::transcript(&id).is_some()).then_some((s.id, id))
    }

    fn bye(&mut self, cid: u64, take_back: Option<String>) {
        self.end_find(cid);
        let running = self
            .sessions()
            .filter(|s| s.live.as_ref().is_some_and(|l| l.exited.is_none()))
            .count();
        if let Some(mut c) = self.clients.remove(&cid) {
            c.view = None;
            c.send(&ToClient::Bye(Bye {
                message: None,
                take_back,
                running,
            }));
        }
        self.layout_changed = true;
    }

    fn stop_all(&mut self, why: &str) {
        if self.shutdown.is_some() {
            return;
        }
        for space in &mut self.spaces {
            space.unsaved = true;
        }
        self.save_now();
        self.queue.clear();
        if let Ok(path) = crate::paths::socket() {
            let _ = std::fs::remove_file(path);
        }
        let ids: Vec<Sid> = self.sessions().map(|s| s.id).collect();
        for sid in ids {
            self.end_session(sid);
        }
        let now = Instant::now();
        self.shutdown = Some(now + KILL_AFTER + Duration::from_secs(1));
        self.farewell = why.into();
        for cid in self.clients.keys().copied().collect::<Vec<_>>() {
            self.toast(cid, "Stopping");
        }
        self.draw(now);
    }

    fn delete_space(&mut self, id: Uuid) {
        let Some(at) = self.space_at(id) else { return };
        let ids: Vec<Sid> = self.spaces[at].sessions.iter().map(|s| s.id).collect();
        for sid in &ids {
            self.end_session(*sid);
        }
        self.spaces.remove(at);
        self.release(&ids);
        if let Err(e) = self.store.remove(id) {
            eprintln!("cannot remove a space: {e}");
        }
        let viewers: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, c)| c.view.as_ref().is_some_and(|v| v.space == id))
            .map(|(cid, _)| *cid)
            .collect();
        for cid in viewers {
            let next = self.spaces.iter().max_by_key(|s| s.last_used).map(|s| s.id);
            match next {
                Some(next) => self.switch_space(cid, next),
                None => self.bye(cid, None),
            }
        }
        self.redraw();
    }

    fn switch_space(&mut self, cid: u64, id: Uuid) {
        if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
            if v.space == id {
                return;
            }
            v.space = id;
            v.search_side(String::clear);
            v.side_scroll = 0;
            v.side_focus = false;
            v.tab_seen = usize::MAX;
            v.tab_scroll = 0;
        }
        self.open_space(id);
    }

    fn show_saved(&mut self, cid: u64, saved: Vec<Saved>, all: bool) {
        let clock = now();
        let running = claude::running();
        let here = self.clients.get(&cid).and_then(|c| c.view.as_ref());
        let here = here.and_then(|v| self.space_at(v.space));
        let row = |saved: Saved| {
            let sid = self.known(&saved.id);
            let space = sid.and_then(|sid| self.space_of(sid));
            let name = |at: usize| match here == Some(at) {
                true => "this space",
                false => self.spaces[at].name.as_str(),
            };
            let place = if self.holder(&saved.id).is_some() {
                space.map(|at| format!("open in {}", name(at)))
            } else if let Some(r) = running.iter().find(|r| r.session_id == saved.id) {
                Some(match r.in_background() {
                    true => "running in the background".into(),
                    false => "open in another terminal".into(),
                })
            } else {
                space.map(|at| format!("in {}", name(at)))
            };
            let age = ui::age(clock.saturating_sub(saved.modified));
            let dot = format!(" {} ", crate::glyphs::MIDDOT);
            let known = space.and_then(|at| self.spaces[at].session(sid?));
            view::Row {
                group: saved
                    .folder
                    .as_deref()
                    .map_or(String::new(), crate::paths::tilde),
                key: String::new(),
                label: known.map_or(saved.title.as_str(), |s| s.title()).into(),
                note: place
                    .into_iter()
                    .chain([age])
                    .collect::<Vec<_>>()
                    .join(&dot),
                cmd: view::Cmd::OpenSaved(vec![saved]),
            }
        };
        let rows = saved.into_iter().map(row).collect();
        let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) else {
            return;
        };
        if let Some(Overlay::List(list)) = &mut v.overlay
            && list.kind == ListKind::Saved
        {
            list.loading = !all;
            list.rows = rows;
            self.redraw();
        }
    }
}

impl Client {
    fn can_draw(&self) -> bool {
        self.view.is_some() && self.unsent.load(Ordering::Relaxed) == 0
    }
}

fn info(space: &Space) -> SpaceInfo {
    let count = |f: &dyn Fn(Status) -> bool| space.sessions.iter().filter(|s| f(s.status)).count();
    SpaceInfo {
        name: space.name.clone(),
        root: space.root.clone(),
        sessions: space.sessions.len(),
        running: count(&|s| s.is_live()),
        waiting: count(&|s| s == Status::NeedsYou),
        last_used: space.last_used,
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map_or("home".into(), |n| crate::paths::plain(&n.to_string_lossy()))
}

fn copy_code(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let copy = crossterm::clipboard::CopyToClipboard::to_clipboard_from(text);
    let _ = crossterm::queue!(out, copy);
    out
}

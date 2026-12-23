use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, SyncSender, channel};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{Config as TermConfig, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use anyhow::Result;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use uuid::Uuid;

use crate::proto;
use crate::server::Msg;

const MAX_UNREAD: usize = 256 << 10;

pub type Sid = Uuid;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Claude,
    Shell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Stopped,
    /// Queued to start, or started and not reporting yet.
    Opening,
    Working,
    NeedsYou,
    /// Finished while nobody was looking.
    Done,
    Idle,
    /// A shell.
    Running,
    Failed(u32),
    /// The conversation is open in a Claude process outside Couplet.
    Elsewhere,
}

impl Status {
    pub fn is_live(self) -> bool {
        !matches!(
            self,
            Status::Stopped | Status::Failed(_) | Status::Elsewhere
        )
    }

    /// The groups of the session list, in its order.
    pub const GROUPS: [&str; 7] = [
        "Needs input",
        "Working",
        "Done",
        "Idle",
        "Shells",
        "Open elsewhere",
        "Stopped",
    ];

    pub fn group(self) -> &'static str {
        let at = match self {
            Status::NeedsYou | Status::Failed(_) => 0,
            Status::Working | Status::Opening => 1,
            Status::Done => 2,
            Status::Idle => 3,
            Status::Running => 4,
            Status::Elsewhere => 5,
            Status::Stopped => 6,
        };
        Self::GROUPS[at]
    }
}

pub struct Session {
    pub id: Sid,
    pub kind: Kind,
    /// The Claude conversation, also set for a shell in which Claude is running.
    pub claude_id: Option<String>,
    /// A conversation to start as a copy of.
    pub fork_of: Option<String>,
    /// A work tree to have Claude make, with its name or empty for one Claude picks.
    pub worktree: Option<String>,
    pub cwd: PathBuf,
    pub branch: Option<String>,
    pub name: Option<String>,
    pub auto_name: Option<String>,
    pub status: Status,
    pub since: u64,
    pub waiting_for: Option<String>,
    pub live: Option<Live>,
    /// Set when Couplet asked the process to end, so its exit is no failure.
    pub stopping: bool,
}

impl Session {
    pub fn new(kind: Kind, cwd: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind,
            claude_id: None,
            fork_of: None,
            worktree: None,
            branch: crate::git::branch(&cwd),
            cwd,
            name: None,
            auto_name: None,
            status: Status::Stopped,
            since: now(),
            waiting_for: None,
            live: None,
            stopping: false,
        }
    }

    pub fn title(&self) -> &str {
        match (&self.name, &self.auto_name) {
            (Some(name), _) | (None, Some(name)) => name,
            (None, None) if self.kind == Kind::Shell => "shell",
            (None, None) => "new session",
        }
    }

    pub fn set_status(&mut self, status: Status) -> bool {
        let changed = self.status != status;
        if changed {
            self.status = status;
            self.since = now();
        }
        changed
    }

    /// Asks the process to end. Its exit arrives as a message later.
    pub fn stop(&mut self) -> Option<u32> {
        let live = self.live.as_ref().filter(|l| l.exited.is_none())?;
        let signal = match self.kind {
            Kind::Claude => libc::SIGTERM,
            Kind::Shell => libc::SIGHUP,
        };
        crate::process::signal_group(live.pid, signal);
        self.stopping = true;
        Some(live.pid)
    }
}

#[derive(Clone, Default)]
pub struct Proxy(Rc<RefCell<Vec<Event>>>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

#[derive(Clone, Copy)]
struct Size(u16, u16);

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1 as usize
    }
    fn screen_lines(&self) -> usize {
        self.1 as usize
    }
    fn columns(&self) -> usize {
        self.0 as usize
    }
}

/// Something a program in a pane asked its terminal to do.
pub enum Effect {
    Copy(String),
    Bell,
}

/// A running process with its terminal.
pub struct Live {
    pub term: Term<Proxy>,
    parser: Processor,
    events: Proxy,
    master: Box<dyn MasterPty + Send>,
    input: Sender<Vec<u8>>,
    /// Bytes the program has not read yet.
    unread: Arc<AtomicUsize>,
    pub pid: u32,
    size: (u16, u16),
    /// Tells apart messages from this process and an earlier one of the session.
    pub run: Uuid,
    pub started: Instant,
    pub started_at: u64,
    pub exited: Option<u32>,
    pub focused: bool,
}

pub struct Spawn<'a> {
    pub argv: Vec<String>,
    pub cwd: &'a Path,
    pub env: &'a HashMap<String, String>,
    pub size: (u16, u16),
    pub scrollback: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Search {
    /// From the newest line, after the text changed.
    Again,
    Older,
    Newer,
}

impl Live {
    pub fn spawn(id: Sid, spec: Spawn, tx: &SyncSender<Msg>) -> Result<Self> {
        let size = (spec.size.0.max(2), spec.size.1.max(1));
        let pty = native_pty_system().openpty(pty_size(size))?;
        let mut cmd = CommandBuilder::from_argv(spec.argv.iter().map(Into::into).collect());
        cmd.env_clear();
        for (k, v) in spec.env {
            cmd.env(k, v);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "couplet");
        cmd.env("COUPLET_SESSION", id.to_string());
        cmd.env("COUPLET_RUNTIME_DIR", crate::paths::runtime()?);
        cmd.cwd(spec.cwd);
        let mut child = pty.slave.spawn_command(cmd)?;
        drop(pty.slave);
        let pid = child.process_id().unwrap_or(0);
        let run = Uuid::new_v4();

        let mut reader = pty.master.try_clone_reader()?;
        let output = tx.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 32 << 10];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if output
                    .send(Msg::Output(id, run, buf[..n].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
        });

        let done = tx.clone();
        std::thread::spawn(move || {
            let code = child.wait().map_or(1, |s| s.exit_code());
            let _ = done.send(Msg::Exited(id, run, pid, code));
        });

        let mut writer = pty.master.take_writer()?;
        let (input, queue) = channel::<Vec<u8>>();
        let unread = Arc::new(AtomicUsize::new(0));
        let left = unread.clone();
        std::thread::spawn(move || {
            for bytes in queue {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
                left.fetch_sub(bytes.len(), Ordering::Relaxed);
            }
        });

        let events = Proxy::default();
        let config = TermConfig {
            scrolling_history: spec.scrollback,
            kitty_keyboard: true,
            osc52: Osc52::OnlyCopy,
            ..TermConfig::default()
        };
        Ok(Self {
            term: Term::new(config, &Size(size.0, size.1), events.clone()),
            parser: Processor::new(),
            events,
            master: pty.master,
            input,
            unread,
            pid,
            size,
            run,
            started: Instant::now(),
            started_at: now(),
            exited: None,
            focused: false,
        })
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.unread.fetch_add(bytes.len(), Ordering::Relaxed);
            let _ = self.input.send(bytes);
        }
    }

    /// Answers a question of the program, unless it does not read its answers.
    fn reply(&self, text: String) {
        if self.unread.load(Ordering::Relaxed) < MAX_UNREAD {
            self.write(text.into_bytes());
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn feed(
        &mut self,
        bytes: &[u8],
        fg: Option<proto::Rgb>,
        bg: Option<proto::Rgb>,
    ) -> Vec<Effect> {
        self.parser.advance(&mut self.term, bytes);
        self.answer(fg, bg)
    }

    /// When a held-back synchronized update has to be shown at the latest.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    pub fn end_sync(&mut self) {
        self.parser.stop_sync(&mut self.term);
    }

    fn answer(&mut self, fg: Option<proto::Rgb>, bg: Option<proto::Rgb>) -> Vec<Effect> {
        let events = std::mem::take(&mut *self.events.0.borrow_mut());
        let mut effects = Vec::new();
        for event in events {
            match event {
                Event::PtyWrite(text) => self.reply(text),
                Event::ColorRequest(index, format) => {
                    let known = match index {
                        256 | 258 => Some(fg.unwrap_or((0xd0, 0xd0, 0xd0))),
                        257 => Some(bg.unwrap_or((0x10, 0x10, 0x10))),
                        _ => None,
                    };
                    let set = self.term.colors()[index];
                    if let Some(c) = set.or(known.map(|(r, g, b)| Rgb { r, g, b })) {
                        self.reply(format(c));
                    }
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize {
                        num_cols: self.size.0,
                        num_lines: self.size.1,
                        cell_width: 10,
                        cell_height: 20,
                    };
                    self.reply(format(size));
                }
                Event::ClipboardStore(_, text) => effects.push(Effect::Copy(text)),
                Event::Bell => effects.push(Effect::Bell),
                _ => {}
            }
        }
        effects
    }

    pub fn resize(&mut self, size: (u16, u16)) {
        let size = (size.0.max(2), size.1.max(1));
        if size != self.size {
            self.size = size;
            let _ = self.master.resize(pty_size(size));
            self.term.resize(Size(size.0, size.1));
        }
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        self.term.scroll_display(scroll);
    }

    /// Selects a place that has `text` and brings it into view.
    pub fn find(&mut self, text: &str, search: Search) -> bool {
        let last = self.found().filter(|_| search != Search::Again);
        self.term.selection = None;
        if text.is_empty() {
            self.scroll(Scroll::Bottom);
            return false;
        }
        let escaped: String = text
            .chars()
            .flat_map(|c| {
                // Escaped angle brackets stand for the ends of a word.
                let special = c.is_ascii_punctuation() && c != '<' && c != '>';
                special.then_some('\\').into_iter().chain([c])
            })
            .collect();
        let Ok(mut regex) = RegexSearch::new(&escaped) else {
            return false;
        };
        let term = &self.term;
        let end = Point::new(term.bottommost_line(), term.last_column());
        let (from, direction) = match last {
            None => (end, Direction::Left),
            Some(at) if search == Search::Newer => {
                (at.end.add(term, Boundary::None, 1), Direction::Right)
            }
            Some(at) => (at.start.sub(term, Boundary::None, 1), Direction::Left),
        };
        let Some(found) = term.search_next(&mut regex, from, direction, Side::Left, None) else {
            return false;
        };
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        self.term.selection = Some(selection);
        self.term.scroll_to_point(*found.start());
        if self.found_on_last_row() {
            self.scroll(Scroll::Delta(-1));
        }
        true
    }

    fn found(&self) -> Option<SelectionRange> {
        self.term.selection.as_ref()?.to_range(&self.term)
    }

    pub fn found_on_last_row(&self) -> bool {
        self.found().is_some_and(|at| {
            let row = at.end.line.0 + self.scrolled() as i32;
            row + 1 >= self.term.screen_lines() as i32
        })
    }

    pub fn last_row(&self) -> String {
        let grid = self.term.grid();
        let row = &grid[Line(grid.screen_lines() as i32 - 1)];
        row.into_iter().map(|cell| cell.c).collect()
    }

    pub fn scrolled(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn set_focused(&mut self, focused: bool) {
        if focused != self.focused {
            self.focused = focused;
            if self.mode().contains(TermMode::FOCUS_IN_OUT) {
                self.write(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
        }
    }

    /// The process in the foreground of the terminal.
    pub fn foreground(&self) -> Option<u32> {
        self.master.process_group_leader().map(|p| p as u32)
    }
}

fn pty_size(size: (u16, u16)) -> PtySize {
    PtySize {
        cols: size.0,
        rows: size.1,
        pixel_width: 0,
        pixel_height: 0,
    }
}

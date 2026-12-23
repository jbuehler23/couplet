use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::TermMode;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use uuid::Uuid;

use super::view::{Cmd, List, ListKind, Overlay, Purpose, Row};
use super::{Msg, Server, ui};
use crate::actions::Action;
use crate::claude::{self, Saved};
use crate::git;
use crate::keys;
use crate::layout::{PaneId, neighbor};
use crate::process;
use crate::session::{Kind, Session, Sid, Status};
use crate::space::Tab;

const AGAIN: Duration = Duration::from_millis(700);

impl Server {
    fn view_space(&self, cid: u64) -> Option<usize> {
        let v = self.clients.get(&cid)?.view.as_ref()?;
        self.space_at(v.space)
    }

    pub(super) fn set_overlay(&mut self, cid: u64, overlay: Option<Overlay>) {
        if let Some(c) = self.clients.get_mut(&cid) {
            if let Some(v) = &mut c.view {
                v.overlay = overlay;
            }
            c.dirty = true;
        }
    }

    fn ask(&mut self, cid: u64, title: &str, text: String, purpose: Purpose) {
        let title = title.to_string();
        self.set_overlay(
            cid,
            Some(Overlay::Prompt {
                title,
                text,
                purpose,
            }),
        );
    }

    fn confirm(&mut self, cid: u64, text: String, about: &str, yes: Cmd) {
        let about = about.into();
        self.set_overlay(
            cid,
            Some(Overlay::Confirm {
                text,
                about,
                yes,
                at: 0,
            }),
        );
    }

    pub(super) fn run(&mut self, cid: u64, cmd: Cmd) {
        self.set_overlay(cid, None);
        if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
            v.set_prefix(false);
        }
        let Some(at) = self.view_space(cid) else {
            return;
        };
        match cmd {
            Cmd::Act(action) => self.act(cid, at, action),
            Cmd::GoTab(tab) => self.go_tab(cid, at, tab),
            Cmd::CloseTab(tab) => self.close_tab(cid, at, tab),
            Cmd::Show(sid) => self.show(cid, sid),
            Cmd::TakeOver(sid) => self.take_over(cid, sid, false),
            Cmd::TakeOverNow(sid) => self.take_over(cid, sid, true),
            Cmd::Stop(sid) => self.end_session(sid),
            Cmd::Remove(sid) => {
                self.end_session(sid);
                self.spaces[at].close_pane_of(sid);
                self.spaces[at].sessions.retain(|s| s.id != sid);
                self.release(&[sid]);
                self.layout_changed = true;
                self.touch(at);
            }
            Cmd::RenameSession(sid) => {
                if let Some(s) = self.spaces[at].session(sid) {
                    let text = s.title().to_string();
                    self.ask(cid, "Rename session", text, Purpose::RenameSession(sid));
                }
            }
            Cmd::SplitWith(sid) => self.split_with(cid, at, sid, None),
            Cmd::SessionMenu(sid) => self.session_menu(cid, at, sid),
            Cmd::ClosePane(pane) => self.close_pane(cid, at, pane, false),
            Cmd::OpenSpace(id) => self.switch_space(cid, id),
            Cmd::RenameSpace(id) => {
                if let Some(i) = self.space_at(id) {
                    let text = self.spaces[i].name.clone();
                    self.ask(cid, "Rename space", text, Purpose::RenameSpace(id));
                }
            }
            Cmd::DeleteSpace(id) => self.delete_space(id),
            Cmd::OpenSaved(saved) => self.open_saved(cid, at, saved),
            Cmd::ToggleStopped => {
                if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
                    v.stopped_open = !v.stopped_open;
                }
            }
            Cmd::StopServer => {
                self.stop_all("cmux closed. Running it again reopens your sessions.")
            }
            Cmd::CloseOverlay => {}
        }
    }

    fn act(&mut self, cid: u64, at: usize, action: Action) {
        let space_id = self.spaces[at].id;
        let root = self.spaces[at].root.clone();
        let shown = self.spaces[at].focused();
        match action {
            Action::Split(dir) => {
                if let Some(t) = self.spaces[at].tab_mut() {
                    t.split(t.focus, dir, None);
                } else {
                    self.spaces[at].tabs.push(Tab::new(None));
                }
                self.layout_changed = true;
            }
            Action::Focus(dir) => {
                let Some(body) = self.leader(space_id).map(|v| v.areas().body) else {
                    return;
                };
                if let Some(t) = self.spaces[at].tab_mut()
                    && let Some(next) = neighbor(&t.layout.rects(body), t.focus, dir)
                {
                    t.focus = next;
                    self.layout_changed |= t.zoom;
                }
            }
            Action::SwapNext | Action::SwapPrev => {
                if let Some(t) = self.spaces[at].tab_mut() {
                    let order = t.layout.leaves();
                    let n = order.len();
                    let i = order.iter().position(|p| *p == t.focus).unwrap_or(0);
                    let step = if action == Action::SwapNext { 1 } else { n - 1 };
                    t.layout.swap(t.focus, order[(i + step) % n]);
                }
                self.layout_changed = true;
            }
            Action::Shrink | Action::Grow => {
                let by = if action == Action::Grow { 0.05 } else { -0.05 };
                if let Some(t) = self.spaces[at].tab_mut() {
                    t.layout.grow(t.focus, by);
                }
                self.layout_changed = true;
                self.keep_prefix(cid);
            }
            Action::Zoom => {
                if let Some(t) = self.spaces[at].tab_mut() {
                    t.zoom = !t.zoom && t.panes.len() > 1;
                }
                self.layout_changed = true;
            }
            Action::ScrollUp | Action::ScrollDown => {
                let scroll = if action == Action::ScrollUp {
                    Scroll::PageUp
                } else {
                    Scroll::PageDown
                };
                let live = shown.and_then(|sid| self.session_mut(sid)?.live.as_mut());
                if let Some(live) = live {
                    if live.mode().contains(TermMode::ALT_SCREEN) {
                        let up = action == Action::ScrollUp;
                        let code = if up {
                            KeyCode::PageUp
                        } else {
                            KeyCode::PageDown
                        };
                        let key = KeyEvent::new(code, KeyModifiers::NONE);
                        live.write(keys::encode_key(&key, live.mode()));
                    } else {
                        live.scroll(scroll);
                    }
                }
                self.keep_prefix(cid);
            }
            Action::ClosePane => {
                if let Some(pane) = self.spaces[at].tab().map(|t| t.focus) {
                    self.close_pane(cid, at, pane, false);
                }
            }
            Action::NextTab | Action::PrevTab => {
                let n = self.spaces[at].tabs.len();
                if n > 0 {
                    let step = if action == Action::NextTab { 1 } else { n - 1 };
                    self.go_tab(cid, at, (self.spaces[at].active + step) % n);
                }
            }
            Action::MoveTabLeft | Action::MoveTabRight => {
                let from = self.spaces[at].active;
                let to = match action {
                    Action::MoveTabLeft => from.checked_sub(1),
                    _ => Some(from + 1),
                };
                if let Some(to) = to {
                    self.spaces[at].move_tab(from, to);
                }
                self.keep_prefix(cid);
            }
            Action::RenameTab => {
                let space = &self.spaces[at];
                if let Some(t) = space.tab() {
                    let (text, tab) = (space.tab_title(t), space.active);
                    self.ask(cid, "Rename tab", text, Purpose::RenameTab(tab));
                }
            }
            Action::CloseTab => self.close_tab(cid, at, self.spaces[at].active),
            Action::NewSession => {
                self.start_new(space_id, Kind::Claude, root);
                self.focus_panes(cid);
            }
            Action::NewSessionIn => {
                let text = format!("{}/", crate::paths::tilde(&root));
                self.ask(cid, "New session in folder", text, Purpose::SessionIn);
            }
            Action::NewWorktree => {
                let near = shown.and_then(|sid| self.spaces[at].session(sid));
                let near = near.map(|s| s.cwd.clone());
                let repo = near.into_iter().chain([root]).find(|p| git::is_repo(p));
                match repo {
                    Some(repo) => {
                        let title = "New session in a git worktree";
                        self.ask(cid, title, String::new(), Purpose::Worktree(repo));
                    }
                    None => self.toast(cid, "This folder is not in a git repository"),
                }
            }
            Action::Find => {
                let Some(s) = shown.and_then(|sid| self.session(sid)) else {
                    return;
                };
                let Some(live) = &s.live else { return };
                if !live.mode().contains(TermMode::ALT_SCREEN) {
                    let find = Overlay::Find {
                        sid: s.id,
                        text: String::new(),
                        found: false,
                    };
                    self.set_overlay(cid, Some(find));
                } else if s.kind == Kind::Claude {
                    // Claude keeps the chat itself in full screen and searches it there.
                    let open = live.last_row().contains("Showing detailed transcript");
                    live.write(if open {
                        b"/".to_vec()
                    } else {
                        b"\x0f/".to_vec()
                    });
                } else {
                    self.toast(cid, "A program in full screen has to search by itself");
                }
            }
            Action::NewShell => {
                let cwd = shown
                    .and_then(|sid| self.spaces[at].session(sid))
                    .map_or(root, |s| s.cwd.clone());
                self.start_new(space_id, Kind::Shell, cwd);
                self.focus_panes(cid);
            }
            Action::Tangent => self.tangent(cid, at, shown),
            Action::SavedSessions => {
                let mut list = List::new(ListKind::Saved, "Resume session", Vec::new());
                list.loading = true;
                self.set_overlay(cid, Some(Overlay::List(list)));
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    claude::saved(&root, |saved, all| {
                        let _ = tx.send(Msg::Saved(cid, saved, all));
                    });
                });
            }
            Action::Waiting => self.go_waiting(cid, at),
            Action::RenameSession => {
                if let Some(sid) = shown {
                    self.run(cid, Cmd::RenameSession(sid));
                }
            }
            Action::StopSession => {
                if let Some(sid) = shown {
                    self.end_session(sid);
                }
            }
            Action::Spaces => self.show_spaces(cid),
            Action::NewSpace => {
                let text = format!("{}/", crate::paths::tilde(&root));
                self.ask(cid, "New space in folder", text, Purpose::NewSpace);
            }
            Action::RenameSpace => self.run(cid, Cmd::RenameSpace(space_id)),
            Action::Sidebar => {
                if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
                    v.sidebar = Some(!v.sidebar_shown());
                    v.side_focus = false;
                }
                self.layout_changed = true;
            }
            Action::FocusSidebar => {
                if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
                    v.sidebar = Some(true);
                    if v.sidebar_shown() {
                        v.focus_side(shown);
                    }
                }
                self.layout_changed = true;
            }
            Action::Keys => {
                let rows = ui::key_rows(&self.config);
                let mut list = List::new(ListKind::Keys, "Commands", rows);
                list.about = format!("Press {}, then the key.", self.config.prefix);
                self.set_overlay(cid, Some(Overlay::List(list)));
            }
            Action::Leave => {
                self.leave(cid);
                return;
            }
            Action::Quit => {
                let n = self.sessions().filter(|s| s.status.is_live()).count();
                let text = format!("Stop {n} running sessions and quit cmux?");
                self.confirm(cid, text, "", Cmd::StopServer);
            }
        }
        self.touch(at);
    }

    /// Lets the last key be pressed again without the prefix for a moment.
    fn keep_prefix(&mut self, cid: u64) {
        if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
            v.prefix = true;
            v.prefix_until = Some(Instant::now() + AGAIN);
        }
    }

    fn focus_panes(&mut self, cid: u64) {
        if let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) {
            v.side_focus = false;
        }
    }

    pub(super) fn go_tab(&mut self, cid: u64, at: usize, tab: usize) {
        self.spaces[at].show_tab(tab);
        self.start_shown(at);
        self.focus_panes(cid);
        self.redraw();
    }

    pub(super) fn show(&mut self, cid: u64, sid: Sid) {
        let Some(at) = self.space_of(sid) else { return };
        self.place(at, sid);
        self.focus_panes(cid);
        let live = self.spaces[at]
            .session(sid)
            .is_some_and(|s| s.status.is_live());
        if !live {
            self.start(sid);
        }
    }

    fn take_over(&mut self, cid: u64, sid: Sid, sure: bool) {
        let Some(s) = self.session(sid) else { return };
        let (title, id) = (
            s.title().to_string(),
            s.claude_id.clone().unwrap_or_default(),
        );
        if let Some(other) = self.holder(&id) {
            if let Some(at) = self.space_of(other) {
                self.switch_space(cid, self.spaces[at].id);
            }
            return self.show(cid, other);
        }
        let mut outside = claude::running();
        outside.retain(|r| r.session_id == id);
        if outside.is_empty() {
            return self.show(cid, sid);
        }
        let parents = process::parents();
        let around = |c: &super::Client, r: &claude::Running| {
            c.pid
                .is_some_and(|pid| process::descends_from(&parents, pid, r.pid))
                || r.in_background() && c.from_chat.as_ref() == Some(&r.session_id)
        };
        if self
            .clients
            .values()
            .any(|c| outside.iter().any(|r| around(c, r)))
        {
            let text = "cmux was opened from this chat. Leave, then type /cmux in it";
            return self.toast(cid, text);
        }
        let known = |r: &claude::Running| process::is_claude(r.pid, r.proc_start.as_deref());
        if !outside.iter().all(known) {
            let text = "cmux cannot tell which process has this chat. Close it there first";
            return self.toast(cid, text);
        }
        if !sure && outside.iter().any(|r| r.is_occupied()) {
            let overlay = Overlay::Confirm {
                text: "Stop this session and open it here?".into(),
                about: format!("It is busy outside cmux: {title}"),
                yes: Cmd::TakeOverNow(sid),
                at: 1,
            };
            return self.set_overlay(cid, Some(overlay));
        }
        for r in outside {
            match r.job_id.clone().filter(|_| r.in_background()) {
                Some(job) => self.stop_job(cid, job),
                None => process::terminate(r.pid),
            }
        }
        if let Some(s) = self.session_mut(sid) {
            s.set_status(Status::Opening);
        }
        self.wait_for(sid);
    }

    /// Ends a background session of Claude Code.
    fn stop_job(&self, cid: u64, job: String) {
        // The setting may name a program that only starts Claude, such as npx.
        let own = &self.config.claude[0];
        let program = if own.contains("claude") {
            own
        } else {
            "claude"
        };
        let mut command = std::process::Command::new(program);
        command.args(["stop", &job]).env_clear().envs(&self.env);
        command.stdin(std::process::Stdio::null());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let problem = match command.output() {
                Ok(out) if out.status.success() => return,
                Ok(_) => format!("claude stop {job} failed"),
                Err(e) => format!("Cannot run claude stop: {e}"),
            };
            let _ = tx.send(Msg::Toast(cid, problem));
        });
    }

    pub(super) fn split_with(&mut self, cid: u64, at: usize, sid: Sid, onto: Option<PaneId>) {
        let space = &mut self.spaces[at];
        if let Some((tab, _)) = space.place_of(sid)
            && tab == space.active
        {
            return self.show(cid, sid);
        }
        space.close_pane_of(sid);
        match space.tab_mut() {
            Some(t) => {
                let pane = onto.filter(|p| t.panes.contains_key(p)).unwrap_or(t.focus);
                if t.panes.get(&pane).copied().flatten().is_none() {
                    t.panes.insert(pane, Some(sid));
                    t.focus = pane;
                } else {
                    t.split(pane, crate::layout::Dir::Right, Some(sid));
                }
            }
            None => space.tabs.push(Tab::new(Some(sid))),
        }
        self.show(cid, sid);
    }

    /// What happens to a session whose pane closes: work goes on, the rest ends.
    fn let_go(&mut self, sid: Sid) {
        let Some(s) = self.session_mut(sid) else {
            return;
        };
        match s.status {
            Status::Working | Status::NeedsYou => {}
            Status::Failed(_) => {
                s.live = None;
                s.set_status(Status::Stopped);
                let gone = s.kind == Kind::Shell
                    || s.claude_id
                        .as_deref()
                        .is_none_or(|id| claude::transcript(id).is_none());
                if gone && let Some(at) = self.space_of(sid) {
                    self.spaces[at].sessions.retain(|s| s.id != sid);
                }
            }
            _ => self.end_session(sid),
        }
    }

    /// A shell with a program in it other than Claude, which closing would end.
    fn busy_shell(&self, at: usize, sid: Sid) -> Option<String> {
        let s = self.spaces[at].session(sid)?;
        let live = s.live.as_ref().filter(|l| l.exited.is_none())?;
        let front = live.foreground()?;
        (s.kind == Kind::Shell && s.claude_id.is_none() && front != live.pid)
            .then(|| crate::process::name(front).unwrap_or_else(|| "A program".into()))
    }

    fn close_pane(&mut self, cid: u64, at: usize, pane: PaneId, sure: bool) {
        let Some(sid) = self.spaces[at]
            .tab()
            .and_then(|t| t.panes.get(&pane).copied())
        else {
            return;
        };
        if let Some(sid) = sid {
            if !sure && let Some(name) = self.busy_shell(at, sid) {
                let about = format!("{name} is still running.");
                return self.confirm(cid, "Close the shell?".into(), &about, Cmd::Remove(sid));
            }
            self.let_go(sid);
        }
        let active = self.spaces[at].active;
        self.spaces[at].close_pane(active, pane);
        self.layout_changed = true;
        self.redraw();
    }

    fn close_tab(&mut self, cid: u64, at: usize, tab: usize) {
        let Some(t) = self.spaces[at].tabs.get(tab) else {
            return;
        };
        let ids: Vec<Sid> = t.panes.values().flatten().copied().collect();
        for sid in &ids {
            if let Some(name) = self.busy_shell(at, *sid) {
                self.toast(cid, format!("{name} is still running in this tab"));
                return;
            }
        }
        self.spaces[at].remove_tab(tab);
        for sid in ids {
            self.let_go(sid);
        }
        self.layout_changed = true;
        self.redraw();
    }

    fn tangent(&mut self, cid: u64, at: usize, from: Option<Sid>) {
        let source = from.and_then(|sid| self.spaces[at].session(sid));
        let id = source.and_then(|s| s.claude_id.clone());
        let (Some(source), Some(id)) = (source, id.filter(|id| claude::transcript(id).is_some()))
        else {
            self.toast(cid, "A tangent needs a Claude session with a conversation");
            return;
        };
        let mut s = Session::new(Kind::Claude, source.cwd.clone());
        s.auto_name = Some(format!("{} (tangent)", source.title()));
        s.fork_of = Some(id);
        self.add_session(at, s);
    }

    fn add_session(&mut self, at: usize, s: Session) {
        let sid = s.id;
        self.spaces[at].sessions.push(s);
        self.place(at, sid);
        self.start(sid);
    }

    fn go_waiting(&mut self, cid: u64, at: usize) {
        let here = self.spaces[at].id;
        let longest = |want: Status| {
            self.spaces
                .iter()
                .flat_map(|space| space.sessions.iter().map(move |s| (space.id, s)))
                .filter(|(_, s)| s.status == want)
                .min_by_key(|(id, s)| (*id != here, s.since))
                .map(|(id, s)| (id, s.id))
        };
        match longest(Status::NeedsYou).or_else(|| longest(Status::Done)) {
            Some((space, sid)) => {
                if space != here {
                    self.switch_space(cid, space);
                }
                self.show(cid, sid);
            }
            None => self.toast(cid, "No session is waiting for you"),
        }
    }

    fn open_saved(&mut self, cid: u64, at: usize, saved: Vec<Saved>) {
        let alone = saved.len() == 1;
        let running = if alone { Vec::new() } else { claude::running() };
        let mut away = 0;
        for chat in saved {
            let sid = self.known(&chat.id).unwrap_or_else(|| {
                let root = &self.spaces[at].root;
                let folder = chat.folder.unwrap_or_else(|| root.clone());
                let mut s = Session::new(Kind::Claude, folder);
                s.claude_id = Some(chat.id);
                s.auto_name = Some(chat.title);
                let sid = s.id;
                self.spaces[at].sessions.push(s);
                sid
            });
            let Some(owner) = self.space_of(sid) else {
                continue;
            };
            if alone {
                self.switch_space(cid, self.spaces[owner].id);
                self.show(cid, sid);
            } else {
                away += usize::from(owner != at);
                self.place(owner, sid);
                let Some(s) = self.session_mut(sid) else {
                    continue;
                };
                let outside = |r: &claude::Running| Some(&r.session_id) == s.claude_id.as_ref();
                if s.status.is_live() {
                } else if running.iter().any(outside) {
                    s.set_status(Status::Elsewhere);
                } else {
                    s.live = None;
                    self.enqueue(sid);
                }
            }
        }
        if away > 0 {
            self.toast(cid, format!("{away} of them opened in another space"));
        }
        self.focus_panes(cid);
    }

    fn session_menu(&mut self, cid: u64, at: usize, sid: Sid) {
        let Some(s) = self.spaces[at].session(sid) else {
            return;
        };
        let live = s.status.is_live();
        let row = |label: &str, cmd: Cmd| Row {
            group: String::new(),
            key: String::new(),
            label: label.into(),
            note: String::new(),
            cmd,
        };
        let mut rows = vec![
            match s.status {
                Status::Elsewhere => row("Close it there and open it here", Cmd::TakeOver(sid)),
                _ if live => row("Open", Cmd::Show(sid)),
                _ => row("Resume", Cmd::Show(sid)),
            },
            row("Open in a split", Cmd::SplitWith(sid)),
            row("Rename", Cmd::RenameSession(sid)),
        ];
        if live {
            rows.push(row("Stop", Cmd::Stop(sid)));
        }
        rows.push(row("Remove from this space", Cmd::Remove(sid)));
        let list = List::new(ListKind::Menu, s.title(), rows);
        self.set_overlay(cid, Some(Overlay::List(list)));
    }

    pub(super) fn show_spaces(&mut self, cid: u64) {
        let here = self.view_space(cid).map(|at| self.spaces[at].id);
        let clock = crate::session::now();
        let dot = format!(" {} ", crate::glyphs::MIDDOT);
        let mut spaces: Vec<_> = self.spaces.iter().collect();
        spaces.sort_by_key(|s| (Some(s.id) != here, std::cmp::Reverse(s.last_used)));
        let rows = spaces
            .into_iter()
            .map(|s| {
                let i = super::info(s);
                let state = match (i.waiting, i.running) {
                    (0, 0) => format!("{} saved", i.sessions),
                    (0, n) => format!("{n} running"),
                    (1, _) => "1 needs input".into(),
                    (n, _) => format!("{n} need input"),
                };
                let age = ui::age(clock.saturating_sub(s.last_used));
                Row {
                    group: String::new(),
                    key: String::new(),
                    label: s.name.clone(),
                    note: [crate::paths::tilde(&s.root), state, age].join(&dot),
                    cmd: Cmd::OpenSpace(s.id),
                }
            })
            .collect();
        let list = List::new(ListKind::Spaces, "Spaces", rows);
        self.set_overlay(cid, Some(Overlay::List(list)));
    }

    pub(super) fn ask_delete(&mut self, cid: u64, id: Uuid) {
        if let Some(at) = self.space_at(id) {
            let text = format!("Delete the space {}?", self.spaces[at].name);
            let about = "Its conversations are kept.";
            self.confirm(cid, text, about, Cmd::DeleteSpace(id));
        }
    }

    pub(super) fn ask_new_space(&mut self, cid: u64) {
        if let Some(at) = self.view_space(cid) {
            self.act(cid, at, Action::NewSpace);
        }
    }

    pub(super) fn submit(&mut self, cid: u64, purpose: Purpose, text: String) {
        self.set_overlay(cid, None);
        let Some(at) = self.view_space(cid) else {
            return;
        };
        let name: String = text.trim().chars().filter(|c| !c.is_control()).collect();
        let given = Some(name.clone()).filter(|n| !n.is_empty());
        match purpose {
            Purpose::RenameTab(tab) => {
                if let Some(t) = self.spaces[at].tabs.get_mut(tab) {
                    t.name = given;
                }
            }
            Purpose::RenameSession(sid) => {
                if let Some(s) = self.spaces[at].session_mut(sid) {
                    s.name = given;
                }
            }
            Purpose::RenameSpace(id) => {
                let taken = self.spaces.iter().any(|s| s.id != id && s.name == name);
                if taken {
                    self.toast(cid, format!("{name} is already the name of a space"));
                } else if let (Some(i), Some(name)) = (self.space_at(id), given) {
                    self.spaces[i].name = name;
                    self.touch(i);
                }
            }
            Purpose::Worktree(repo) => {
                let mut s = Session::new(Kind::Claude, repo);
                s.worktree = Some(name.split_whitespace().collect::<Vec<_>>().join("-"));
                self.add_session(at, s);
                self.focus_panes(cid);
            }
            Purpose::NewSpace | Purpose::SessionIn => {
                let base = self.spaces[at].root.clone();
                let path = crate::paths::expand(&name, &base);
                let Some(path) = path.canonicalize().ok().filter(|p| p.is_dir()) else {
                    self.toast(cid, format!("{name} is not a folder"));
                    return;
                };
                let space = if purpose == Purpose::NewSpace {
                    let id = self.add_space(&super::folder_name(&path), path.clone());
                    self.switch_space(cid, id);
                    id
                } else {
                    self.spaces[at].id
                };
                self.start_new(space, Kind::Claude, path);
                self.focus_panes(cid);
            }
        }
        self.touch(at);
    }
}

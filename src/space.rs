use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::layout::{Dir, Node, PaneId};
use crate::session::{Kind, Session, Sid, Status, now};

pub struct Tab {
    pub name: Option<String>,
    pub layout: Node,
    /// What each pane shows. An empty pane offers to start something.
    pub panes: BTreeMap<PaneId, Option<Sid>>,
    pub focus: PaneId,
    pub zoom: bool,
}

impl Tab {
    pub fn new(session: Option<Sid>) -> Self {
        Self {
            name: None,
            layout: Node::Leaf(0),
            panes: BTreeMap::from([(0, session)]),
            focus: 0,
            zoom: false,
        }
    }

    pub fn focused(&self) -> Option<Sid> {
        self.panes.get(&self.focus).copied().flatten()
    }

    pub fn pane_of(&self, id: Sid) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|(_, s)| **s == Some(id))
            .map(|(p, _)| *p)
    }

    pub fn split(&mut self, at: PaneId, dir: Dir, session: Option<Sid>) {
        let new = self.panes.keys().max().map_or(0, |m| m + 1);
        if self.layout.split(at, new, dir) {
            self.panes.insert(new, session);
            self.focus = new;
            self.zoom = false;
        }
    }

    /// Removes a pane. Returns false when it was the last one.
    pub fn close(&mut self, pane: PaneId) -> bool {
        let order = self.layout.leaves();
        let Some(left) = self.layout.clone().without(pane) else {
            return false;
        };
        self.layout = left;
        self.panes.remove(&pane);
        if self.focus == pane {
            let at = order.iter().position(|p| *p == pane).unwrap_or(0);
            self.focus = order[if at > 0 { at - 1 } else { 1 }];
        }
        self.zoom = false;
        true
    }
}

pub struct Space {
    pub id: Uuid,
    pub name: String,
    pub root: PathBuf,
    pub branch: Option<String>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub sessions: Vec<Session>,
    pub last_used: u64,
    /// Whether its sessions have been started since the server came up.
    pub opened: bool,
    pub unsaved: bool,
}

impl Space {
    pub fn new(name: String, root: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            branch: crate::git::branch(&root),
            root,
            tabs: Vec::new(),
            active: 0,
            sessions: Vec::new(),
            last_used: now(),
            opened: true,
            unsaved: true,
        }
    }

    pub fn session(&self, id: Sid) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: Sid) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    /// Where the focused session works, or another of its tab if the pane is empty.
    pub fn folder_in_use(&self) -> Option<PathBuf> {
        let rest = self.tab().into_iter().flat_map(|t| t.panes.values());
        let mut ids = self.focused().into_iter().chain(rest.flatten().copied());
        ids.find_map(|id| Some(self.session(id)?.cwd.clone()))
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn focused(&self) -> Option<Sid> {
        self.tab()?.focused()
    }

    pub fn place_of(&self, id: Sid) -> Option<(usize, PaneId)> {
        self.tabs
            .iter()
            .enumerate()
            .find_map(|(i, t)| Some((i, t.pane_of(id)?)))
    }

    pub fn show_tab(&mut self, at: usize) {
        if at < self.tabs.len() && at != self.active {
            self.active = at;
            self.unsaved = true;
        }
    }

    pub fn remove_tab(&mut self, at: usize) {
        if at < self.tabs.len() {
            self.tabs.remove(at);
            if self.active > at || self.active >= self.tabs.len() {
                self.active = self.active.saturating_sub(1);
            }
            self.unsaved = true;
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() && from != to {
            let shown = self.active;
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
            self.active = if shown == from {
                to
            } else if from < shown && shown <= to {
                shown - 1
            } else if to <= shown && shown < from {
                shown + 1
            } else {
                shown
            };
            self.unsaved = true;
        }
    }

    /// Takes a session out of its pane, and the pane out of its tab.
    pub fn close_pane_of(&mut self, id: Sid) {
        if let Some((tab, pane)) = self.place_of(id) {
            self.close_pane(tab, pane);
        }
    }

    pub fn close_pane(&mut self, tab: usize, pane: PaneId) {
        self.unsaved = true;
        if self.tabs.get_mut(tab).is_some_and(|t| !t.close(pane)) {
            self.remove_tab(tab);
        }
    }

    pub fn tab_title(&self, tab: &Tab) -> String {
        if let Some(name) = &tab.name {
            return name.clone();
        }
        let shown = tab
            .focused()
            .or_else(|| tab.panes.values().flatten().next().copied());
        match shown.and_then(|id| self.session(id)) {
            Some(s) => s.title().to_string(),
            None => "empty".into(),
        }
    }

    /// The most pressing status among a tab's sessions.
    pub fn tab_status(&self, tab: &Tab) -> Option<Status> {
        let rank = |s: Status| match s {
            Status::NeedsYou => 0,
            Status::Failed(_) => 1,
            Status::Done => 2,
            Status::Working => 3,
            Status::Opening => 4,
            Status::Idle => 5,
            Status::Running => 6,
            Status::Elsewhere => 7,
            Status::Stopped => 8,
        };
        tab.panes
            .values()
            .flatten()
            .filter_map(|id| self.session(*id))
            .map(|s| s.status)
            .min_by_key(|s| rank(*s))
    }
}

#[derive(Serialize, Deserialize)]
struct SavedTab {
    name: Option<String>,
    layout: Node,
    panes: BTreeMap<PaneId, Option<Sid>>,
    focus: PaneId,
    zoom: bool,
}

#[derive(Serialize, Deserialize)]
struct SavedSession {
    id: Sid,
    shell: bool,
    claude_id: Option<String>,
    cwd: PathBuf,
    name: Option<String>,
    auto_name: Option<String>,
    since: u64,
    running: bool,
    #[serde(default)]
    fork_of: Option<String>,
    #[serde(default)]
    worktree: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SavedSpace {
    version: u32,
    id: Uuid,
    name: String,
    root: PathBuf,
    active: usize,
    last_used: u64,
    tabs: Vec<SavedTab>,
    sessions: Vec<SavedSession>,
}

const SAVE_VERSION: u32 = 1;

impl Space {
    fn to_saved(&self, waits: &dyn Fn(&Sid) -> bool) -> SavedSpace {
        SavedSpace {
            version: SAVE_VERSION,
            id: self.id,
            name: self.name.clone(),
            root: self.root.clone(),
            active: self.active,
            last_used: self.last_used,
            tabs: self
                .tabs
                .iter()
                .map(|t| SavedTab {
                    name: t.name.clone(),
                    layout: t.layout.clone(),
                    panes: t.panes.clone(),
                    focus: t.focus,
                    zoom: t.zoom,
                })
                .collect(),
            sessions: self
                .sessions
                .iter()
                .map(|s| SavedSession {
                    id: s.id,
                    // Claude started by hand in a shell comes back as a Claude session.
                    shell: s.kind == Kind::Shell && s.claude_id.is_none(),
                    claude_id: s.claude_id.clone(),
                    cwd: s.cwd.clone(),
                    name: s.name.clone(),
                    auto_name: s.auto_name.clone(),
                    since: s.since,
                    running: s.status.is_live() || s.status == Status::Elsewhere || waits(&s.id),
                    fork_of: s.fork_of.clone(),
                    worktree: s.worktree.clone(),
                })
                .collect(),
        }
    }

    /// Returns the space and the sessions that were running when it was saved.
    fn from_saved(saved: SavedSpace) -> (Self, Vec<Sid>) {
        let running = saved
            .sessions
            .iter()
            .filter(|s| s.running)
            .map(|s| s.id)
            .collect();
        let sessions: Vec<Session> = saved
            .sessions
            .into_iter()
            .map(|s| Session {
                id: s.id,
                claude_id: s.claude_id,
                name: s.name,
                auto_name: s.auto_name,
                since: s.since,
                fork_of: s.fork_of,
                worktree: s.worktree,
                ..Session::new(if s.shell { Kind::Shell } else { Kind::Claude }, s.cwd)
            })
            .collect();
        let mut tabs = Vec::new();
        for t in saved.tabs {
            let leaves = t.layout.leaves();
            let panes: BTreeMap<PaneId, Option<Sid>> = leaves
                .iter()
                .map(|p| {
                    let id = t.panes.get(p).copied().flatten();
                    (*p, id.filter(|id| sessions.iter().any(|s| s.id == *id)))
                })
                .collect();
            if panes.len() != leaves.len() {
                continue;
            }
            tabs.push(Tab {
                name: t.name,
                focus: if leaves.contains(&t.focus) {
                    t.focus
                } else {
                    leaves[0]
                },
                zoom: t.zoom,
                layout: t.layout,
                panes,
            });
        }
        let space = Self {
            id: saved.id,
            name: saved.name,
            branch: crate::git::branch(&saved.root),
            root: saved.root,
            active: saved.active.min(tabs.len().saturating_sub(1)),
            tabs,
            sessions,
            last_used: saved.last_used,
            opened: false,
            unsaved: false,
        };
        (space, running)
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self, id: Uuid) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Saves a space. `waits` tells which sessions are still to be started again.
    pub fn save(&self, space: &Space, waits: &dyn Fn(&Sid) -> bool) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.file(space.id);
        let part = path.with_extension("part");
        let mut file = std::fs::File::create(&part)?;
        file.write_all(&serde_json::to_vec_pretty(&space.to_saved(waits))?)?;
        file.sync_all()?;
        std::fs::rename(&part, &path)
    }

    pub fn remove(&self, id: Uuid) -> std::io::Result<()> {
        std::fs::remove_file(self.file(id))
    }

    /// Reads the saved spaces, and says which files it could not read.
    pub fn load(&self) -> (Vec<(Space, Vec<Sid>)>, Vec<String>) {
        let (mut spaces, mut problems) = (Vec::new(), Vec::new());
        let files = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        for path in files.map(|f| f.path()) {
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            match read_space(&path) {
                Ok(saved) => spaces.push(Space::from_saved(saved)),
                Err(e) => {
                    let text = format!("Cannot read {}: {e:#}", crate::paths::tilde(&path));
                    eprintln!("{text}");
                    problems.push(text);
                }
            }
        }
        (spaces, problems)
    }
}

fn read_space(path: &Path) -> anyhow::Result<SavedSpace> {
    #[derive(Deserialize)]
    struct Versioned {
        version: u32,
    }
    let bytes = std::fs::read(path)?;
    let Versioned { version } = serde_json::from_slice(&bytes)?;
    if version != SAVE_VERSION {
        anyhow::bail!("another version of Couplet wrote it");
    }
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> Space {
        let mut s = Space::new("demo".into(), "/tmp".into());
        for n in 0..3 {
            let mut session = Session::new(Kind::Claude, "/tmp".into());
            session.claude_id = Some(format!("c{n}"));
            s.sessions.push(session);
        }
        let ids: Vec<Sid> = s.sessions.iter().map(|x| x.id).collect();
        let mut tab = Tab::new(Some(ids[0]));
        tab.split(0, Dir::Right, Some(ids[1]));
        s.tabs = vec![tab, Tab::new(Some(ids[2])), Tab::new(None)];
        s
    }

    #[test]
    fn a_saved_space_comes_back_the_same() {
        let dir = std::env::temp_dir().join(format!("couplet-store-{}", Uuid::new_v4()));
        let store = Store::new(dir.clone());
        let mut before = space();
        before.active = 1;
        before.sessions[0].status = Status::Idle;
        let waiting = before.sessions[2].id;
        store.save(&before, &|id| *id == waiting).unwrap();
        std::fs::write(dir.join("a.json"), "{\"version\":99}").unwrap();
        std::fs::write(dir.join("b.json"), "{").unwrap();
        let (mut spaces, problems) = store.load();
        assert_eq!((spaces.len(), problems.len()), (1, 2));
        let (after, running) = spaces.pop().unwrap();
        assert_eq!(after.tabs.len(), 3);
        assert_eq!(after.active, 1);
        assert_eq!(after.tabs[0].panes, before.tabs[0].panes);
        assert_eq!(after.tabs[0].layout, before.tabs[0].layout);
        assert_eq!(after.sessions[2].claude_id.as_deref(), Some("c2"));
        assert_eq!(running, [before.sessions[0].id, waiting]);
        assert!(!after.opened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closing_the_last_pane_closes_the_tab() {
        let mut s = space();
        s.active = 2;
        let id = s.sessions[2].id;
        s.close_pane_of(id);
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active, 1);
        let id = s.sessions[1].id;
        s.close_pane_of(id);
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.tabs[0].focus, 0);
    }

    #[test]
    fn moving_a_tab_keeps_the_shown_tab_shown() {
        for shown in 0..3 {
            for from in 0..3 {
                for to in 0..3 {
                    let mut s = space();
                    for (i, t) in s.tabs.iter_mut().enumerate() {
                        t.name = Some(i.to_string());
                    }
                    s.active = shown;
                    s.move_tab(from, to);
                    let name = s.tabs[s.active].name.clone().unwrap();
                    assert_eq!(name, shown.to_string(), "{from} to {to}");
                }
            }
        }
    }
}

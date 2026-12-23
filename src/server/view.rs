use std::path::PathBuf;
use std::time::{Duration, Instant};

use alacritty_terminal::term::search::Match;
use ratatui::layout::Rect;
use uuid::Uuid;

use crate::actions::Action;
use crate::claude::Saved;
use crate::layout::{Divider, PaneId};
use crate::proto::Rgb;
use crate::session::{Session, Sid, Status};
use crate::space::{Space, Tab};

const MENU_DELAY: Duration = Duration::from_millis(350);

/// What a click, a menu row or a confirmed question does.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Act(Action),
    GoTab(usize),
    CloseTab(usize),
    Show(Sid),
    /// Ends the Claude process outside cmux that has the conversation, and opens it here.
    TakeOver(Sid),
    /// The same, after the person agreed to stop its work.
    TakeOverNow(Sid),
    Stop(Sid),
    Remove(Sid),
    RenameSession(Sid),
    SplitWith(Sid),
    SessionMenu(Sid),
    ClosePane(PaneId),
    OpenSpace(Uuid),
    RenameSpace(Uuid),
    DeleteSpace(Uuid),
    OpenSaved(Vec<Saved>),
    ToggleStopped,
    StopServer,
    CloseOverlay,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    Run(Cmd),
    Tab(usize),
    TabStrip,
    SideRow(Sid),
    SideList,
    SideSearch,
    /// A pane and the part of it that belongs to its program.
    Pane(PaneId, Rect),
    Divider(Divider),
    Row(usize),
    Dialog,
    Outside,
}

pub struct Row {
    pub group: String,
    pub key: String,
    pub label: String,
    pub note: String,
    pub cmd: Cmd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Keys,
    Spaces,
    Saved,
    Menu,
}

pub struct List {
    pub kind: ListKind,
    pub title: String,
    /// A line under the title.
    pub about: String,
    pub query: String,
    pub rows: Vec<Row>,
    /// Position among the rows that match the query.
    pub at: usize,
    pub scroll: usize,
    pub loading: bool,
    /// Saved conversations to open together.
    pub marked: Vec<Saved>,
}

impl List {
    pub fn new(kind: ListKind, title: impl Into<String>, rows: Vec<Row>) -> Self {
        Self {
            kind,
            title: title.into(),
            about: String::new(),
            query: String::new(),
            rows,
            at: 0,
            scroll: 0,
            loading: false,
            marked: Vec::new(),
        }
    }

    /// Marks the chosen conversation, or takes its mark away.
    pub fn mark(&mut self) {
        let Some(Cmd::OpenSaved(saved)) = self.chosen().map(|r| &r.cmd) else {
            return;
        };
        for s in saved.clone() {
            match self.marked.iter().position(|m| m.id == s.id) {
                Some(i) => drop(self.marked.remove(i)),
                None => self.marked.push(s),
            }
        }
    }

    pub fn is_marked(&self, row: &Row) -> bool {
        matches!(&row.cmd, Cmd::OpenSaved(saved)
            if saved.iter().any(|s| self.marked.iter().any(|m| m.id == s.id)))
    }

    pub fn matches(&self) -> Vec<usize> {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect();
        (0..self.rows.len())
            .filter(|i| {
                let r = &self.rows[*i];
                let text = format!("{} {} {} {}", r.label, r.group, r.key, r.note).to_lowercase();
                words.iter().all(|w| text.contains(w))
            })
            .collect()
    }

    pub fn chosen(&self) -> Option<&Row> {
        self.matches().get(self.at).map(|i| &self.rows[*i])
    }

    pub fn step(&mut self, by: isize) {
        let last = self.matches().len().saturating_sub(1);
        self.at = self.at.saturating_add_signed(by).min(last);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    RenameTab(usize),
    RenameSession(Sid),
    RenameSpace(Uuid),
    NewSpace,
    SessionIn,
    /// In the repository that holds this folder.
    Worktree(PathBuf),
}

pub enum Overlay {
    List(List),
    Prompt {
        title: String,
        text: String,
        purpose: Purpose,
    },
    Confirm {
        text: String,
        yes: Cmd,
        /// The answer pointed at: yes, then no.
        at: usize,
    },
    /// Searches what a session has printed.
    Find {
        sid: Sid,
        text: String,
        /// The place last found.
        last: Option<Match>,
    },
}

/// How one client sees its space.
pub struct View {
    pub cols: u16,
    pub rows: u16,
    pub space: Uuid,
    /// Unset until the person decides, then the width of the terminal does.
    pub sidebar: Option<bool>,
    pub side_focus: bool,
    pub side_at: usize,
    /// The row at `side_at`, to find it again when the list changes.
    side_pick: Option<SideItem>,
    pub side_scroll: usize,
    pub side_query: String,
    pub stopped_open: bool,
    pub tab_scroll: usize,
    pub tab_seen: usize,
    pub prefix: bool,
    /// When the prefix lapses after a key that may be pressed again.
    pub prefix_until: Option<Instant>,
    /// When to show the commands, for someone who stops after the prefix.
    pub menu_at: Option<Instant>,
    pub menu: bool,
    pub overlay: Option<Overlay>,
    pub pointer: (u16, u16),
    pub toast: Option<(String, Instant)>,
    pub hits: Vec<(Rect, Hit)>,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub cwd: PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SideItem {
    Session(Sid),
    /// Opens the list of stopped sessions in no tab, with their number.
    Stopped(usize),
}

pub struct Areas {
    pub side: Option<Rect>,
    pub tabs: Rect,
    pub body: Rect,
    pub footer: Rect,
}

impl View {
    pub fn new(cols: u16, rows: u16, space: Uuid, cwd: PathBuf) -> Self {
        Self {
            cols,
            rows,
            space,
            sidebar: None,
            side_focus: false,
            side_at: 0,
            side_pick: None,
            side_scroll: 0,
            side_query: String::new(),
            stopped_open: false,
            tab_scroll: 0,
            tab_seen: usize::MAX,
            prefix: false,
            prefix_until: None,
            menu_at: None,
            menu: false,
            overlay: None,
            pointer: (u16::MAX, u16::MAX),
            toast: None,
            hits: Vec::new(),
            fg: None,
            bg: None,
            cwd,
        }
    }

    /// Starts or ends waiting for the key after the prefix.
    pub fn set_prefix(&mut self, on: bool) {
        self.prefix = on;
        self.prefix_until = None;
        self.menu_at = on.then(|| Instant::now() + MENU_DELAY);
        self.menu = false;
    }

    /// Points at the row of `items` that was picked before.
    pub fn find_side_row(&mut self, items: &[SideItem]) {
        let same = |i: &SideItem| match (i, self.side_pick) {
            (SideItem::Stopped(_), Some(SideItem::Stopped(_))) => true,
            (i, pick) => Some(*i) == pick,
        };
        let at = items.iter().position(same).unwrap_or(self.side_at);
        self.pick_side_row(items, at);
    }

    pub fn pick_side_row(&mut self, items: &[SideItem], at: usize) {
        self.side_at = at.min(items.len().saturating_sub(1));
        self.side_pick = items.get(self.side_at).copied();
    }

    /// Moves the keyboard to the sidebar, starting at the session `on`.
    pub fn focus_side(&mut self, on: Option<Sid>) {
        self.side_focus = true;
        self.side_at = 0;
        self.side_pick = on.map(SideItem::Session);
    }

    pub fn search_side(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.side_query);
        self.side_at = 0;
        self.side_pick = None;
    }

    pub fn sidebar_shown(&self) -> bool {
        self.sidebar.unwrap_or(self.cols >= 100) && self.cols >= 50
    }

    pub fn areas(&self) -> Areas {
        let (cols, rows) = (self.cols, self.rows);
        let side = self.sidebar_shown().then(|| (cols / 4).clamp(28, 44));
        let left = side.map_or(0, |w| w + 1);
        let tabs = 1;
        // The sidebar has the footer in it.
        let footer = if side.is_some() { 0 } else { rows.min(1) };
        let width = cols.saturating_sub(left);
        Areas {
            side: side.map(|w| Rect::new(0, 0, w, rows)),
            tabs: Rect::new(left, 0, width, tabs.min(rows)),
            body: Rect::new(left, tabs, width, rows.saturating_sub(tabs + footer)),
            footer: Rect::new(0, rows - footer, cols, footer),
        }
    }

    pub fn hit(&self, x: u16, y: u16) -> Option<&Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains((x, y).into()))
            .map(|(_, h)| h)
    }

    pub fn side_items(&self, space: &Space) -> Vec<SideItem> {
        let query = self.side_query.to_lowercase();
        let mut found: Vec<&Session> = space
            .sessions
            .iter()
            .filter(|s| s.title().to_lowercase().contains(&query))
            .collect();
        found.sort_by_key(|s| Status::GROUPS.iter().position(|g| *g == s.status.group()));
        let (stopped, main): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|s| s.status == Status::Stopped && space.place_of(s.id).is_none());
        let items = |v: Vec<&Session>| v.into_iter().map(|s| SideItem::Session(s.id)).collect();
        let (mut main, stopped): (Vec<_>, Vec<_>) = (items(main), items(stopped));
        if !stopped.is_empty() {
            main.push(SideItem::Stopped(stopped.len()));
            if self.stopped_open || !query.is_empty() {
                main.extend(stopped.into_iter().rev());
            }
        }
        main
    }
}

pub fn pane_rects(tab: &Tab, body: Rect) -> Vec<(PaneId, Rect)> {
    if tab.zoom {
        vec![(tab.focus, body)]
    } else {
        tab.layout.rects(body)
    }
}

/// The part of a pane below its title and beside the line to its right.
pub fn inner(r: Rect, body: Rect) -> Rect {
    let line = u16::from(r.right() < body.right() && r.width > 1);
    let title = u16::from(r.height > 2);
    Rect::new(r.x, r.y + title, r.width - line, r.height - title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Dir, Node};

    fn view() -> View {
        View::new(120, 40, Uuid::nil(), PathBuf::new())
    }

    #[test]
    fn the_picked_session_stays_picked_when_the_list_changes_order() {
        let (a, b) = (
            SideItem::Session(Uuid::from_u128(1)),
            SideItem::Session(Uuid::from_u128(2)),
        );
        let mut v = view();
        v.pick_side_row(&[a, b, SideItem::Stopped(1)], 1);
        v.find_side_row(&[b, a, SideItem::Stopped(1)]);
        assert_eq!(v.side_at, 0);
        v.pick_side_row(&[b, a, SideItem::Stopped(1)], usize::MAX);
        v.find_side_row(&[b, SideItem::Stopped(2)]);
        assert_eq!(v.side_at, 1);
        v.find_side_row(&[]);
        assert_eq!(v.side_at, 0);
    }

    #[test]
    fn programs_do_not_cover_titles_or_lines() {
        let body = Rect::new(30, 1, 90, 38);
        let mut layout = Node::Leaf(1);
        layout.split(1, 2, Dir::Right);
        layout.split(2, 3, Dir::Down);
        let rects = layout.rects(body);
        for (_, r) in &rects {
            let area = inner(*r, body);
            assert_eq!(area.y, r.y + 1);
            assert!(rects.iter().all(|(_, o)| o == r || !o.intersects(area)));
        }
        for d in layout.dividers(body) {
            for (_, r) in &rects {
                assert!(!inner(*r, body).intersects(d.hit));
            }
        }
    }
}

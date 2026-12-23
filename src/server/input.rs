use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, viewport_to_point};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use super::view::{Cmd, Hit, ListKind, Overlay, SideItem};
use super::{Drag, Server};
use crate::actions::Action;
use crate::keys::{self, Chord};
use crate::layout::Axis;
use crate::session::{Live, Search, Sid, Status};

const WHEEL: i32 = 3;

impl Server {
    pub(super) fn input(&mut self, cid: u64, event: Event) {
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        let Some(v) = &mut c.view else { return };
        if c.leaving.is_some() {
            return;
        }
        // The size of the client in use decides the size of the panes.
        let took_over = !matches!(event, Event::FocusLost | Event::Mouse(_));
        if took_over {
            c.last_input = Instant::now();
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(cid, key),
            Event::Key(_) => {}
            Event::Mouse(mouse) => self.mouse(cid, mouse),
            Event::Paste(text) => self.paste(cid, &text),
            Event::Resize(cols, rows) => {
                (v.cols, v.rows) = (cols, rows);
                c.drawn = None;
                self.layout_changed = true;
                self.redraw();
            }
            Event::FocusGained => {
                c.focused = true;
                self.layout_changed |= self.clients.len() > 1;
            }
            Event::FocusLost => c.focused = false,
        }
    }

    fn key(&mut self, cid: u64, key: KeyEvent) {
        let chord = Chord::from(&key);
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        let Some(v) = &mut c.view else { return };
        c.dirty = true;
        if v.overlay.is_some() {
            return self.overlay_key(cid, chord);
        }
        if v.prefix {
            let repeating = v.prefix_until.is_some();
            v.set_prefix(false);
            if chord == self.config.prefix {
                return self.pane_key(cid, &key);
            }
            if chord.code == KeyCode::Esc {
                return;
            }
            if let KeyCode::Char(n @ '0'..='9') = chord.code
                && chord.mods.is_empty()
            {
                let tab = (n as usize + 9 - '0' as usize) % 10;
                return self.run(cid, Cmd::GoTab(tab));
            }
            match self.config.action(chord) {
                Some(action) => return self.run(cid, Cmd::Act(action)),
                None if !repeating => {
                    let text = format!("{} {chord} does nothing", self.config.prefix);
                    return self.toast(cid, text);
                }
                None => {}
            }
        }
        let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) else {
            return;
        };
        if chord == self.config.prefix {
            v.set_prefix(true);
            return;
        }
        if let KeyCode::Char(n @ '1'..='9') = chord.code
            && chord.mods == KeyModifiers::ALT
        {
            return self.run(cid, Cmd::GoTab(n as usize - '1' as usize));
        }
        if let Some(action) = self.config.shortcut(chord) {
            return self.run(cid, Cmd::Act(action));
        }
        if v.side_focus {
            return self.side_key(cid, chord);
        }
        self.pane_key(cid, &key);
    }

    fn view_focus(&self, cid: u64) -> Option<(usize, Option<Sid>)> {
        let v = self.clients.get(&cid)?.view.as_ref()?;
        let at = self.space_at(v.space)?;
        Some((at, self.spaces[at].focused()))
    }

    fn pane_key(&mut self, cid: u64, key: &KeyEvent) {
        let Some((at, shown)) = self.view_focus(cid) else {
            return;
        };
        let chord = Chord::from(key);
        let Some(s) = shown.and_then(|sid| self.spaces[at].session_mut(sid)) else {
            let action = match chord.code {
                _ if !chord.mods.is_empty() => return,
                KeyCode::Enter | KeyCode::Char('a') => Action::NewSession,
                KeyCode::Char('s') => Action::SavedSessions,
                KeyCode::Char('c' | '$') => Action::NewShell,
                KeyCode::Char('w') => Action::Spaces,
                KeyCode::Char('x') => Action::ClosePane,
                _ => return,
            };
            return self.run(cid, Cmd::Act(action));
        };
        let sid = s.id;
        if !s.status.is_live() {
            return match chord.code {
                KeyCode::Enter if s.status == Status::Elsewhere => {
                    self.run(cid, Cmd::TakeOver(sid))
                }
                KeyCode::Enter => self.run(cid, Cmd::Show(sid)),
                KeyCode::Char('x') => self.run(cid, Cmd::Act(Action::ClosePane)),
                _ => {}
            };
        }
        if let Some(live) = &mut s.live {
            let bytes = keys::encode_key(key, live.mode());
            if !bytes.is_empty() {
                live.term.selection = None;
                live.scroll(Scroll::Bottom);
                live.write(bytes);
            }
        }
    }

    fn paste(&mut self, cid: u64, text: &str) {
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        c.dirty = true;
        let line = || text.chars().filter(|c| !c.is_control());
        if let Some(v) = &mut c.view {
            v.set_prefix(false);
            match &mut v.overlay {
                Some(Overlay::Prompt { text, .. }) => return text.extend(line()),
                Some(Overlay::List(list)) => return list.query.extend(line()),
                Some(Overlay::Confirm { .. }) => return,
                Some(Overlay::Find { text, .. }) => {
                    text.extend(line());
                    return self.find(cid, Search::Again);
                }
                None if v.side_focus => return v.search_side(|q| q.extend(line())),
                None => {}
            }
        }
        if let Some((at, Some(sid))) = self.view_focus(cid)
            && let Some(live) = self.spaces[at]
                .session_mut(sid)
                .and_then(|s| s.live.as_mut())
        {
            live.scroll(Scroll::Bottom);
            live.write(keys::encode_paste(text, live.mode()));
        }
    }

    fn side_key(&mut self, cid: u64, chord: Chord) {
        let Some(at) = self.view_focus(cid).map(|(at, _)| at) else {
            return;
        };
        let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) else {
            return;
        };
        let items = v.side_items(&self.spaces[at]);
        v.find_side_row(&items);
        match chord.code {
            KeyCode::Up => v.pick_side_row(&items, v.side_at.saturating_sub(1)),
            KeyCode::Down => v.pick_side_row(&items, v.side_at + 1),
            KeyCode::Home => v.pick_side_row(&items, 0),
            KeyCode::End => v.pick_side_row(&items, usize::MAX),
            KeyCode::Esc if !v.side_query.is_empty() => v.search_side(String::clear),
            KeyCode::Esc | KeyCode::Tab => v.side_focus = false,
            KeyCode::Backspace => v.search_side(|q| {
                q.pop();
            }),
            KeyCode::Enter | KeyCode::Right | KeyCode::Left => match items.get(v.side_at) {
                Some(SideItem::Stopped(_)) => v.stopped_open = !v.stopped_open,
                Some(SideItem::Session(sid)) => {
                    let cmd = match chord.code {
                        KeyCode::Enter => Cmd::Show(*sid),
                        KeyCode::Right => Cmd::SessionMenu(*sid),
                        _ => return,
                    };
                    v.search_side(String::clear);
                    self.run(cid, cmd);
                }
                None => {}
            },
            KeyCode::Char(c) if chord.mods.is_empty() => v.search_side(|q| q.push(c)),
            _ => {}
        }
    }

    fn overlay_key(&mut self, cid: u64, chord: Chord) {
        let Some(v) = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut()) else {
            return;
        };
        let Some(overlay) = &mut v.overlay else {
            return;
        };
        if let Overlay::Find { text, .. } = overlay {
            let search = match chord.code {
                KeyCode::Enter | KeyCode::Up => Search::Older,
                KeyCode::Down => Search::Newer,
                KeyCode::Backspace => {
                    text.pop();
                    Search::Again
                }
                KeyCode::Char('u') if chord.mods == KeyModifiers::CONTROL => {
                    text.clear();
                    Search::Again
                }
                KeyCode::Char(c) if chord.mods.is_empty() => {
                    text.push(c);
                    Search::Again
                }
                KeyCode::Esc => return self.end_find(cid),
                _ if chord == self.config.prefix => return self.end_find(cid),
                _ => return,
            };
            return self.find(cid, search);
        }
        if chord.code == KeyCode::Esc || chord == self.config.prefix {
            v.overlay = None;
            return;
        }
        let ctrl = chord.mods == KeyModifiers::CONTROL;
        let plain = chord.mods.is_empty();
        match overlay {
            Overlay::Confirm { yes, at, .. } => match chord.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Tab => *at = 1 - *at,
                KeyCode::Enter if *at == 1 => v.overlay = None,
                KeyCode::Enter => {
                    let cmd = yes.clone();
                    self.run(cid, cmd);
                }
                KeyCode::Char('y' | '1') if plain => {
                    let cmd = yes.clone();
                    self.run(cid, cmd);
                }
                KeyCode::Char('n' | '2') if plain => v.overlay = None,
                _ => {}
            },
            Overlay::Find { .. } => {}
            Overlay::Prompt { text, purpose, .. } => match chord.code {
                KeyCode::Enter => {
                    let (purpose, text) = (purpose.clone(), std::mem::take(text));
                    self.submit(cid, purpose, text);
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char('u') if ctrl => text.clear(),
                KeyCode::Char('w') if ctrl => {
                    let trimmed = text.trim_end_matches(['/', ' ']);
                    let end = trimmed.rfind(['/', ' ']).map_or(0, |i| i + 1);
                    text.truncate(end);
                }
                KeyCode::Char(c) if chord.mods.is_empty() => text.push(c),
                _ => {}
            },
            Overlay::List(list) => {
                let space = match list.chosen().map(|r| &r.cmd) {
                    Some(Cmd::OpenSpace(id)) => Some(*id),
                    _ => None,
                };
                match chord.code {
                    KeyCode::Up => list.step(-1),
                    KeyCode::Down => list.step(1),
                    KeyCode::PageUp => list.step(-10),
                    KeyCode::PageDown => list.step(10),
                    KeyCode::Char('p') if ctrl => list.step(-1),
                    KeyCode::Char('n') if ctrl && list.kind == ListKind::Spaces => {
                        self.ask_new_space(cid)
                    }
                    KeyCode::Char('n') if ctrl => list.step(1),
                    KeyCode::Char('r') if ctrl => {
                        if let Some(id) = space {
                            self.run(cid, Cmd::RenameSpace(id));
                        }
                    }
                    KeyCode::Char('d') if ctrl => {
                        if let Some(id) = space {
                            self.ask_delete(cid, id);
                        }
                    }
                    KeyCode::Char('u') if ctrl => list.query.clear(),
                    KeyCode::Char(n @ '1'..='9') if plain && list.kind == ListKind::Menu => {
                        let row = list.rows.get(n as usize - '1' as usize);
                        if let Some(cmd) = row.map(|r| r.cmd.clone()) {
                            self.run(cid, cmd);
                        }
                    }
                    KeyCode::Tab if list.kind == ListKind::Saved => {
                        list.mark();
                        list.step(1);
                    }
                    KeyCode::Enter if !list.marked.is_empty() => {
                        let marked = std::mem::take(&mut list.marked);
                        self.run(cid, Cmd::OpenSaved(marked));
                    }
                    KeyCode::Enter => {
                        if let Some(cmd) = list.chosen().map(|r| r.cmd.clone()) {
                            self.run(cid, cmd);
                        }
                    }
                    KeyCode::Backspace => {
                        list.query.pop();
                        list.at = 0;
                    }
                    KeyCode::Char(c) if plain && list.kind != ListKind::Menu => {
                        // A leading slash only says that a search follows.
                        if c != '/' || !list.query.is_empty() {
                            list.query.push(c);
                            list.at = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn mouse(&mut self, cid: u64, ev: MouseEvent) {
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        let Some(v) = &mut c.view else { return };
        let (x, y) = (ev.column, ev.row);
        let before = v.hit(v.pointer.0, v.pointer.1).cloned();
        v.pointer = (x, y);
        let hit = v.hit(x, y).cloned();
        if matches!(ev.kind, MouseEventKind::Down(_)) {
            c.last_input = Instant::now();
            if v.prefix && hit != Some(Hit::Dialog) {
                v.set_prefix(false);
                c.dirty = true;
            }
        }

        if v.overlay.is_some() {
            return self.overlay_mouse(cid, ev, hit);
        }
        match ev.kind {
            MouseEventKind::Drag(MouseButton::Left) if c.drag.is_some() => {
                return self.drag(cid, ev);
            }
            MouseEventKind::Up(MouseButton::Left) if c.drag.is_some() => {
                c.dirty = true;
                return self.drop(cid, ev, hit);
            }
            _ => {}
        }
        let lit = |h: &Option<Hit>| {
            matches!(
                h,
                Some(
                    Hit::SideRow(_) | Hit::Tab(_) | Hit::Run(Cmd::CloseTab(_) | Cmd::ToggleStopped)
                )
            )
        };
        c.dirty |= before != hit && (lit(&before) || lit(&hit));

        let wheel = match ev.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => 0,
        };
        let press = match ev.kind {
            MouseEventKind::Down(b) => Some(b),
            _ => None,
        };
        match hit {
            Some(Hit::Pane(pane, area)) => {
                if press.is_some() {
                    v.side_focus = false;
                    c.dirty = true;
                    if let Some(at) = self.space_of_client(cid)
                        && let Some(t) = self.spaces[at].tab_mut()
                        && t.panes.contains_key(&pane)
                    {
                        t.focus = pane;
                        self.spaces[at].unsaved = true;
                    }
                }
                self.pane_mouse(cid, ev, pane, area);
            }
            Some(Hit::Divider(d)) if press == Some(MouseButton::Left) => {
                let axis = d.axis;
                c.drag = Some(Drag::Divider(d));
                c.dirty = true;
                v.side_focus = false;
                // The line between stacked panes holds the title of the lower one.
                let title = v.hits.iter().rev().find_map(|(r, h)| match h {
                    Hit::Pane(pane, _) if r.contains((x, y).into()) => Some(*pane),
                    _ => None,
                });
                let title = title.filter(|_| axis == Axis::Column);
                if let Some(at) = self.space_of_client(cid)
                    && let Some(t) = self.spaces[at].tab_mut()
                    && let Some(pane) = title.filter(|p| t.panes.contains_key(p))
                {
                    t.focus = pane;
                    self.touch(at);
                }
            }
            Some(Hit::Tab(tab)) if press.is_some() => {
                if press == Some(MouseButton::Middle) {
                    return self.run(cid, Cmd::CloseTab(tab));
                }
                c.drag = Some(Drag::Tab(tab));
                self.run(cid, Cmd::GoTab(tab));
                if press == Some(MouseButton::Right) {
                    self.run(cid, Cmd::Act(Action::RenameTab));
                }
            }
            Some(Hit::Tab(_) | Hit::TabStrip) if wheel != 0 => {
                v.tab_scroll = v.tab_scroll.saturating_add_signed(wheel);
                c.dirty = true;
            }
            Some(Hit::Run(cmd)) if press == Some(MouseButton::Left) => self.run(cid, cmd),
            Some(Hit::SideRow(sid)) if press == Some(MouseButton::Left) => {
                c.drag = Some(Drag::Session(sid));
            }
            Some(Hit::SideRow(sid)) if press.is_some() => self.run(cid, Cmd::SessionMenu(sid)),
            Some(Hit::SideSearch) if press.is_some() => {
                v.focus_side(None);
                c.dirty = true;
            }
            Some(Hit::SideRow(_) | Hit::SideList | Hit::Run(Cmd::ToggleStopped)) if wheel != 0 => {
                v.side_scroll = v.side_scroll.saturating_add_signed(wheel);
                v.side_focus = false;
                c.dirty = true;
            }
            _ => {}
        }
    }

    fn space_of_client(&self, cid: u64) -> Option<usize> {
        self.view_focus(cid).map(|(at, _)| at)
    }

    fn find(&mut self, cid: u64, search: Search) {
        let view = self.clients.get(&cid).and_then(|c| c.view.as_ref());
        let Some(Overlay::Find { sid, text, .. }) = view.and_then(|v| v.overlay.as_ref()) else {
            return;
        };
        let (sid, text) = (*sid, text.clone());
        let live = self.session_mut(sid).and_then(|s| s.live.as_mut());
        let hit = live.is_some_and(|live| live.find(&text, search));
        let view = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut());
        if let Some(Overlay::Find { found, .. }) = view.and_then(|v| v.overlay.as_mut()) {
            *found = hit;
        }
        self.redraw();
    }

    /// Ends searches in sessions their client no longer shows.
    pub(super) fn end_stray_finds(&mut self) {
        let stray: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, c)| {
                let Some(v) = &c.view else { return false };
                let Some(Overlay::Find { sid, .. }) = &v.overlay else {
                    return false;
                };
                let shown = self
                    .space_at(v.space)
                    .is_some_and(|at| self.on_screen(at, *sid));
                !shown || self.session(*sid).is_none_or(|s| s.live.is_none())
            })
            .map(|(cid, _)| *cid)
            .collect();
        for cid in stray {
            self.end_find(cid);
        }
    }

    pub(super) fn end_find(&mut self, cid: u64) {
        let view = self.clients.get_mut(&cid).and_then(|c| c.view.as_mut());
        let find = |o: &mut Overlay| matches!(o, Overlay::Find { .. });
        let overlay = view.and_then(|v| v.overlay.take_if(find));
        if let Some(Overlay::Find { sid, .. }) = overlay
            && let Some(live) = self.session_mut(sid).and_then(|s| s.live.as_mut())
        {
            live.term.selection = None;
            live.scroll(Scroll::Bottom);
        }
        self.redraw();
    }

    fn overlay_mouse(&mut self, cid: u64, ev: MouseEvent, hit: Option<Hit>) {
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        let Some(overlay) = c.view.as_mut().and_then(|v| v.overlay.as_mut()) else {
            return;
        };
        let press = matches!(ev.kind, MouseEventKind::Down(_));
        if let Overlay::Find { .. } = overlay {
            if press {
                self.end_find(cid);
            }
            return;
        }
        if let Overlay::List(list) = overlay {
            c.dirty = true;
            match (ev.kind, &hit) {
                (MouseEventKind::ScrollUp, _) => return list.step(-(WHEEL as isize)),
                (MouseEventKind::ScrollDown, _) => return list.step(WHEEL as isize),
                (MouseEventKind::Moved, Some(Hit::Row(at))) => list.at = *at,
                (_, Some(Hit::Row(at))) if press => {
                    list.at = *at;
                    if let Some(cmd) = list.chosen().map(|r| r.cmd.clone()) {
                        self.run(cid, cmd);
                    }
                    return;
                }
                _ => {}
            }
        }
        match hit {
            Some(Hit::Run(cmd)) if press => self.run(cid, cmd),
            Some(Hit::Outside) if press => self.set_overlay(cid, None),
            _ => {}
        }
    }

    fn pane_mouse(&mut self, cid: u64, ev: MouseEvent, pane: u32, area: Rect) {
        let Some(at) = self.space_of_client(cid) else {
            return;
        };
        let sid = self.spaces[at]
            .tab()
            .and_then(|t| t.panes.get(&pane).copied().flatten());
        let Some(sid) = sid else { return };
        let Some(live) = self.spaces[at]
            .session_mut(sid)
            .and_then(|s| s.live.as_mut())
        else {
            return;
        };
        let inside = area.contains((ev.column, ev.row).into());
        let (x, y) = within(area, ev.column, ev.row);
        let mode = live.mode();
        let left = ev.kind == MouseEventKind::Down(MouseButton::Left);
        if mode.intersects(TermMode::MOUSE_MODE) && !ev.modifiers.contains(KeyModifiers::SHIFT) {
            if inside && let Some(bytes) = keys::encode_mouse(&ev, x, y, mode) {
                live.write(bytes);
                if left && let Some(c) = self.clients.get_mut(&cid) {
                    c.drag = Some(Drag::Program(sid, area));
                }
            }
            return;
        }
        match ev.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = ev.kind == MouseEventKind::ScrollUp;
                if mode.contains(TermMode::ALT_SCREEN) {
                    if mode.contains(TermMode::ALTERNATE_SCROLL) {
                        let code = if up { KeyCode::Up } else { KeyCode::Down };
                        let key = KeyEvent::new(code, KeyModifiers::NONE);
                        live.write(keys::encode_key(&key, mode).repeat(WHEEL as usize));
                    }
                } else {
                    live.scroll(Scroll::Delta(if up { WHEEL } else { -WHEEL }));
                }
            }
            _ if left && inside => {
                let Some(c) = self.clients.get_mut(&cid) else {
                    return;
                };
                let (when, cx, cy, n) = c.click;
                let again =
                    when.elapsed() < Duration::from_millis(400) && (cx, cy) == (ev.column, ev.row);
                let n = if again { n % 3 + 1 } else { 1 };
                c.click = (Instant::now(), ev.column, ev.row, n);
                let kind = match n {
                    1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                live.term.selection = Some(Selection::new(kind, cell_at(live, x, y), Side::Left));
                if n > 1
                    && let Some(selection) = &mut live.term.selection
                {
                    selection.include_all();
                }
                c.drag = Some(Drag::Select(sid, area));
            }
            _ => return,
        }
        self.redraw();
    }

    fn drag(&mut self, cid: u64, ev: MouseEvent) {
        let at = self.space_of_client(cid);
        let Some(c) = self.clients.get_mut(&cid) else {
            return;
        };
        let (Some(at), Some(drag)) = (at, &mut c.drag) else {
            return;
        };
        match drag {
            Drag::Divider(d) => {
                let share = match d.axis {
                    Axis::Row => (ev.column.saturating_sub(d.area.x) + 1, d.area.width),
                    Axis::Column => (ev.row.saturating_sub(d.area.y), d.area.height),
                };
                let path = d.path.clone();
                if let Some(t) = self.spaces[at].tab_mut() {
                    t.layout
                        .set_ratio(&path, share.0 as f32 / share.1.max(1) as f32);
                }
                self.layout_changed = true;
                self.touch(at);
            }
            Drag::Tab(from) => {
                let over = c.view.as_ref().and_then(|v| v.hit(ev.column, ev.row));
                if let Some(Hit::Tab(to)) = over
                    && to != from
                {
                    let (start, to) = (*from, *to);
                    *from = to;
                    self.spaces[at].move_tab(start, to);
                    self.touch(at);
                }
            }
            Drag::Session(_) => {}
            Drag::Select(sid, area) => {
                let (sid, area) = (*sid, *area);
                let (x, y) = within(area, ev.column, ev.row);
                if let Some(live) = self.session_mut(sid).and_then(|s| s.live.as_mut()) {
                    if ev.row < area.y {
                        live.scroll(Scroll::Delta(1));
                    } else if ev.row >= area.bottom() {
                        live.scroll(Scroll::Delta(-1));
                    }
                    let point = cell_at(live, x, y);
                    if let Some(selection) = &mut live.term.selection {
                        selection.update(point, Side::Right);
                    }
                }
                self.redraw();
            }
            Drag::Program(sid, area) => {
                let (sid, area) = (*sid, *area);
                self.forward(sid, area, ev);
            }
        }
    }

    fn forward(&mut self, sid: Sid, area: Rect, ev: MouseEvent) {
        let (x, y) = within(area, ev.column, ev.row);
        if let Some(live) = self.session_mut(sid).and_then(|s| s.live.as_mut())
            && let Some(bytes) = keys::encode_mouse(&ev, x, y, live.mode())
        {
            live.write(bytes);
        }
    }

    fn drop(&mut self, cid: u64, ev: MouseEvent, hit: Option<Hit>) {
        let at = self.space_of_client(cid);
        let drag = self.clients.get_mut(&cid).and_then(|c| c.drag.take());
        let (Some(at), Some(drag)) = (at, drag) else {
            return;
        };
        match (drag, hit) {
            (Drag::Session(sid), Some(Hit::SideRow(over))) if over == sid => {
                self.run(cid, Cmd::Show(sid));
            }
            (Drag::Session(sid), Some(Hit::Pane(pane, _))) => {
                self.split_with(cid, at, sid, Some(pane));
            }
            (Drag::Program(sid, area), _) => self.forward(sid, area, ev),
            (Drag::Select(sid, _), _) => {
                let live = self.session_mut(sid).and_then(|s| s.live.as_mut());
                let text = live.and_then(|l| {
                    let text = l.term.selection_to_string().filter(|t| !t.is_empty());
                    if text.is_none() {
                        l.term.selection = None;
                    }
                    text
                });
                if let Some(text) = text {
                    if let Some(c) = self.clients.get_mut(&cid) {
                        c.copy = Some(text);
                    }
                    self.toast(cid, "Copied");
                }
                self.redraw();
            }
            _ => {}
        }
    }
}

fn within(area: Rect, x: u16, y: u16) -> (u16, u16) {
    (
        x.saturating_sub(area.x).min(area.width.saturating_sub(1)),
        y.saturating_sub(area.y).min(area.height.saturating_sub(1)),
    )
}

fn cell_at(live: &Live, x: u16, y: u16) -> Point {
    viewport_to_point(live.scrolled(), Point::new(y as usize, Column(x as usize)))
}

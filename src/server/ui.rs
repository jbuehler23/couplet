use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color as TermColor, CursorShape, NamedColor};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::line;

use super::view::{Cmd, Hit, List, ListKind, Overlay, Purpose, SideItem, View, inner, pane_rects};
use crate::actions::{ACTIONS, Action};
use crate::config::Config;
use crate::frame::{Cursor, Frame};
use crate::glyphs;
use crate::layout::Dir;
use crate::proto::Rgb;
use crate::session::{Kind, Live, Session, Status};
use crate::space::Space;

pub struct Scene<'a> {
    pub space: &'a Space,
    /// Sessions in every space that need the person.
    pub waiting: usize,
    pub config: &'a Config,
    pub now: u64,
    pub beat: usize,
}

struct Theme {
    accent: Color,
    select: Color,
    needs: Color,
    good: Color,
    bad: Color,
    faint: Style,
    line: Style,
    faded: Color,
}

impl Theme {
    fn new(accent: Rgb, fg: Option<Rgb>, bg: Option<Rgb>) -> Self {
        let mix = |part: f32, fallback: u8| match (fg, bg) {
            (Some(f), Some(b)) => {
                let m = |f: u8, b: u8| (b as f32 + (f as f32 - b as f32) * part) as u8;
                Color::Rgb(m(f.0, b.0), m(f.1, b.1), m(f.2, b.2))
            }
            _ => Color::Indexed(fallback),
        };
        let light = bg.is_some_and(|(r, g, b)| r as u32 + g as u32 + b as u32 > 384);
        let pick = |dark: Rgb, bright: Rgb| {
            let (r, g, b) = if light { bright } else { dark };
            Color::Rgb(r, g, b)
        };
        Self {
            accent: Color::Rgb(accent.0, accent.1, accent.2),
            select: pick((177, 185, 249), (87, 105, 247)),
            needs: pick((255, 193, 7), (150, 108, 30)),
            good: pick((78, 186, 101), (44, 122, 57)),
            bad: pick((255, 107, 128), (171, 43, 63)),
            faint: Style::new().fg(mix(0.65, 248)),
            line: Style::new().fg(mix(0.4, 242)),
            faded: mix(0.3, 240),
        }
    }

    fn accent(&self) -> Style {
        Style::new().fg(self.accent)
    }

    fn select(&self) -> Style {
        Style::new().fg(self.select)
    }

    /// The sign for a status and its color.
    fn mark(&self, status: Status, beat: usize) -> (&'static str, Style) {
        let spin = glyphs::SPINNER[beat % glyphs::SPINNER.len()];
        match status {
            Status::Working => (spin, self.accent()),
            Status::Opening => (spin, self.faint),
            Status::NeedsYou => (glyphs::STAR, Style::new().fg(self.needs)),
            Status::Failed(_) => (glyphs::CROSS, Style::new().fg(self.bad)),
            Status::Done => (glyphs::CHECK, Style::new().fg(self.good)),
            Status::Running => (glyphs::SHELL, self.faint),
            Status::Idle | Status::Stopped | Status::Elsewhere => (glyphs::DOT, self.faint),
        }
    }
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

pub fn age(secs: u64) -> String {
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

fn width(text: &str) -> u16 {
    text.chars().map(crate::frame::char_width).sum()
}

fn waiting_text(n: usize, place: &str) -> Option<String> {
    let verb = if n == 1 { "needs" } else { "need" };
    (n > 0).then(|| format!("{} {n} {verb} input{place}", glyphs::STAR))
}

/// Breaks text into lines of at most `max` columns, between words where it can.
fn wrap(text: &str, max: u16) -> Vec<String> {
    let mut lines = vec![String::new()];
    for mut word in text.split_whitespace() {
        // A word that is too long for any line starts on its own and is cut.
        while width(word) > max.max(1) {
            if lines.last().is_some_and(|l| !l.is_empty()) {
                lines.push(String::new());
            }
            let mut used = 0;
            let ends = word.char_indices().map(|(i, c)| {
                used += width(c.encode_utf8(&mut [0; 4]));
                (used, i + c.len_utf8())
            });
            let ends: Vec<(u16, usize)> = ends.collect();
            let last = ends.iter().take_while(|(used, _)| *used <= max).last();
            let cut = last.unwrap_or(&ends[0]).1;
            let (start, rest) = word.split_at(cut);
            lines.last_mut().expect("one line").push_str(start);
            lines.push(String::new());
            word = rest;
        }
        let line = lines.last_mut().expect("one line");
        if line.is_empty() {
            line.push_str(word);
        } else if width(line) + 1 + width(word) <= max {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.into());
        }
    }
    lines
}

/// The end of `text` that fits in `max` columns.
fn last_columns(text: &str, max: u16) -> &str {
    let mut used = 0;
    let fits = text.char_indices().rev().take_while(|(_, c)| {
        used += crate::frame::char_width(*c);
        used <= max
    });
    &text[fits.last().map_or(text.len(), |(i, _)| i)..]
}

/// The rules between panes, joined where they meet.
#[derive(Default)]
struct Rules {
    across: Vec<Rect>,
    down: Vec<Rect>,
}

impl Rules {
    fn draw(&self, f: &mut Frame, style: Style) {
        let on = |rules: &[Rect], x: Option<u16>, y: Option<u16>| {
            let (Some(x), Some(y)) = (x, y) else {
                return false;
            };
            rules.iter().any(|r| r.contains((x, y).into()))
        };
        for r in &self.down {
            for y in r.top()..r.bottom() {
                let x = r.x;
                let above = on(&self.down, Some(x), y.checked_sub(1));
                let below = on(&self.down, Some(x), Some(y + 1));
                let left = on(&self.across, x.checked_sub(1), Some(y));
                let right = on(&self.across, Some(x + 1), Some(y));
                let symbol = match (above, below, left, right) {
                    (false, _, true, true) => line::HORIZONTAL_DOWN,
                    (true, false, true, true) => line::HORIZONTAL_UP,
                    (true, true, true, true) => line::CROSS,
                    (_, _, true, false) => line::VERTICAL_LEFT,
                    (_, _, false, true) => line::VERTICAL_RIGHT,
                    _ => line::VERTICAL,
                };
                f.text(x, y, 1, symbol, style);
            }
        }
    }
}

pub fn draw(scene: &Scene, view: &mut View) -> Frame {
    let mut f = Frame::new(view.cols, view.rows);
    let mut hits = Vec::new();
    let theme = Theme::new(scene.config.accent, view.fg, view.bg);
    let areas = view.areas();
    f.title = format!("Couplet: {}", scene.space.name)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let mut p = Painter {
        scene,
        theme,
        f: &mut f,
        hits: &mut hits,
    };
    let mut rules = Rules::default();
    p.panes(view, areas.body, &mut rules);
    p.tabs(view, areas.tabs);
    if let Some(side) = areas.side {
        p.sidebar(view, side);
        rules
            .down
            .push(Rect::new(side.right(), side.y, 1, side.height));
    }
    let style = p.theme.line;
    rules.draw(p.f, style);
    if areas.side.is_none() {
        p.footer(view, areas.footer);
    }
    if view.menu {
        p.commands(view);
    }
    if let Some(Overlay::Find { sid, text, found }) = &view.overlay {
        let pane = p.hits.iter().rev().find_map(|(_, h)| match h {
            Hit::Pane(pane, area) => {
                let shown = scene.space.tab()?.panes.get(pane)?;
                (*shown == Some(*sid)).then_some(*area)
            }
            _ => None,
        });
        if let Some(area) = pane {
            let live = scene.space.session(*sid).and_then(|s| s.live.as_ref());
            let covered = live.is_some_and(|l| l.found_on_last_row());
            p.find(area, text, *found, covered);
        }
    } else if let Some(overlay) = &mut view.overlay {
        p.overlay(overlay);
    }
    view.hits = hits;
    f
}

struct Painter<'a> {
    scene: &'a Scene<'a>,
    theme: Theme,
    f: &'a mut Frame,
    hits: &'a mut Vec<(Rect, Hit)>,
}

impl Painter<'_> {
    fn button(&mut self, x: u16, y: u16, text: &str, style: Style, cmd: Cmd) -> u16 {
        let end = self.f.text(x, y, u16::MAX, text, style);
        self.hits
            .push((Rect::new(x, y, end.saturating_sub(x), 1), Hit::Run(cmd)));
        end
    }

    fn panes(&mut self, view: &View, body: Rect, rules: &mut Rules) {
        if body.width < 2 || body.height < 2 {
            return;
        }
        let space = self.scene.space;
        let Some(tab) = space.tab() else {
            self.rule(body, self.theme.line, rules);
            let action = |a| Cmd::Act(a);
            self.offer(
                inner(body, body),
                "No open tabs",
                &[
                    ("enter", "new Claude session", action(Action::NewSession)),
                    ("s", "saved sessions", action(Action::SavedSessions)),
                    ("c", "shell", action(Action::NewShell)),
                    ("w", "open another space", action(Action::Spaces)),
                ],
            );
            return;
        };
        let many = tab.panes.len() > 1;
        for (pane, r) in pane_rects(tab, body) {
            let focused = pane == tab.focus && !view.side_focus;
            let area = inner(r, body);
            self.hits.push((r, Hit::Pane(pane, area)));
            let session = tab.panes.get(&pane).copied().flatten();
            let session = session.and_then(|id| space.session(id));
            let head = Rect::new(r.x, r.y, area.width, r.height);
            if area.y > r.y {
                let lit = focused && many;
                let style = if lit {
                    self.theme.accent()
                } else {
                    self.theme.line
                };
                self.rule(head, style, rules);
                let end = if many && head.width > 6 {
                    self.pane_title(session, head, focused)
                } else {
                    head.x
                };
                let up = session
                    .and_then(|s| s.live.as_ref())
                    .map_or(0, |l| l.scrolled());
                let note = match (tab.zoom, up) {
                    (_, 1..) => format!(" {} {up} lines ", glyphs::UP),
                    (true, _) => " zoomed ".into(),
                    _ => String::new(),
                };
                let x = head.right().saturating_sub(width(&note) + 2);
                if x > end {
                    self.f.text(x, r.y, head.width, &note, self.theme.faint);
                }
            }
            if r.right() < body.right() && r.width > 0 {
                let edge = Rect::new(r.right() - 1, r.y, 1, r.height);
                rules.down.push(edge);
            }
            match session {
                None => self.offer(
                    area,
                    "Empty pane",
                    &[
                        ("enter", "new Claude session", Cmd::Act(Action::NewSession)),
                        ("s", "saved sessions", Cmd::Act(Action::SavedSessions)),
                        ("c", "shell", Cmd::Act(Action::NewShell)),
                        ("x", "close pane", Cmd::ClosePane(pane)),
                    ],
                ),
                Some(s) => self.session(s, area, focused && view.overlay.is_none(), pane),
            }
        }
        if !tab.zoom {
            for d in tab.layout.dividers(body) {
                self.hits.push((d.hit, Hit::Divider(d)));
            }
        }
    }

    /// Draws a rule along the top of `r`.
    fn rule(&mut self, r: Rect, style: Style, rules: &mut Rules) {
        for x in r.left()..r.right() {
            self.f.text(x, r.y, 1, line::HORIZONTAL, style);
        }
        rules.across.push(Rect::new(r.x, r.y, r.width, 1));
    }

    /// Writes the title of a pane and returns the column after it.
    fn pane_title(&mut self, session: Option<&Session>, head: Rect, focused: bool) -> u16 {
        let mut x = head.x + 2;
        if let Some(s) = session {
            let (glyph, style) = self.theme.mark(s.status, self.scene.beat);
            x = self.f.text(x, head.y, 3, &format!(" {glyph}"), style);
        }
        let title = session.map_or("empty", |s| s.title());
        let style = if focused {
            self.theme.accent().add_modifier(Modifier::BOLD)
        } else {
            self.theme.faint
        };
        let room = head.right().saturating_sub(x + 1);
        self.f.text(x, head.y, room, &format!(" {title} "), style)
    }

    fn session(&mut self, s: &Session, area: Rect, focused: bool, pane: u32) {
        if let Some(live) = &s.live {
            self.terminal(live, area, focused && s.status.is_live());
        }
        let close = ("x", "close pane", Cmd::ClosePane(pane));
        match s.status {
            Status::Stopped => {
                let resume = ("enter", "resume", Cmd::Show(s.id));
                let text = format!("{} is stopped", s.title());
                self.offer(area, &text, &[resume, close]);
            }
            Status::Elsewhere => {
                let text = format!("{} is open outside Couplet", s.title());
                let open = "close it there and open it here";
                self.offer(area, &text, &[("enter", open, Cmd::TakeOver(s.id)), close]);
            }
            Status::Opening if s.live.is_none() => {
                let text = format!("Opening {}", s.title());
                self.offer(area, &text, &[]);
            }
            Status::Failed(code) if area.height > 1 => {
                let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
                self.f.fill(row, Style::new());
                let faint = self.theme.faint;
                let edge = row.right();
                let x = self.f.text(
                    row.x,
                    row.y,
                    row.width,
                    &format!("  {}  ", glyphs::ELBOW),
                    faint,
                );
                let text = format!("ended with code {code}");
                let bad = Style::new().fg(self.theme.bad);
                let x = self.f.text(x, row.y, edge.saturating_sub(x), &text, bad);
                let hints = [
                    ("enter to start again", Cmd::Show(s.id)),
                    ("x to close", close.2),
                ];
                self.hints(x, row.y, edge, true, hints);
            }
            _ => {}
        }
    }

    /// Writes hints with a dot between them, leaving out those that do not fit.
    fn hints(
        &mut self,
        mut x: u16,
        y: u16,
        edge: u16,
        mut dot: bool,
        hints: impl IntoIterator<Item = (impl AsRef<str>, Cmd)>,
    ) -> u16 {
        for (text, cmd) in hints {
            let text = text.as_ref();
            let lead = if dot { 3 } else { 0 };
            if x + lead + width(text) > edge {
                break;
            }
            if dot {
                let text = format!(" {} ", glyphs::MIDDOT);
                x = self.f.text(x, y, 3, &text, self.theme.faint);
            }
            x = self.button(x, y, text, self.theme.faint, cmd);
            dot = true;
        }
        x
    }

    /// A short list of keys in a pane that shows no program.
    fn offer(&mut self, area: Rect, title: &str, rows: &[(&str, &str, Cmd)]) {
        self.f.fill(area, Style::new());
        if area.height < 1 || area.width < 12 {
            return;
        }
        let (x, w) = (area.x + 2, area.width - 3);
        let mut y = area.y + u16::from(area.height > 6);
        self.f.text(x, y, w, title, bold());
        y += 2;
        for (key, label, cmd) in rows {
            if y >= area.bottom() {
                break;
            }
            self.f.text(x, y, 6, key, self.theme.select());
            self.f
                .text(x + 8, y, w.saturating_sub(8), label, self.theme.faint);
            self.hits
                .push((Rect::new(x, y, w, 1), Hit::Run(cmd.clone())));
            y += 1;
        }
    }

    fn terminal(&mut self, live: &Live, area: Rect, focused: bool) {
        let content = live.term.renderable_content();
        let offset = content.display_offset;
        let color = |c: TermColor, dim: bool| -> Color {
            let set = |i: usize| content.colors[i].map(|c| Color::Rgb(c.r, c.g, c.b));
            match c {
                TermColor::Spec(c) => Color::Rgb(c.r, c.g, c.b),
                TermColor::Indexed(i) => set(i as usize).unwrap_or(Color::Indexed(i)),
                TermColor::Named(n) => match n as usize {
                    i @ 0..16 => {
                        set(i).unwrap_or(Color::Indexed(if dim { i % 8 } else { i } as u8))
                    }
                    i if n == NamedColor::Foreground || n == NamedColor::Background => {
                        set(i).unwrap_or(Color::Reset)
                    }
                    _ => Color::Reset,
                },
            }
        };
        for item in content.display_iter {
            let Some(at) = point_to_viewport(offset, item.point) else {
                continue;
            };
            let (col, row) = (at.column.0 as u16, at.line as u16);
            if col >= area.width || row >= area.height {
                continue;
            }
            let cell = item.cell;
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let (x, y) = (area.x + col, area.y + row);
            let mut modifier = Modifier::empty();
            for (flag, m) in [
                (Flags::BOLD, Modifier::BOLD),
                (Flags::DIM, Modifier::DIM),
                (Flags::ITALIC, Modifier::ITALIC),
                (Flags::INVERSE, Modifier::REVERSED),
                (Flags::HIDDEN, Modifier::HIDDEN),
                (Flags::STRIKEOUT, Modifier::CROSSED_OUT),
            ] {
                if flags.contains(flag) {
                    modifier.insert(m);
                }
            }
            if flags.intersects(Flags::ALL_UNDERLINES) {
                modifier.insert(Modifier::UNDERLINED);
            }
            if content.selection.is_some_and(|s| s.contains(item.point)) {
                modifier.toggle(Modifier::REVERSED);
            }
            let wide = flags.contains(Flags::WIDE_CHAR) && col + 1 < area.width;
            let c = match cell.c {
                c if c.is_control() => ' ',
                _ if flags.contains(Flags::WIDE_CHAR) && !wide => ' ',
                c => c,
            };
            let (fg, bg) = (
                color(cell.fg, flags.contains(Flags::DIM)),
                color(cell.bg, false),
            );
            let link = cell.hyperlink();
            for x in x..x + 1 + wide as u16 {
                let out = &mut self.f.buf[(x, y)];
                out.set_symbol("");
                out.fg = fg;
                out.bg = bg;
                out.modifier = modifier;
                if let Some(link) = &link {
                    self.f.link(x, y, link.id(), link.uri());
                }
            }
            let out = &mut self.f.buf[(x, y)];
            match cell.zerowidth() {
                Some(more) => {
                    let text: String = std::iter::once(c).chain(more.iter().copied()).collect();
                    out.set_symbol(&text);
                }
                None => {
                    out.set_char(c);
                }
            }
        }
        let cursor = content.cursor;
        if focused && offset == 0 && content.mode.contains(TermMode::SHOW_CURSOR) {
            let (col, row) = (
                cursor.point.column.0 as u16,
                cursor.point.line.0.max(0) as u16,
            );
            if cursor.shape != CursorShape::Hidden && col < area.width && row < area.height {
                self.f.cursor = Some(Cursor {
                    x: area.x + col,
                    y: area.y + row,
                    shape: cursor.shape,
                });
            }
        }
    }

    fn tabs(&mut self, view: &mut View, area: Rect) {
        if area.height == 0 {
            return;
        }
        let space = self.scene.space;
        let y = area.y;
        self.hits.push((area, Hit::TabStrip));
        let mut left = area.x + 1;
        if !view.sidebar_shown() && view.cols >= 50 {
            let name = crate::paths::plain(&space.name);
            let name: String = name.chars().take(20).collect();
            left = self.button(left + 1, y, &name, bold(), Cmd::Act(Action::Spaces)) + 1;
        }
        let labels: Vec<(String, u16)> = space
            .tabs
            .iter()
            .map(|t| {
                let title = space.tab_title(t);
                let w = width(&title).clamp(4, 24) + 4;
                (title, w)
            })
            .collect();
        let (gap, add) = (1, 3);
        let room = area.right().saturating_sub(left + add);
        let total: u32 = labels.iter().map(|(_, w)| (*w + gap) as u32).sum();
        let scrolls = total > room as u32;
        // Room for the number of tabs out of sight on each side.
        let more = if scrolls { 5 } else { 0 };

        let fits = |from: usize| {
            let mut used = 0;
            let more = if from > 0 { more * 2 } else { more };
            let room = room.saturating_sub(more + gap);
            let count = labels[from..]
                .iter()
                .take_while(|(_, w)| {
                    used += *w + gap;
                    used <= room + gap
                })
                .count();
            from + count.max(1)
        };
        if !scrolls {
            view.tab_scroll = 0;
        } else {
            view.tab_scroll = view.tab_scroll.min(labels.len() - 1);
            if view.tab_seen != space.active {
                view.tab_scroll = view.tab_scroll.min(space.active);
                while fits(view.tab_scroll) <= space.active {
                    view.tab_scroll += 1;
                }
            }
            while view.tab_scroll > 0 && fits(view.tab_scroll - 1) == labels.len() {
                view.tab_scroll -= 1;
            }
        }
        view.tab_seen = space.active;

        let first = view.tab_scroll;
        let end = if labels.is_empty() { 0 } else { fits(first) };
        if first > 0 {
            let text = format!("{} {first}", glyphs::LEFT);
            self.button(left, y, &text, self.theme.faint, Cmd::GoTab(first - 1));
        }
        let mut x = if first > 0 { left + more } else { left };
        for (i, (title, w)) in labels.iter().enumerate().take(end).skip(first) {
            let w = (*w).min(area.right().saturating_sub(x));
            let r = Rect::new(x, y, w, 1);
            self.hits.push((r, Hit::Tab(i)));
            let status = space.tab_status(&space.tabs[i]);
            let (glyph, mark) = status.map_or((" ", self.theme.faint), |s| {
                self.theme.mark(s, self.scene.beat)
            });
            let over = r.contains(view.pointer.into()) && view.overlay.is_none();
            let (mark, style) = if i == space.active {
                let style = bold().add_modifier(Modifier::REVERSED);
                self.f.fill(r, style);
                (style, style)
            } else if over {
                (mark, Style::new())
            } else {
                (mark, self.theme.faint)
            };
            self.f.text(x + 1, y, 1, glyph, mark);
            self.f.text(x + 3, y, w.saturating_sub(4), title, style);
            if over && w > 6 {
                let r = Rect::new(r.right() - 1, y, 1, 1);
                self.f.text(r.x, y, 1, glyphs::CLOSE, style);
                self.hits.push((r, Hit::Run(Cmd::CloseTab(i))));
            }
            x += w + gap;
        }
        if end < labels.len() {
            let text = format!("{} {}", labels.len() - end, glyphs::RIGHT);
            self.button(x, y, &text, self.theme.faint, Cmd::GoTab(end));
        }
        x += more;
        if x + add <= area.right() {
            let new = Cmd::Act(Action::NewSession);
            self.button(x, y, " + ", self.theme.faint, new);
        }
    }

    fn sidebar(&mut self, view: &mut View, area: Rect) {
        let space = self.scene.space;
        let (x, w) = (area.x + 2, area.width.saturating_sub(3));
        let name = crate::paths::plain(&space.name);
        let end = self.f.text(x, area.y, w, &name, bold());
        self.hits.push((
            Rect::new(x, area.y, end - x, 1),
            Hit::Run(Cmd::Act(Action::Spaces)),
        ));
        if let Some(branch) = &space.branch {
            let room = (x + w).saturating_sub(end + 2);
            self.f.text(end + 2, area.y, room, branch, self.theme.faint);
        }
        if area.height < 5 {
            return;
        }
        let area = self.side_footer(view, area);
        let y = area.y + 1;
        if view.side_focus || !view.side_query.is_empty() {
            let open = view.side_focus && view.overlay.is_none();
            self.search(x, y, w, &view.side_query, open);
        } else {
            let count = |want: Status| space.sessions.iter().filter(|s| s.status == want).count();
            let text = match (count(Status::NeedsYou), count(Status::Working)) {
                (0, 0) => match space.sessions.len() {
                    1 => "1 session".into(),
                    n => format!("{n} sessions"),
                },
                (0, n) => format!("{n} working"),
                (n, 0) => format!("{n} awaiting input"),
                (n, m) => format!("{n} awaiting input {} {m} working", glyphs::MIDDOT),
            };
            self.f.text(x, y, w, &text, self.theme.faint);
        }
        self.hits
            .push((Rect::new(area.x, y, area.width, 1), Hit::SideSearch));

        let room = area.bottom().saturating_sub(y + 2);
        let list = Rect::new(area.x, y + 2, area.width, room);
        self.hits.push((list, Hit::SideList));
        let items = view.side_items(space);
        view.find_side_row(&items);
        let lines = side_lines(space, &items);
        let room = list.height as usize;
        if view.side_focus && room > 0 {
            let at = lines.iter().position(|l| *l == Line::Item(view.side_at));
            let at = at.unwrap_or(0);
            let least = (at + 1).saturating_sub(room);
            view.side_scroll = view
                .side_scroll
                .clamp(least, at.saturating_sub(1).max(least));
        }
        view.side_scroll = view.side_scroll.min(lines.len().saturating_sub(room));
        for (n, line) in lines.iter().skip(view.side_scroll).take(room).enumerate() {
            let row = Rect::new(list.x, list.y + n as u16, list.width, 1);
            let i = match line {
                Line::Gap => continue,
                Line::Group(name) => {
                    self.f.text(x, row.y, w, name, bold());
                    continue;
                }
                Line::Detail(i, text) => {
                    self.f.text(x + 2, row.y, w - 2, text, self.theme.faint);
                    if let SideItem::Session(id) = &items[*i] {
                        self.hits.push((row, Hit::SideRow(*id)));
                    }
                    continue;
                }
                Line::Item(i) => *i,
            };
            let over = row.contains(view.pointer.into()) && view.overlay.is_none();
            let at = view.side_focus && i == view.side_at;
            match &items[i] {
                SideItem::Stopped(n) => {
                    let open = view.stopped_open || !view.side_query.is_empty();
                    let glyph = if open {
                        glyphs::UNFOLDED
                    } else {
                        glyphs::FOLDED
                    };
                    let style = if at {
                        self.theme.select()
                    } else if over {
                        Style::new()
                    } else {
                        self.theme.faint
                    };
                    let above = i.checked_sub(1).map(|i| &items[i]);
                    let headed = matches!(above, Some(SideItem::Session(id))
                        if space.session(*id).is_some_and(|s| s.status == Status::Stopped));
                    let what = if headed { "more" } else { "stopped" };
                    self.f
                        .text(x, row.y, w, &format!("{glyph} {n} {what}"), style);
                    if at {
                        self.f.text(row.x, row.y, 1, glyphs::POINTER, style);
                    }
                    self.hits.push((row, Hit::Run(Cmd::ToggleStopped)));
                }
                SideItem::Session(id) => {
                    let Some(s) = space.session(*id) else {
                        continue;
                    };
                    self.hits.push((row, Hit::SideRow(*id)));
                    let shown = space.focused() == Some(*id);
                    let pointed = if view.side_focus { at } else { shown };
                    self.side_row(s, row, shown, pointed, over);
                }
            }
        }
    }

    fn side_row(&mut self, s: &Session, row: Rect, shown: bool, pointed: bool, over: bool) {
        let age = age(self.scene.now.saturating_sub(s.since));
        if pointed {
            self.f
                .text(row.x, row.y, 1, glyphs::POINTER, self.theme.select());
        }
        let (glyph, mark) = self.theme.mark(s.status, self.scene.beat);
        self.f.text(row.x + 2, row.y, 1, glyph, mark);
        let style = match s.status {
            _ if shown => self.theme.select().add_modifier(Modifier::BOLD),
            _ if pointed => self.theme.select(),
            Status::NeedsYou | Status::Done | Status::Failed(_) => Style::new(),
            _ if over => Style::new(),
            _ => self.theme.faint,
        };
        let max = row.width.saturating_sub(10);
        self.f.text(row.x + 4, row.y, max, s.title(), style);
        let x = row.right().saturating_sub(width(&age) + 1);
        self.f.text(x, row.y, 4, &age, self.theme.faint);
    }

    fn search(&mut self, x: u16, y: u16, w: u16, query: &str, open: bool) {
        let sign = self.f.text(x, y, 2, glyphs::SEARCH, self.theme.select());
        if query.is_empty() {
            self.f
                .text(sign + 1, y, w - 2, "type to search", self.theme.faint);
        }
        let end = self.f.text(sign + 1, y, w - 2, query, Style::new());
        if open {
            self.f.cursor = Some(Cursor {
                x: end.min(x + w - 1),
                y,
                shape: CursorShape::Beam,
            });
        }
    }

    /// Writes the keys to know from `x` on and returns the column after them.
    fn key_hints(&mut self, view: &View, x: u16, y: u16, edge: u16, dot: bool) -> u16 {
        let config = self.scene.config;
        let prefix = config.prefix;
        if view.prefix {
            let style = self.theme.accent().add_modifier(Modifier::BOLD);
            let x = self.f.text(x, y, edge, &prefix.to_string(), style);
            let mut hints = vec![("esc to cancel".into(), Cmd::CloseOverlay)];
            if let Some(key) = config.key_for(Action::Keys) {
                let text = format!("{key} for all commands");
                hints.insert(0, (text, Cmd::Act(Action::Keys)));
            }
            return self.hints(x, y, edge, true, hints);
        }
        let mut hints = vec![(format!("{prefix} for commands"), Cmd::Act(Action::Keys))];
        if let Some(key) = config.key_for(Action::Leave) {
            hints.push((format!("{prefix} {key} to leave"), Cmd::Act(Action::Leave)));
        }
        self.hints(x, y, edge, dot, hints)
    }

    fn footer(&mut self, view: &View, r: Rect) {
        if r.height == 0 {
            return;
        }
        let toast = view.toast.as_ref().map(|(text, _)| text);
        let edge = r
            .right()
            .saturating_sub(toast.map_or(0, |text| width(text) + 4));
        let mut x = r.x + 2;
        let waiting = waiting_text(self.scene.waiting, "")
            .filter(|text| !view.prefix && x + width(text) <= edge);
        if let Some(text) = &waiting {
            let style = Style::new().fg(self.theme.needs);
            x = self.button(x, r.y, text, style, Cmd::Act(Action::Waiting));
        }
        x = self.key_hints(view, x, r.y, edge, waiting.is_some());
        if let Some(text) = toast {
            let w = width(text).min(r.right().saturating_sub(x + 2));
            let at = r.right().saturating_sub(w + 2).max(x);
            self.f.text(at, r.y, w, text, Style::new());
        }
    }

    /// Writes messages and keys at the bottom of the sidebar. Returns the rest of it.
    fn side_footer(&mut self, view: &View, area: Rect) -> Rect {
        let (x, w) = (area.x + 2, area.width.saturating_sub(3));
        let space = self.scene.space;
        // Outside full screen, Claude leaves the last row of its pane empty.
        let raised = space.sessions.iter().any(|s| {
            let live = s.live.as_ref().filter(|l| l.exited.is_none());
            let inline = live.is_some_and(|l| !l.mode().contains(TermMode::ALT_SCREEN));
            s.kind == Kind::Claude && s.status != Status::Opening && inline
        });
        let mut y = area.bottom() - 1 - u16::from(raised);
        self.key_hints(view, x, y, x + w, false);
        let config = self.scene.config;
        if let Some(key) = config.key_for(Action::Leave)
            && !view.prefix
            && area.height > 12
        {
            // It gets a row of its own where both do not fit on one.
            let text = format!("{} {key} to leave", config.prefix);
            let both = width(&format!("{} for commands", config.prefix)) + 3 + width(&text);
            if both > w {
                y -= 1;
                self.hints(x, y, x + w, false, [(text, Cmd::Act(Action::Leave))]);
            }
        }
        let here = space.sessions.iter();
        let here = here.filter(|s| s.status == Status::NeedsYou).count();
        let others = self.scene.waiting.saturating_sub(here);
        if let Some(text) = waiting_text(others, " elsewhere")
            && area.height > 8
        {
            y -= 1;
            let style = Style::new().fg(self.theme.needs);
            self.button(x, y, &text, style, Cmd::Act(Action::Waiting));
        }
        if let Some((text, _)) = &view.toast {
            let mut lines = wrap(text, w);
            lines.truncate(area.height.saturating_sub(6).clamp(1, 4) as usize);
            y = y.saturating_sub(lines.len() as u16 + u16::from(area.height > 8));
            for (i, line) in lines.iter().enumerate() {
                self.f.text(x, y + i as u16, w, line, Style::new());
            }
        }
        Rect::new(area.x, area.y, area.width, y.saturating_sub(area.y + 1))
    }

    /// The commands used most, in columns over the bottom of the screen.
    fn commands(&mut self, view: &View) {
        const COMMANDS: &[(Action, &str)] = &[
            (Action::NewSession, "for new session"),
            (Action::NewShell, "for shell"),
            (Action::Tangent, "for tangent"),
            (Action::NewWorktree, "for session in a worktree"),
            (Action::SavedSessions, "for saved sessions"),
            (Action::Waiting, "for waiting session"),
            (Action::Split(Dir::Right), "to split right"),
            (Action::Split(Dir::Down), "to split down"),
            (Action::Zoom, "to zoom pane"),
            (Action::ClosePane, "to close pane"),
            (Action::Find, "to search pane"),
            (Action::NextTab, "for next tab"),
            (Action::PrevTab, "for previous tab"),
            (Action::RenameTab, "to rename tab"),
            (Action::CloseTab, "to close tab"),
            (Action::FocusSidebar, "to search sessions"),
            (Action::Spaces, "for spaces"),
            (Action::Sidebar, "to toggle sidebar"),
            (Action::Leave, "to leave"),
            (Action::Quit, "to stop all and quit"),
            (Action::Keys, "for all commands"),
        ];
        let config = self.scene.config;
        let entries: Vec<(String, Action, &str)> = COMMANDS
            .iter()
            .filter_map(|(a, text)| Some((config.key_for(*a)?.to_string(), *a, *text)))
            .collect();
        const COLUMN: u16 = 32;
        let all = self.f.area();
        let columns = (all.width.saturating_sub(2) / COLUMN).clamp(1, 4) as usize;
        let rows = entries.len().div_ceil(columns) as u16;
        if rows + 4 > all.height {
            return;
        }
        let r = Rect::new(0, all.height - rows - 3, all.width, rows + 3);
        self.f.fill(r, Style::new());
        self.hits.push((r, Hit::Dialog));
        for x in r.left()..r.right() {
            self.f.text(x, r.y, 1, line::HORIZONTAL, self.theme.line);
        }
        if self.f.cursor.is_some_and(|c| c.y >= r.y) {
            self.f.cursor = None;
        }
        for (i, (key, action, text)) in entries.iter().enumerate() {
            let (column, row) = (i as u16 / rows, i as u16 % rows);
            let (x, y) = (r.x + 2 + column * COLUMN, r.y + 1 + row);
            let next = self.f.text(x, y, COLUMN, key, Style::new()) + 1;
            let room = COLUMN.saturating_sub(next - x + 1);
            let end = self.f.text(next, y, room, text, self.theme.faint);
            let area = Rect::new(x, y, end - x, 1);
            self.hits.push((area, Hit::Run(Cmd::Act(*action))));
        }
        self.key_hints(view, r.x + 2, r.bottom() - 1, r.right(), false);
    }

    /// Clears a panel over the bottom of the screen and fades the rest.
    fn panel(&mut self, h: u16) -> Rect {
        let all = self.f.area();
        let h = h.min(all.height);
        let r = Rect::new(0, all.height - h, all.width, h);
        self.f.fade_around(r, self.theme.faded);
        self.f.fill(r, Style::new());
        self.f.cursor = None;
        for x in r.left()..r.right() {
            self.f.text(x, r.y, 1, glyphs::PANEL_TOP, self.theme.faint);
        }
        self.hits.push((all, Hit::Outside));
        self.hits.push((r, Hit::Dialog));
        r
    }

    /// The search of a pane, over its last line, or its first when the last is
    /// what the search has found.
    fn find(&mut self, area: Rect, text: &str, found: bool, covered: bool) {
        if area.height == 0 || area.width < 8 {
            return;
        }
        let y = if covered { area.y } else { area.bottom() - 1 };
        self.f
            .fill(Rect::new(area.x, y, area.width, 1), Style::new());
        let (x, w) = (area.x + 2, area.width - 4);
        self.search(x, y, w, last_columns(text, w - 3), true);
        let hint = match found {
            _ if text.is_empty() => vec!["esc to close"],
            true => vec!["enter for older", "down for newer", "esc to close"],
            false => vec!["not found", "esc to close"],
        };
        let hint = hint.join(&format!(" {} ", glyphs::MIDDOT));
        let used = x + 3 + width(text).max(14);
        let at = area.right().saturating_sub(width(&hint) + 2);
        if at > used {
            self.f.text(at, y, width(&hint), &hint, self.theme.faint);
        }
    }

    fn overlay(&mut self, overlay: &mut Overlay) {
        match overlay {
            Overlay::Find { .. } => {}
            Overlay::List(list) => self.list(list),
            Overlay::Prompt {
                title,
                text,
                purpose,
            } => {
                let tight = self.f.area().height < 7;
                let r = self.panel(if tight { 3 } else { 7 });
                if r.width < 8 || r.height < 3 {
                    return;
                }
                let (x, w) = (r.x + 2, r.width - 4);
                let y = r.y + if tight { 2 } else { 3 };
                self.f.text(x, r.y + 1, w, title, bold());
                self.f.text(x, y, 2, glyphs::POINTER, self.theme.select());
                if text.is_empty() && matches!(purpose, Purpose::Worktree(_)) {
                    let hint = "name, or nothing to have Claude pick one";
                    self.f.text(x + 2, y, w - 2, hint, self.theme.faint);
                }
                let end = self
                    .f
                    .text(x + 2, y, w - 2, last_columns(text, w - 3), Style::new());
                self.f.cursor = Some(Cursor {
                    x: end.min(r.right() - 2),
                    y,
                    shape: CursorShape::Beam,
                });
                let hint = match purpose {
                    Purpose::SessionIn | Purpose::Worktree(_) => "enter to start",
                    Purpose::NewSpace => "enter to create",
                    _ => "enter to save",
                };
                if !tight {
                    self.panel_hint(r, hint, "");
                }
            }
            Overlay::Confirm {
                text: title,
                about,
                yes,
                at,
            } => {
                let full = 8 + u16::from(!about.is_empty());
                let tight = self.f.area().height < full;
                let r = self.panel(if tight { 4 } else { full });
                if r.width < 8 {
                    return;
                }
                let (x, w) = (r.x + 2, r.width - 4);
                self.f.text(x, r.y + 1, w, title, bold());
                if !tight {
                    self.f.text(x, r.y + 2, w, about, self.theme.faint);
                    self.panel_hint(r, "enter to confirm", "");
                }
                let top = if tight { r.y + 2 } else { r.bottom() - 5 };
                let answers = [("1. Yes", yes.clone()), ("2. No", Cmd::CloseOverlay)];
                for (i, (label, cmd)) in answers.into_iter().enumerate() {
                    let y = top + i as u16;
                    let style = if i == *at {
                        self.f.text(x, y, 1, glyphs::POINTER, self.theme.select());
                        self.theme.select()
                    } else {
                        Style::new()
                    };
                    self.button(x + 2, y, label, style, cmd);
                }
            }
        }
    }

    fn panel_hint(&mut self, r: Rect, first: &str, more: &str) {
        let dot = format!(" {} ", glyphs::MIDDOT);
        let parts = [first, more, "esc to cancel"];
        let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        let text = parts.join(&dot);
        self.f.text(
            r.x + 2,
            r.bottom() - 2,
            r.width - 4,
            &text,
            self.theme.faint,
        );
    }

    fn list(&mut self, list: &mut List) {
        let matches = list.matches();
        let menu = list.kind == ListKind::Menu;
        let lines = list_lines(list, &matches);
        let every: Vec<usize> = (0..list.rows.len()).collect();
        // The panel keeps its height while a search narrows the rows.
        let tall = list_lines(list, &every).len().clamp(1, 200) as u16;
        let head = 2 + u16::from(!list.about.is_empty()) + if menu { 0 } else { 2 };
        let screen = self.f.area().height;
        // A short terminal gets the title, the search and the rows alone.
        let tight = screen < head + 6;
        let search = !menu && screen > 3;
        let r = self.panel(if tight {
            2 + u16::from(search) + tall
        } else {
            (head + tall + 4).min((screen as u32 * 7 / 10).max(12) as u16)
        });
        if r.width < 8 {
            return;
        }
        let (x, w) = (r.x + 2, r.width - 4);
        let gap = u16::from(!tight);
        let mut y = r.y + 1;
        self.f.text(x, y, w, &list.title, bold());
        if !list.about.is_empty() && !tight {
            y += 1;
            self.f.text(x, y, w, &list.about, self.theme.faint);
        }
        if search {
            y += 1 + gap;
            self.search(x, y, w, &list.query, true);
        }
        let top = y + 1 + gap;
        let mut bottom = r.bottom().saturating_sub(3 * gap);
        if !tight && top as usize + lines.len() > bottom as usize {
            bottom -= 1;
        }
        let room = bottom.saturating_sub(top) as usize;
        let at = lines
            .iter()
            .position(|l| *l == Line::Item(list.at))
            .unwrap_or(0);
        if room > 0 {
            // Scroll far enough up to show the heading over the first row.
            let from = if at > 0 && matches!(lines[at - 1], Line::Group(_)) {
                at - 1
            } else {
                at
            };
            let least = (at + 1).saturating_sub(room);
            list.scroll = list.scroll.clamp(least, from.max(least));
            list.scroll = list.scroll.min(lines.len().saturating_sub(room));
        }
        if matches.is_empty() {
            let text = if list.loading {
                "Loading"
            } else {
                "Nothing found"
            };
            self.f.text(x + 2, top, w, text, self.theme.faint);
        }
        if list.scroll > 0 && !tight {
            let text = format!("{} {} more", glyphs::UP, list.scroll);
            self.f.text(x + 2, top - 1, w, &text, self.theme.faint);
        }
        let under = lines.len().saturating_sub(list.scroll + room);
        if under > 0 && !tight {
            let text = format!("{} {under} more", glyphs::DOWN);
            self.f.text(x + 2, bottom, w, &text, self.theme.faint);
        }

        let widest = |f: fn(&super::view::Row) -> &str| {
            list.rows.iter().map(|r| width(f(r))).max().unwrap_or(0)
        };
        let keyed = widest(|r| &r.key);
        let keyed = if keyed > 0 { keyed.max(8) + 4 } else { 0 };
        let labels = widest(|r| &r.label).min(w.saturating_sub(keyed + 4) * 3 / 5) + 4;
        for (n, line) in lines.iter().skip(list.scroll).take(room).enumerate() {
            let y = top + n as u16;
            let at = match line {
                Line::Gap | Line::Detail(..) => continue,
                Line::Group(name) => {
                    self.f.text(x, y, w, name, bold());
                    continue;
                }
                Line::Item(at) => *at,
            };
            let row = &list.rows[matches[at]];
            self.hits
                .push((Rect::new(r.x, y, r.width, 1), Hit::Row(at)));
            let chosen = at == list.at;
            let pick = |style: Style| {
                if chosen { self.theme.select() } else { style }
            };
            let (key, label) = if keyed > 0 {
                (pick(Style::new()), pick(self.theme.faint))
            } else {
                (Style::new(), pick(Style::new()))
            };
            let marked = list.is_marked(row);
            let good = Style::new().fg(self.theme.good);
            let label = if marked { good } else { label };
            if chosen {
                self.f.text(x, y, 1, glyphs::POINTER, self.theme.select());
            } else if marked {
                self.f.text(x, y, 1, glyphs::CHECK, good);
            }
            let x = x + 2;
            let text = if menu {
                format!("{}. {}", at + 1, row.label)
            } else {
                row.label.clone()
            };
            self.f.text(x, y, keyed, &row.key, key);
            let max = if row.note.is_empty() { w } else { labels - 2 };
            self.f.text(x + keyed, y, max, &text, label);
            let note = x + keyed + labels;
            let max = r.right().saturating_sub(note + 2);
            self.f.text(note, y, max, &row.note, self.theme.faint);
        }
        let dot = glyphs::MIDDOT;
        let more = match list.kind {
            ListKind::Spaces => {
                format!("ctrl+n for new {dot} ctrl+r to rename {dot} ctrl+d to delete")
            }
            ListKind::Saved => "tab to mark".into(),
            _ => String::new(),
        };
        let many = format!("enter to open {}", list.marked.len());
        let first = match list.kind {
            _ if !list.marked.is_empty() => many.as_str(),
            ListKind::Keys => "enter to run",
            ListKind::Menu => "enter to select",
            _ => "enter to open",
        };
        if !tight {
            self.panel_hint(r, first, &more);
        }
    }
}

/// A line of a list with headings.
#[derive(PartialEq)]
enum Line {
    Gap,
    Group(String),
    Item(usize),
    /// More about the item above.
    Detail(usize, String),
}

/// What the person has to answer, or where the session works when that is not
/// the folder of its space.
fn detail(space: &Space, s: &Session) -> Option<String> {
    if s.status == Status::NeedsYou && s.waiting_for.is_some() {
        return s.waiting_for.clone();
    }
    if s.cwd == space.root {
        return None;
    }
    let folder = match s.cwd.strip_prefix(&space.root) {
        Ok(inside) => inside.display().to_string(),
        Err(_) => s.cwd.file_name()?.to_string_lossy().into_owned(),
    };
    // Claude keeps work trees in a folder of the repository.
    let folder = folder.replace(".claude/worktrees/", "");
    let folder = crate::paths::plain(&folder);
    Some(match &s.branch {
        Some(b) if s.status.is_live() && !b.ends_with(&folder) => {
            format!("{folder} {} {b}", glyphs::MIDDOT)
        }
        _ => folder,
    })
}

fn side_lines(space: &Space, items: &[SideItem]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut last = "";
    for (i, item) in items.iter().enumerate() {
        let group = match item {
            SideItem::Session(id) => space.session(*id).map_or("", |s| s.status.group()),
            SideItem::Stopped(_) => Status::Stopped.group(),
        };
        if group != last {
            if i > 0 {
                lines.push(Line::Gap);
            }
            if matches!(item, SideItem::Session(_)) {
                lines.push(Line::Group(group.into()));
            }
            last = group;
        }
        lines.push(Line::Item(i));
        if let SideItem::Session(id) = item {
            let text = space.session(*id).and_then(|s| detail(space, s));
            lines.extend(text.map(|text| Line::Detail(i, text)));
        }
    }
    lines
}

fn list_lines(list: &List, matches: &[usize]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut last = "";
    for (n, i) in matches.iter().enumerate() {
        let group = &list.rows[*i].group;
        if group != last {
            if n > 0 {
                lines.push(Line::Gap);
            }
            lines.push(Line::Group(group.clone()));
            last = group;
        }
        lines.push(Line::Item(n));
    }
    lines
}

pub fn key_rows(config: &Config) -> Vec<super::view::Row> {
    ACTIONS
        .iter()
        .map(|d| super::view::Row {
            group: d.group.into(),
            key: config
                .key_for(d.action)
                .map_or(String::new(), |k| k.to_string()),
            label: d.label.into(),
            note: config
                .shortcuts
                .iter()
                .find(|(_, a)| *a == d.action)
                .map_or(String::new(), |(k, _)| format!("or {k} alone")),
            cmd: Cmd::Act(d.action),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    use crate::space::Tab;

    const STATUSES: [Status; 9] = [
        Status::Working,
        Status::NeedsYou,
        Status::Done,
        Status::Idle,
        Status::Running,
        Status::Failed(1),
        Status::Opening,
        Status::Elsewhere,
        Status::Stopped,
    ];

    fn space(tabs: usize) -> Space {
        let mut space = Space::new("work".into(), PathBuf::from("/work"));
        for i in 0..tabs {
            let mut s = Session::new(Kind::Claude, PathBuf::from("/work"));
            s.status = STATUSES[i % STATUSES.len()];
            s.name =
                Some(["short", "\u{6d77}\u{306e}\u{8a69}", "a much longer title"][i % 3].into());
            let mut tab = Tab::new(Some(s.id));
            for n in 0..i % 4 {
                let dir = [Dir::Right, Dir::Down][n % 2];
                tab.split(tab.focus, dir, None);
            }
            space.sessions.push(s);
            space.tabs.push(tab);
        }
        space
    }

    fn view(cols: u16, rows: u16) -> View {
        View::new(cols, rows, uuid::Uuid::nil(), PathBuf::new())
    }

    fn show(space: &Space, view: &mut View) -> String {
        let config = Config::parse("").unwrap();
        let scene = Scene {
            space,
            waiting: 2,
            config: &config,
            now: 0,
            beat: 0,
        };
        draw(&scene, view).to_text()
    }

    #[test]
    fn the_keys_share_the_last_row_with_the_panes() {
        let mut v = view(120, 30);
        v.toast = Some((
            "A message that is longer than the sidebar is wide goes over a few rows".into(),
            std::time::Instant::now(),
        ));
        let text = show(&space(2), &mut v);
        let last = text.lines().nth(29).unwrap();
        assert!(last.contains("for commands"), "{text}");
        assert!(last.contains('\u{2502}'), "{text}");
        for word in
            "A message that is longer than the sidebar is wide goes over a few rows".split(' ')
        {
            assert!(text.contains(word));
        }
    }

    #[test]
    fn a_session_says_what_it_waits_for_or_where_it_works() {
        let mut space = space(2);
        space.sessions[1].waiting_for = Some("permission prompt".into());
        space.sessions[0].cwd = "/work/.claude/worktrees/login".into();
        space.sessions[0].branch = Some("worktree-login".into());
        let text = show(&space, &mut view(120, 30));
        assert!(text.contains("permission prompt"), "{text}");
        assert!(text.contains("    login "), "{text}");
        space.sessions[0].branch = Some("trunk".into());
        let text = show(&space, &mut view(120, 30));
        assert!(text.contains("login \u{b7} trunk"), "{text}");
    }

    #[test]
    fn a_long_word_goes_over_more_lines() {
        assert_eq!(
            wrap("no /a/long/path here", 6),
            ["no", "/a/lon", "g/path", "here"]
        );
        assert_eq!(
            wrap("\u{6d77}\u{6d77}\u{6d77}", 5),
            ["\u{6d77}\u{6d77}", "\u{6d77}"]
        );
        assert_eq!(wrap("\u{6d77}", 1), ["\u{6d77}", ""]);
    }

    fn question() -> Overlay {
        Overlay::Confirm {
            text: "Delete the space work?".into(),
            about: "Its conversations are kept.".into(),
            yes: Cmd::StopServer,
            at: 0,
        }
    }

    fn commands() -> Overlay {
        let mut list = List::new(
            ListKind::Keys,
            "Commands",
            key_rows(&Config::parse("").unwrap()),
        );
        list.about = "Press ctrl+q, then the key.".into();
        Overlay::List(list)
    }

    #[test]
    fn draws_at_any_size() {
        for tabs in [0, 1, 4, 30] {
            let mut space = space(tabs);
            let widths = (0..12).chain((12..140).step_by(16));
            for (cols, rows) in widths.flat_map(|c| (0..26).map(move |r| (c, r))) {
                space.active = (cols + rows) as usize % tabs.max(1);
                for state in 0..5 {
                    let mut v = view(cols, rows);
                    v.sidebar = Some(rows % 2 == 0);
                    v.toast = Some(("Saved".into(), std::time::Instant::now()));
                    match state {
                        0 => v.side_focus = true,
                        1 => (v.prefix, v.menu) = (true, true),
                        2 => v.overlay = Some(question()),
                        3 => v.overlay = Some(commands()),
                        _ => {
                            v.overlay = Some(Overlay::Prompt {
                                title: "Rename".into(),
                                text: "\u{6d77}".repeat(90),
                                purpose: Purpose::NewSpace,
                            })
                        }
                    }
                    show(&space, &mut v);
                }
            }
        }
    }

    #[test]
    fn a_short_terminal_shows_what_enter_will_do() {
        let space = space(2);
        for rows in 4..40 {
            let mut v = view(80, rows);
            v.overlay = Some(question());
            let text = show(&space, &mut v);
            assert!(text.contains("Delete the space work?"), "{rows}:\n{text}");
            assert!(
                text.contains("1. Yes") && text.contains("2. No"),
                "{rows}:\n{text}"
            );
            v.overlay = Some(commands());
            let text = show(&space, &mut v);
            assert!(text.contains("Commands"), "{rows}:\n{text}");
            assert!(
                text.contains(&format!("{} %", glyphs::POINTER)),
                "{rows}:\n{text}"
            );
        }
    }

    #[test]
    fn a_message_is_shown_in_full_at_80_columns() {
        let message = "A tangent needs a Claude session with a conversation";
        let mut v = view(80, 24);
        v.toast = Some((message.into(), std::time::Instant::now()));
        assert!(show(&space(1), &mut v).contains(message));
    }

    #[test]
    fn tabs_that_scroll_leave_room_for_a_new_one() {
        let mut space = space(20);
        for cols in 40..140 {
            for active in 0..20 {
                space.active = active;
                let mut v = view(cols, 10);
                v.sidebar = Some(false);
                let text = show(&space, &mut v);
                assert!(
                    text.lines().next().unwrap().ends_with('+'),
                    "{cols}:\n{text}"
                );
            }
        }
    }

    #[test]
    fn stopped_sessions_in_a_tab_stay_listed() {
        let mut space = space(2);
        for s in &mut space.sessions {
            s.status = Status::Stopped;
        }
        let mut other = Session::new(Kind::Claude, PathBuf::from("/work"));
        other.status = Status::Stopped;
        space.sessions.push(other);
        let text = show(&space, &mut view(120, 30));
        assert!(text.contains("short") && text.contains("1 more"), "{text}");
    }
}

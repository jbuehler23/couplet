use std::fmt::Write;

use alacritty_terminal::vte::ansi::CursorShape;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthChar;

/// Unchanged cells shorter than this between two changes are written again
/// instead of moving the cursor over them.
const JOIN: u16 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub shape: CursorShape,
}

/// One screen: styled cells, the links under them and the cursor.
pub struct Frame {
    pub buf: Buffer,
    pub cursor: Option<Cursor>,
    pub title: String,
    links: Vec<u16>,
    urls: Vec<(String, String)>,
}

pub fn char_width(c: char) -> u16 {
    c.width().unwrap_or(0) as u16
}

fn cell_width(cell: &Cell) -> u16 {
    cell.symbol().chars().next().map_or(1, char_width).max(1)
}

impl Frame {
    pub fn new(cols: u16, rows: u16) -> Self {
        let area = Rect::new(0, 0, cols, rows);
        Self {
            buf: Buffer::empty(area),
            cursor: None,
            title: String::new(),
            links: vec![0; area.area() as usize],
            urls: Vec::new(),
        }
    }

    pub fn area(&self) -> Rect {
        self.buf.area
    }

    /// Writes one line of text and returns the column after it. Text that does
    /// not fit in `max` columns ends in an ellipsis.
    pub fn text(&mut self, x: u16, y: u16, max: u16, text: &str, style: Style) -> u16 {
        let area = self.area();
        if y >= area.bottom() || x >= area.right() {
            return x;
        }
        let max = max.min(area.right() - x);
        let chars: Vec<char> = text.chars().filter(|c| char_width(*c) > 0).collect();
        let total: u32 = chars.iter().map(|c| char_width(*c) as u32).sum();
        let cut = total > max as u32;
        let room = if cut { max.saturating_sub(1) } else { max };
        let mut at = 0;
        for c in chars {
            let w = char_width(c);
            if at + w > room {
                break;
            }
            let cell = &mut self.buf[(x + at, y)];
            cell.set_char(c).set_style(style);
            if w == 2 {
                self.buf[(x + at + 1, y)].set_symbol("").set_style(style);
            }
            at += w;
        }
        if cut && max > 0 {
            self.buf[(x + at, y)]
                .set_symbol(crate::glyphs::ELLIPSIS)
                .set_style(style);
            at += 1;
        }
        x + at
    }

    pub fn fill(&mut self, area: Rect, style: Style) {
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(cell) = self.buf.cell_mut((x, y)) {
                    cell.reset();
                    cell.set_style(style);
                }
            }
        }
        self.unlink(area);
    }

    fn unlink(&mut self, area: Rect) {
        let area = area.intersection(self.area());
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let at = self.buf.index_of(x, y);
                self.links[at] = 0;
            }
        }
    }

    pub fn link(&mut self, x: u16, y: u16, id: &str, url: &str) {
        if id.chars().chain(url.chars()).any(char::is_control) {
            return;
        }
        let found = self.urls.iter().position(|(i, u)| i == id && u == url);
        let at = found.unwrap_or_else(|| {
            self.urls.push((id.to_string(), url.to_string()));
            self.urls.len() - 1
        });
        if at < u16::MAX as usize {
            let cell = self.buf.index_of(x, y);
            self.links[cell] = at as u16 + 1;
        }
    }

    fn url(&self, at: usize) -> Option<&(String, String)> {
        match self.links[at] {
            0 => None,
            n => self.urls.get(n as usize - 1),
        }
    }

    /// Draws everything outside `keep` in one color.
    pub fn fade_around(&mut self, keep: Rect, color: Color) {
        let area = self.area();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if !keep.contains((x, y).into()) {
                    let cell = &mut self.buf[(x, y)];
                    cell.fg = color;
                    cell.bg = Color::Reset;
                    cell.modifier = Modifier::empty();
                }
            }
        }
    }

    #[cfg(test)]
    pub fn to_text(&self) -> String {
        let area = self.area();
        let mut out = String::new();
        for y in 0..area.height {
            let mut line = String::new();
            for x in 0..area.width {
                line.push_str(self.buf[(x, y)].symbol());
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    /// The escape codes that turn `prev` on the terminal into this frame.
    pub fn diff(&self, prev: Option<&Frame>, truecolor: bool) -> Vec<u8> {
        let area = self.area();
        let prev = prev.filter(|p| p.area() == area);
        let mut out = String::from("\x1b[?2026h\x1b[?25l");
        let start = out.len();
        if prev.is_none() {
            out.push_str("\x1b[0m\x1b[2J");
        }
        let mut pen = Pen {
            truecolor,
            ..Pen::default()
        };
        for y in 0..area.height {
            for (from, to) in self.changed(prev, y) {
                self.write_run(&mut out, &mut pen, y, from, to);
            }
        }
        if pen.linked {
            out.push_str("\x1b]8;;\x1b\\");
        }
        if pen.style.is_some() {
            out.push_str("\x1b[0m");
        }
        if prev.is_none_or(|p| p.title != self.title) {
            let _ = write!(out, "\x1b]2;{}\x1b\\", self.title);
        }
        let moved = prev.is_none_or(|p| p.cursor != self.cursor);
        if out.len() == start && !moved {
            return Vec::new();
        }
        if let Some(c) = self.cursor {
            let shape = match c.shape {
                CursorShape::Underline => 4,
                CursorShape::Beam => 6,
                _ => 2,
            };
            let _ = write!(out, "\x1b[{shape} q\x1b[{};{}H\x1b[?25h", c.y + 1, c.x + 1);
        }
        out.push_str("\x1b[?2026l");
        out.into_bytes()
    }

    fn same(&self, prev: &Frame, x: u16, y: u16) -> bool {
        let at = self.buf.index_of(x, y);
        let (a, b) = (&self.buf.content[at], &prev.buf.content[at]);
        a.symbol() == b.symbol()
            && a.fg == b.fg
            && a.bg == b.bg
            && a.modifier == b.modifier
            && (self.links[at] | prev.links[at] == 0 || self.url(at) == prev.url(at))
    }

    fn changed(&self, prev: Option<&Frame>, y: u16) -> Vec<(u16, u16)> {
        let width = self.area().width;
        let Some(prev) = prev else {
            return vec![(0, width)];
        };
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for x in (0..width).filter(|x| !self.same(prev, *x, y)) {
            let wide = cell_width(&self.buf[(x, y)]).max(cell_width(&prev.buf[(x, y)]));
            let end = (x + wide).min(width);
            match runs.last_mut() {
                Some(last) if x <= last.1 + JOIN => last.1 = last.1.max(end),
                _ => runs.push((x, end)),
            }
        }
        for run in &mut runs {
            // Never start in the second half of a wide character.
            for buf in [&self.buf, &prev.buf] {
                if run.0 > 0 && cell_width(&buf[(run.0 - 1, y)]) == 2 {
                    run.0 -= 1;
                }
            }
        }
        runs
    }

    fn write_run(&self, out: &mut String, pen: &mut Pen, y: u16, from: u16, to: u16) {
        let _ = write!(out, "\x1b[{};{}H", y + 1, from + 1);
        let width = self.area().width;
        let mut x = from;
        while x < to {
            let at = self.buf.index_of(x, y);
            let cell = &self.buf.content[at];
            pen.link(out, self.url(at));
            pen.set(out, cell);
            let w = cell_width(cell);
            if cell.symbol().is_empty() || x + w > width {
                out.push(' ');
                x += 1;
                continue;
            }
            out.push_str(cell.symbol());
            x += w;
            // Terminals disagree on the width of joined characters, so say where the next cell is.
            if cell.symbol().chars().nth(1).is_some() && x < width {
                let _ = write!(out, "\x1b[{}G", x + 1);
            }
        }
    }
}

#[derive(Default)]
struct Pen {
    style: Option<(Color, Color, Modifier)>,
    link: Option<(String, String)>,
    linked: bool,
    truecolor: bool,
}

impl Pen {
    fn link(&mut self, out: &mut String, url: Option<&(String, String)>) {
        if self.link.as_ref() == url {
            return;
        }
        match url {
            Some((id, uri)) => {
                let _ = write!(out, "\x1b]8;id={id};{uri}\x1b\\");
            }
            None => out.push_str("\x1b]8;;\x1b\\"),
        }
        self.linked = url.is_some();
        self.link = url.cloned();
    }

    fn set(&mut self, out: &mut String, cell: &Cell) {
        let want = (cell.fg, cell.bg, cell.modifier);
        if self.style == Some(want) {
            return;
        }
        self.style = Some(want);
        out.push_str("\x1b[0");
        for (flag, code) in [
            (Modifier::BOLD, 1),
            (Modifier::DIM, 2),
            (Modifier::ITALIC, 3),
            (Modifier::UNDERLINED, 4),
            (Modifier::REVERSED, 7),
            (Modifier::HIDDEN, 8),
            (Modifier::CROSSED_OUT, 9),
        ] {
            if cell.modifier.contains(flag) {
                let _ = write!(out, ";{code}");
            }
        }
        self.color(out, cell.fg, 38);
        self.color(out, cell.bg, 48);
        out.push('m');
    }

    fn color(&self, out: &mut String, color: Color, base: u8) {
        let _ = match color {
            Color::Rgb(r, g, b) if self.truecolor => write!(out, ";{base};2;{r};{g};{b}"),
            Color::Rgb(r, g, b) => write!(out, ";{base};5;{}", nearest(r, g, b)),
            Color::Indexed(n) => write!(out, ";{base};5;{n}"),
            _ => Ok(()),
        };
    }
}

/// The closest color in the fixed part of the 256-color palette.
fn nearest(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| -> (u8, i32) {
        let steps = [0, 95, 135, 175, 215, 255];
        let i = (0..6)
            .min_by_key(|i| (steps[*i] - v as i32).abs())
            .unwrap_or(0);
        (i as u8, steps[i])
    };
    let off = |x: (i32, i32, i32)| {
        let d = (x.0 - r as i32, x.1 - g as i32, x.2 - b as i32);
        d.0 * d.0 + d.1 * d.1 + d.2 * d.2
    };
    let (lr, lg, lb) = (level(r), level(g), level(b));
    let mean = (r as i32 + g as i32 + b as i32) / 3;
    let step = ((mean - 8).max(0) / 10).min(23);
    let gray = 8 + step * 10;
    if off((gray, gray, gray)) < off((lr.1, lg.1, lb.1)) {
        232 + step as u8
    } else {
        16 + 36 * lr.0 + 6 * lg.0 + lb.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(frames: &[&Frame]) -> String {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term, test::TermSize};
        use alacritty_terminal::vte::ansi::Processor;
        let area = frames[0].area();
        let size = TermSize::new(area.width as usize, area.height as usize);
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        let mut prev = None;
        for f in frames {
            parser.advance(&mut term, &f.diff(prev, true));
            prev = Some(*f);
        }
        let mut lines = vec![String::new(); area.height as usize];
        for cell in term.grid().display_iter() {
            let spacer = alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER;
            if !cell.flags.contains(spacer) {
                lines[cell.point.line.0 as usize].push(cell.c);
            }
        }
        lines
            .iter()
            .map(|l| format!("{}\n", l.trim_end()))
            .collect()
    }

    #[test]
    fn drawing_only_the_changes_gives_the_same_screen() {
        let plain = Style::new();
        let mut a = Frame::new(20, 3);
        a.text(0, 0, 20, "hello \u{4f60}\u{597d} there", plain);
        a.text(2, 2, 20, "last line", plain);
        let mut b = Frame::new(20, 3);
        b.text(0, 0, 20, "hello x\u{4f60} there", plain);
        b.text(2, 1, 20, "moved", plain);
        assert_eq!(shown(&[&a]), a.to_text());
        assert_eq!(shown(&[&a, &b]), b.to_text());
        assert_eq!(shown(&[&a, &b, &a]), a.to_text());
    }

    #[test]
    fn an_unchanged_frame_writes_nothing() {
        let mut a = Frame::new(10, 2);
        a.text(0, 0, 10, "same", Style::new());
        let mut b = Frame::new(10, 2);
        b.text(0, 0, 10, "same", Style::new());
        assert!(b.diff(Some(&a), true).is_empty());
    }

    #[test]
    fn long_text_ends_in_an_ellipsis() {
        let mut f = Frame::new(10, 1);
        assert_eq!(f.text(0, 0, 5, "abcdefgh", Style::new()), 5);
        assert_eq!(f.to_text(), "abcd\u{2026}\n");
    }

    #[test]
    fn colors_fall_back_to_the_palette() {
        assert_eq!(nearest(255, 0, 0), 196);
        assert_eq!(nearest(128, 128, 128), 244);
    }
}

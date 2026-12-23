use alacritty_terminal::term::TermMode;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

/// One key press with its modifiers, as bindings name it (`ctrl+q`, `%`, `shift+left`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

const NAMED: &[(&str, KeyCode)] = &[
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("space", KeyCode::Char(' ')),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
];

impl Chord {
    pub fn new(code: KeyCode, mods: KeyModifiers) -> Self {
        let mut mods = mods
            & (KeyModifiers::CONTROL
                | KeyModifiers::ALT
                | KeyModifiers::SHIFT
                | KeyModifiers::SUPER);
        let code = match code {
            KeyCode::BackTab => {
                mods |= KeyModifiers::SHIFT;
                KeyCode::Tab
            }
            KeyCode::Char(c) => {
                let shifted = mods.contains(KeyModifiers::SHIFT);
                mods -= KeyModifiers::SHIFT;
                match c.to_uppercase().next() {
                    Some(up) if shifted && c.is_ascii_alphabetic() => KeyCode::Char(up),
                    _ => KeyCode::Char(c),
                }
            }
            other => other,
        };
        Self { code, mods }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut mods = KeyModifiers::NONE;
        let mut rest = text.trim();
        while let Some((head, tail)) = rest.split_once('+') {
            if tail.is_empty() {
                break;
            }
            mods |= match head.to_ascii_lowercase().as_str() {
                "ctrl" => KeyModifiers::CONTROL,
                "alt" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                "super" => KeyModifiers::SUPER,
                _ => return None,
            };
            rest = tail;
        }
        let lower = rest.to_ascii_lowercase();
        let code = if let Some((_, code)) = NAMED.iter().find(|(name, _)| *name == lower) {
            *code
        } else if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            KeyCode::F(n)
        } else {
            let mut chars = rest.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            KeyCode::Char(c)
        };
        Some(Self::new(code, mods))
    }
}

impl From<&KeyEvent> for Chord {
    fn from(key: &KeyEvent) -> Self {
        Self::new(key.code, key.modifiers)
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (flag, name) in [
            (KeyModifiers::CONTROL, "ctrl+"),
            (KeyModifiers::ALT, "alt+"),
            (KeyModifiers::SUPER, "super+"),
            (KeyModifiers::SHIFT, "shift+"),
        ] {
            if self.mods.contains(flag) {
                f.write_str(name)?;
            }
        }
        if let Some((name, _)) = NAMED.iter().find(|(_, code)| *code == self.code) {
            return f.write_str(name);
        }
        match self.code {
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::F(n) => write!(f, "f{n}"),
            other => write!(f, "{other:?}"),
        }
    }
}

fn modifier_code(mods: KeyModifiers) -> u8 {
    let mut n = 0;
    for (flag, bit) in [
        (KeyModifiers::SHIFT, 1),
        (KeyModifiers::ALT, 2),
        (KeyModifiers::CONTROL, 4),
        (KeyModifiers::SUPER, 8),
    ] {
        if mods.contains(flag) {
            n |= bit;
        }
    }
    n + 1
}

/// The bytes a program in a pane expects for `key`, given the modes it has set.
pub fn encode_key(key: &KeyEvent, mode: TermMode) -> Vec<u8> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    let mut mods = key.modifiers;
    let code = match key.code {
        KeyCode::BackTab => {
            mods |= KeyModifiers::SHIFT;
            KeyCode::Tab
        }
        code => code,
    };
    if let Some(seq) = encode_functional(code, mods, mode) {
        return seq;
    }
    let point = match code {
        KeyCode::Char(c) => c,
        KeyCode::Enter => '\r',
        KeyCode::Tab => '\t',
        KeyCode::Backspace => '\x7f',
        KeyCode::Esc => '\x1b',
        _ => return Vec::new(),
    };
    let is_text = matches!(code, KeyCode::Char(_));
    let bare = (mods - KeyModifiers::SHIFT).is_empty();
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    if mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
        let plain = if is_text {
            bare
        } else {
            mods.is_empty() && code != KeyCode::Esc
        };
        if all || !plain {
            return encode_kitty(point, is_text && bare, mods, mode);
        }
    }
    encode_legacy(code, point, mods)
}

fn encode_kitty(point: char, is_text: bool, mut mods: KeyModifiers, mode: TermMode) -> Vec<u8> {
    let mut base = point;
    if point.is_uppercase() {
        base = point.to_lowercase().next().unwrap_or(point);
        mods |= KeyModifiers::SHIFT;
    }
    let mut out = format!("\x1b[{}", base as u32);
    if base != point && mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
        out.push_str(&format!(":{}", point as u32));
    }
    let text = is_text && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT);
    let m = modifier_code(mods);
    if m != 1 || text {
        out.push_str(&format!(";{m}"));
    }
    if text {
        out.push_str(&format!(";{}", point as u32));
    }
    out.push('u');
    out.into_bytes()
}

fn encode_legacy(code: KeyCode, point: char, mods: KeyModifiers) -> Vec<u8> {
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let mut out = Vec::new();
    if mods.contains(KeyModifiers::ALT) {
        out.push(0x1b);
    }
    match code {
        KeyCode::Tab if mods.contains(KeyModifiers::SHIFT) => out.extend(b"\x1b[Z"),
        KeyCode::Backspace if ctrl => out.push(0x08),
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            c @ 'a'..='z' => out.push(c as u8 - b'a' + 1),
            ' ' | '@' | '2' => out.push(0),
            '[' | '3' => out.push(0x1b),
            '\\' | '4' => out.push(0x1c),
            ']' | '5' => out.push(0x1d),
            '^' | '6' => out.push(0x1e),
            '_' | '/' | '7' => out.push(0x1f),
            '?' | '8' => out.push(0x7f),
            c => out.extend(c.encode_utf8(&mut [0; 4]).bytes()),
        },
        _ => out.extend(point.encode_utf8(&mut [0; 4]).bytes()),
    }
    out
}

fn encode_functional(code: KeyCode, mods: KeyModifiers, mode: TermMode) -> Option<Vec<u8>> {
    let m = modifier_code(mods);
    let letter = |c: char, app: bool| {
        if m != 1 {
            format!("\x1b[1;{m}{c}")
        } else if app {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| {
        if m != 1 {
            format!("\x1b[{n};{m}~")
        } else {
            format!("\x1b[{n}~")
        }
    };
    let app = mode.contains(TermMode::APP_CURSOR);
    let kitty = mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL);
    let seq = match code {
        KeyCode::Up => letter('A', app),
        KeyCode::Down => letter('B', app),
        KeyCode::Right => letter('C', app),
        KeyCode::Left => letter('D', app),
        KeyCode::Home => letter('H', app),
        KeyCode::End => letter('F', app),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(3) if kitty => tilde(13),
        KeyCode::F(n @ 1..=4) => letter((b'P' + n - 1) as char, true),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        _ => return None,
    };
    Some(seq.into_bytes())
}

/// The bytes for a mouse event at `(x, y)` inside a pane, if its program asked for it.
pub fn encode_mouse(ev: &MouseEvent, x: u16, y: u16, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match ev.kind {
        MouseEventKind::Down(b) => (button(b), false),
        MouseEventKind::Up(b) => (button(b), true),
        MouseEventKind::Drag(b)
            if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) =>
        {
            (button(b) + 32, false)
        }
        MouseEventKind::Moved if mode.contains(TermMode::MOUSE_MOTION) => (35, false),
        MouseEventKind::ScrollUp => (64, false),
        MouseEventKind::ScrollDown => (65, false),
        MouseEventKind::ScrollLeft => (66, false),
        MouseEventKind::ScrollRight => (67, false),
        _ => return None,
    };
    for (flag, bit) in [
        (KeyModifiers::SHIFT, 4),
        (KeyModifiers::ALT, 8),
        (KeyModifiers::CONTROL, 16),
    ] {
        if ev.modifiers.contains(flag) {
            code += bit;
        }
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", x + 1, y + 1).into_bytes());
    }
    if x > 222 || y > 222 {
        return None;
    }
    let code = if release { 3 } else { code };
    Some(vec![
        0x1b,
        b'[',
        b'M',
        code + 32,
        x as u8 + 33,
        y as u8 + 33,
    ])
}

pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // Without escapes the text cannot end the paste early.
        let clean = text.replace(['\x1b', '\u{9b}'], "");
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(chord: &str, mode: TermMode) -> String {
        let c = Chord::parse(chord).unwrap();
        String::from_utf8(encode_key(&KeyEvent::new(c.code, c.mods), mode)).unwrap()
    }

    #[test]
    fn chords_round_trip_through_text() {
        for text in [
            "ctrl+q",
            "%",
            "shift+left",
            "space",
            "alt+1",
            "Q",
            "f5",
            "+",
            "ctrl++",
        ] {
            assert_eq!(Chord::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Chord::parse("hyper+x"), None);
        assert_eq!(Chord::parse("word"), None);
    }

    #[test]
    fn shift_is_folded_into_letters() {
        let typed = KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT);
        assert_eq!(Chord::from(&typed), Chord::parse("Q").unwrap());
        let percent = KeyEvent::new(KeyCode::Char('%'), KeyModifiers::SHIFT);
        assert_eq!(Chord::from(&percent), Chord::parse("%").unwrap());
    }

    #[test]
    fn legacy_keys() {
        let m = TermMode::NONE;
        assert_eq!(enc("ctrl+c", m), "\x03");
        assert_eq!(enc("alt+b", m), "\x1bb");
        assert_eq!(enc("shift+tab", m), "\x1b[Z");
        assert_eq!(enc("esc", m), "\x1b");
        assert_eq!(enc("shift+enter", m), "\r");
        assert_eq!(enc("up", m), "\x1b[A");
        assert_eq!(enc("up", TermMode::APP_CURSOR), "\x1bOA");
        assert_eq!(enc("ctrl+right", m), "\x1b[1;5C");
        assert_eq!(enc("delete", m), "\x1b[3~");
        assert_eq!(enc("f5", m), "\x1b[15~");
    }

    #[test]
    fn kitty_keys() {
        let m = TermMode::DISAMBIGUATE_ESC_CODES;
        assert_eq!(enc("shift+enter", m), "\x1b[13;2u");
        assert_eq!(enc("enter", m), "\r");
        assert_eq!(enc("esc", m), "\x1b[27u");
        assert_eq!(enc("ctrl+c", m), "\x1b[99;5u");
        assert_eq!(enc("a", m), "a");
        assert_eq!(enc("A", m), "A");
        assert_eq!(enc("up", m), "\x1b[A");
        let all = m | TermMode::REPORT_ALL_KEYS_AS_ESC;
        assert_eq!(enc("a", all), "\x1b[97u");
        assert_eq!(enc("enter", all), "\x1b[13u");
    }

    #[test]
    fn mouse_reports_only_what_was_asked_for() {
        let ev = |kind| MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let down = ev(MouseEventKind::Down(MouseButton::Left));
        assert_eq!(encode_mouse(&down, 4, 2, TermMode::SGR_MOUSE), None);
        let m = TermMode::SGR_MOUSE | TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(encode_mouse(&down, 4, 2, m).unwrap(), b"\x1b[<0;5;3M");
        assert_eq!(encode_mouse(&ev(MouseEventKind::Moved), 4, 2, m), None);
    }

    #[test]
    fn pasted_text_cannot_end_the_paste_early() {
        for text in ["a\x1b[201~b", "a\x1b[20\x1b[200~1~b"] {
            let out = encode_paste(text, TermMode::BRACKETED_PASTE);
            let inside = &out[6..out.len() - 6];
            assert!(!inside.contains(&0x1b));
        }
        assert_eq!(encode_paste("a\nb", TermMode::NONE), b"a\rb");
    }
}

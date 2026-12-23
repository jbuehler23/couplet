use std::collections::HashMap;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyModifiers};
use serde::Deserialize;

use crate::actions::{ACTIONS, Action, SHORTCUTS};
use crate::keys::Chord;
use crate::proto::Rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notify {
    Desktop,
    Bell,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Restore {
    /// Start every session of a space when it opens.
    All,
    /// Start a tab's sessions when the tab is first shown.
    Tab,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Binding {
    One(String),
    Many(Vec<String>),
    Off(bool),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    prefix: String,
    accent: String,
    claude: Vec<String>,
    shell: Option<String>,
    notify: Notify,
    restore: Restore,
    scrollback: usize,
    idle_stop_minutes: u64,
    keys: HashMap<String, Binding>,
    shortcuts: HashMap<String, Binding>,
}

impl Default for File {
    fn default() -> Self {
        Self {
            prefix: "ctrl+q".into(),
            accent: "#d77757".into(),
            claude: vec!["claude".into()],
            shell: None,
            notify: Notify::Desktop,
            restore: Restore::All,
            scrollback: 5000,
            idle_stop_minutes: 30,
            keys: HashMap::new(),
            shortcuts: HashMap::new(),
        }
    }
}

pub struct Config {
    pub prefix: Chord,
    pub accent: Rgb,
    pub claude: Vec<String>,
    pub shell: Option<String>,
    pub notify: Notify,
    pub restore: Restore,
    pub scrollback: usize,
    pub idle_stop_minutes: u64,
    /// Keys that follow the prefix.
    pub keys: Vec<(Chord, Action)>,
    /// Keys that work without the prefix.
    pub shortcuts: Vec<(Chord, Action)>,
}

pub fn path() -> PathBuf {
    if let Some(path) = std::env::var_os("COUPLET_CONFIG") {
        return path.into();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::paths::home().join(".config"));
    base.join("couplet/config.toml")
}

fn parse_rgb(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

fn types_text(chord: Chord) -> bool {
    let shifted = chord.mods - KeyModifiers::SHIFT;
    let text = matches!(
        chord.code,
        KeyCode::Char(_) | KeyCode::Enter | KeyCode::Backspace | KeyCode::Esc | KeyCode::Tab
    );
    text && shifted.is_empty()
}

/// Reads a table of keys by action, with `defaults` for the actions it leaves out.
fn bind(
    own: &HashMap<String, Binding>,
    table: &str,
    defaults: impl Fn(&str) -> &'static [&'static str],
) -> Result<Vec<(Chord, Action)>, String> {
    if let Some(id) = own.keys().find(|id| !ACTIONS.iter().any(|d| d.id == **id)) {
        return Err(format!("unknown action `{id}` in [{table}]"));
    }
    let mut keys = Vec::new();
    for def in ACTIONS {
        let names: Vec<String> = match own.get(def.id) {
            None => defaults(def.id).iter().map(|k| k.to_string()).collect(),
            Some(Binding::One(key)) => vec![key.clone()],
            Some(Binding::Many(list)) => list.clone(),
            Some(Binding::Off(false)) => Vec::new(),
            Some(Binding::Off(true)) => {
                return Err(format!("`{}` takes a key, a list or false", def.id));
            }
        };
        for name in names {
            let chord =
                Chord::parse(&name).ok_or_else(|| format!("bad key `{name}` for `{}`", def.id))?;
            if matches!(chord.code, KeyCode::Char('0'..='9')) && chord.mods.is_empty() {
                return Err(format!("`{name}` is reserved for choosing tabs"));
            }
            keys.push((chord, def.action, own.contains_key(def.id)));
        }
    }
    // A key the person set wins over a default on the same key.
    keys.sort_by_key(|(_, _, own)| !own);
    Ok(keys.into_iter().map(|(c, a, _)| (c, a)).collect())
}

impl Config {
    /// Reads the config file. A missing file gives the defaults.
    pub fn load() -> Result<Self, String> {
        let path = path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let prefix =
            Chord::parse(&file.prefix).ok_or_else(|| format!("bad prefix `{}`", file.prefix))?;
        let accent = parse_rgb(&file.accent)
            .ok_or_else(|| format!("bad accent `{}`, use #rrggbb", file.accent))?;
        if file.claude.is_empty() {
            return Err("`claude` needs a command".into());
        }
        let keys = bind(&file.keys, "keys", |id| {
            let def = ACTIONS.iter().find(|d| d.id == id);
            def.map_or(&[], |d| d.keys)
        })?;
        let shortcuts = bind(&file.shortcuts, "shortcuts", |id| {
            let shortcut = SHORTCUTS.iter().find(|(name, _)| *name == id);
            shortcut.map_or(&[], |(_, keys)| keys)
        })?;
        if let Some((chord, _)) = shortcuts.iter().find(|(c, _)| types_text(*c)) {
            return Err(format!("`{chord}` in [shortcuts] would block typing"));
        }
        Ok(Self {
            prefix,
            accent,
            claude: file.claude,
            shell: file.shell,
            notify: file.notify,
            restore: file.restore,
            scrollback: file.scrollback.min(100_000),
            idle_stop_minutes: file.idle_stop_minutes,
            keys,
            shortcuts,
        })
    }

    pub fn action(&self, chord: Chord) -> Option<Action> {
        self.keys.iter().find(|(c, _)| *c == chord).map(|(_, a)| *a)
    }

    pub fn shortcut(&self, chord: Chord) -> Option<Action> {
        let found = self.shortcuts.iter().find(|(c, _)| *c == chord);
        found.map(|(_, a)| *a)
    }

    pub fn key_for(&self, action: Action) -> Option<Chord> {
        self.keys
            .iter()
            .find(|(c, a)| *a == action && self.action(*c) == Some(action))
            .map(|(c, _)| *c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_no_two_actions_on_one_key() {
        let c = Config::parse("").unwrap();
        for (i, (chord, action)) in c.keys.iter().enumerate() {
            let clash = c.keys[i + 1..].iter().find(|(other, _)| other == chord);
            assert!(
                clash.is_none(),
                "{chord} is bound to {action:?} and {clash:?}"
            );
        }
    }

    #[test]
    fn own_keys_replace_defaults_and_win_clashes() {
        let c = Config::parse("[keys]\ntangent = \"x\"\nzoom = false\n").unwrap();
        assert_eq!(c.action(Chord::parse("x").unwrap()), Some(Action::Tangent));
        assert_eq!(c.action(Chord::parse("t").unwrap()), None);
        assert_eq!(c.key_for(Action::ClosePane), None);
        assert_eq!(c.key_for(Action::Zoom), None);
    }

    #[test]
    fn shortcuts_can_be_changed_and_turned_off() {
        let key = |k| Chord::parse(k).unwrap();
        let c = Config::parse("").unwrap();
        assert_eq!(c.shortcut(key("shift+left")), Some(Action::PrevTab));
        assert_eq!(c.shortcut(key("ctrl+pagedown")), Some(Action::NextTab));
        let c = Config::parse("[shortcuts]\nnext-tab = false\nzoom = \"alt+z\"\n").unwrap();
        assert_eq!(c.shortcut(key("shift+right")), None);
        assert_eq!(c.shortcut(key("alt+z")), Some(Action::Zoom));
        assert_eq!(c.action(key("n")), Some(Action::NextTab));
    }

    #[test]
    fn mistakes_are_named() {
        let err = |t: &str| Config::parse(t).err().unwrap();
        assert!(err("prefix = \"nope+x\"").contains("nope+x"));
        assert!(err("[keys]\nfly = \"x\"").contains("fly"));
        assert!(err("[keys]\nzoom = \"3\"").contains("reserved"));
        assert!(err("[shortcuts]\nfly = \"x\"").contains("[shortcuts]"));
        assert!(err("[shortcuts]\nzoom = \"z\"").contains("block typing"));
        assert!(err("colour = 1").contains("colour"));
    }
}

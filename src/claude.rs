//! What Claude Code keeps on disk about its sessions.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use serde_json::Value;

const TAIL: u64 = 256 << 10;
const HEAD: u64 = 128 << 10;

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Sets the folder Claude Code uses, which a client may have changed.
pub fn use_dir(dir: Option<PathBuf>) {
    *DIR.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

pub fn dir() -> PathBuf {
    let set = DIR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    set.unwrap_or_else(|| crate::paths::home().join(".claude"))
}

/// A running Claude process, from `sessions/<pid>.json`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Running {
    pub pid: u32,
    pub session_id: String,
    pub cwd: PathBuf,
    pub name: Option<String>,
    pub name_source: Option<String>,
    pub kind: Option<String>,
    /// Names a background session to `claude stop`.
    pub job_id: Option<String>,
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    #[serde(default)]
    pub started_at: u64,
    /// When the process started, in the system's own count.
    pub proc_start: Option<String>,
}

impl Running {
    /// The session's name, unless Claude only made one up from the folder.
    pub fn title(&self) -> Option<&String> {
        let made_up = self.name_source.as_deref() == Some("derived");
        self.name.as_ref().filter(|_| !made_up)
    }

    pub fn in_background(&self) -> bool {
        self.kind.as_deref() == Some("bg")
    }

    /// Whether ending it now would cut something short.
    pub fn is_occupied(&self) -> bool {
        !matches!(self.status.as_deref(), Some("idle") | None)
    }
}

pub fn running() -> Vec<Running> {
    let Ok(files) = std::fs::read_dir(dir().join("sessions")) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok())
        .filter(|r: &Running| crate::process::is(r.pid, r.proc_start.as_deref()))
        .collect()
}

pub fn transcript(id: &str) -> Option<PathBuf> {
    if uuid::Uuid::parse_str(id).is_err() {
        return None;
    }
    let file = format!("{id}.jsonl");
    std::fs::read_dir(dir().join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(&file))
        .find(|p| p.is_file())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub id: String,
    pub title: String,
    pub folder: Option<PathBuf>,
    pub modified: u64,
}

fn read_part(path: &Path, from_end: bool, len: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    if from_end {
        let size = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(len))).ok()?;
    }
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn field(text: &str, kind: &str, key: &str) -> Option<String> {
    let tag = format!("\"type\":\"{kind}\"");
    text.lines()
        .rev()
        .filter(|l| l.contains(&tag))
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            Some(v.get(key)?.as_str()?.trim().to_string()).filter(|s| !s.is_empty())
        })
}

fn first_prompt(text: &str) -> Option<String> {
    text.lines()
        .filter(|l| l.contains("\"type\":\"user\""))
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let content = v.get("message")?.get("content")?;
            let text = match content {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .find_map(|p| p.get("text")?.as_str())?
                    .to_string(),
                _ => return None,
            };
            let line = text
                .lines()
                .find(|l| !l.trim().is_empty())?
                .trim()
                .to_string();
            (!line.starts_with('<')).then_some(line)
        })
}

pub fn title(path: &Path) -> Option<String> {
    let tail = read_part(path, true, TAIL)?;
    field(&tail, "custom-title", "customTitle")
        .or_else(|| field(&tail, "ai-title", "aiTitle"))
        .or_else(|| first_prompt(&read_part(path, false, HEAD)?))
}

/// The name Claude Code gives the folder with the transcripts of `folder`.
fn project_name(folder: &Path) -> String {
    let text = folder.to_string_lossy();
    let units = text.encode_utf16().map(|u| u8::try_from(u).unwrap_or(b'-'));
    let plain = units.map(|c| if c.is_ascii_alphanumeric() { c } else { b'-' });
    plain.map(char::from).collect()
}

/// The folders named in a part of a transcript.
fn folders(text: &str) -> impl Iterator<Item = PathBuf> {
    const KEY: &str = "\"cwd\":";
    text.match_indices(KEY).filter_map(|(i, _)| {
        let value = serde_json::Deserializer::from_str(&text[i + KEY.len()..]);
        value.into_iter::<PathBuf>().next()?.ok()
    })
}

fn saved_in(project: &str) -> Vec<Saved> {
    let Ok(files) = std::fs::read_dir(dir().join("projects").join(project)) else {
        return Vec::new();
    };
    let read = |path: PathBuf| {
        let id = path.file_name()?.to_str()?.strip_suffix(".jsonl")?;
        uuid::Uuid::parse_str(id).ok()?;
        let modified = path.metadata().ok()?.modified().ok()?;
        let (head, tail) = (
            read_part(&path, false, HEAD)?,
            read_part(&path, true, TAIL)?,
        );
        // Claude can move to other folders later, and resumes from the first.
        let named = || folders(&head).chain(folders(&tail));
        let folder = named()
            .find(|f| project_name(f) == project)
            .or_else(|| named().next());
        Some(Saved {
            id: id.to_string(),
            title: title(&path)?,
            folder,
            modified: modified.duration_since(UNIX_EPOCH).ok()?.as_secs(),
        })
    };
    files.flatten().filter_map(|f| read(f.path())).collect()
}

/// Puts the conversations of `first` before those of other folders. Folders and
/// their conversations are ordered by when they were last used.
fn arrange(saved: &mut [Saved], first: &Path) {
    let mut latest: HashMap<Option<PathBuf>, u64> = HashMap::new();
    for s in saved.iter() {
        let at = latest.entry(s.folder.clone()).or_default();
        *at = s.modified.max(*at);
    }
    saved.sort_by_cached_key(|s| {
        (
            s.folder.as_deref() != Some(first),
            Reverse(latest[&s.folder]),
            s.folder.clone(),
            Reverse(s.modified),
        )
    });
}

/// Finds every saved conversation. Calls `found` with those of `first`, then
/// with all of them and `true`.
pub fn saved(first: &Path, mut found: impl FnMut(Vec<Saved>, bool)) {
    let own = project_name(first);
    let mut all = saved_in(&own);
    for s in &mut all {
        s.folder.get_or_insert_with(|| first.to_path_buf());
    }
    arrange(&mut all, first);
    found(all.clone(), false);
    let projects = std::fs::read_dir(dir().join("projects"));
    for project in projects.into_iter().flatten().flatten() {
        match project.file_name().to_str() {
            Some(name) if name != own => all.extend(saved_in(name)),
            _ => {}
        }
    }
    all.retain(|s| s.folder.is_some());
    arrange(&mut all, first);
    found(all, true);
}

/// Variables a Claude process sets for its children. A session started with
/// them would take itself for a part of the one that opened Couplet.
pub fn clean_env(env: impl IntoIterator<Item = (String, String)>) -> HashMap<String, String> {
    const EXACT: &[&str] = &[
        "AI_AGENT",
        "CLAUDECODE",
        "CLAUDE_EFFORT",
        "CLAUDE_PID",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS",
        "CLAUDE_CODE_PERSONS_COREDUMP_FILTER",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_SSE_PORT",
        "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
        "COREPACK_ENABLE_AUTO_PIN",
        "NoDefaultCurrentDirectoryInExePath",
        "TERMINFO",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "TERM_SESSION_ID",
        "TMUX",
        "TMUX_PANE",
        "COLUMNS",
        "LINES",
    ];
    const PREFIX: &[&str] = &[
        "CLAUDE_CODE_CHILD_",
        "CLAUDE_CODE_MESSAGING_",
        "COUPLET_",
        "GHOSTTY_",
        "KITTY_",
        "WEZTERM_",
        "ITERM_",
        "ALACRITTY_",
    ];
    env.into_iter()
        .filter(|(k, v)| {
            !EXACT.contains(&k.as_str())
                && !PREFIX.iter().any(|p| k.starts_with(p))
                && !(k == "GIT_EDITOR" && v == "true")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_the_person_gave_beats_the_generated_one() {
        let text = concat!(
            "{\"type\":\"custom-title\",\"customTitle\":\"mine\"}\n",
            "{\"type\":\"ai-title\",\"aiTitle\":\"generated\"}\n",
        );
        let dir = std::env::temp_dir().join(format!("couplet-title-{}", std::process::id()));
        std::fs::write(&dir, text).unwrap();
        assert_eq!(title(&dir).as_deref(), Some("mine"));
        std::fs::remove_file(&dir).unwrap();
    }

    #[test]
    fn the_first_typed_prompt_stands_in_for_a_title() {
        let text = concat!(
            "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"content\":\"hidden\"}}\n",
            "{\"type\":\"user\",\"message\":{\"content\":\"<command-name>x\"}}\n",
            "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"fix it\"}]}}\n",
        );
        assert_eq!(first_prompt(text).as_deref(), Some("fix it"));
    }

    #[test]
    fn a_transcript_names_its_folders() {
        let text =
            r#"{"cwd":"/a \"b\"","text":"\"cwd\":\"/no\""} {"cwd":null} {"cwd":"/c"} {"cwd":"/cu"#;
        let found: Vec<_> = folders(text).collect();
        assert_eq!(found, [PathBuf::from("/a \"b\""), PathBuf::from("/c")]);
        assert_eq!(project_name(Path::new("/a.b/c_d")), "-a-b-c-d");
    }

    #[test]
    fn conversations_are_grouped_by_folder_with_the_open_one_first() {
        let chat = |id: &str, folder: &str, modified| Saved {
            id: id.into(),
            title: id.into(),
            folder: Some(folder.into()),
            modified,
        };
        let mut all = [
            chat("1", "/old", 1),
            chat("2", "/new", 9),
            chat("3", "/here", 2),
            chat("4", "/old", 3),
            chat("5", "/new", 0),
            chat("6", "/here", 4),
        ];
        arrange(&mut all, Path::new("/here"));
        let ids: Vec<_> = all.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["6", "3", "2", "5", "4", "1"]);
    }

    #[test]
    fn the_parent_session_does_not_leak_into_new_ones() {
        let env = [
            ("CLAUDE_CODE_SESSION_ID", "x"),
            ("CLAUDE_CODE_MESSAGING_TOKEN", "x"),
            ("CLAUDE_CODE_USE_BEDROCK", "1"),
            ("CLAUDE_CONFIG_DIR", "/c"),
            ("GIT_EDITOR", "true"),
            ("PATH", "/bin"),
        ];
        let kept = clean_env(env.map(|(k, v)| (k.to_string(), v.to_string())));
        let mut names: Vec<_> = kept.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(
            names,
            ["CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CONFIG_DIR", "PATH"]
        );
    }
}

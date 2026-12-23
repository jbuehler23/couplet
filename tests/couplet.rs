//! Drives the real program in a terminal, with a script in place of Claude.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const CHAT: &str = "11111111-1111-4111-8111-111111111111";
const FAR: &str = "33333333-3333-4333-8333-333333333333";

const FAKE_CLAUDE: &str = r#"#!/bin/bash
D=$CLAUDE_CONFIG_DIR; args="$*"
if [ "$1" = stop ]; then
  echo "$args" >> $D/stops
  kill $(cat $D/jobs/$2); exit
fi
while [ $# -gt 0 ]; do
  case $1 in --resume|--session-id) id=$2; shift;; esac; shift
done
echo "$args" >> $D/starts
[ -e $D/broken ] && exit 1
[ -e $D/slow ] && sleep 1
f=$D/sessions/$$.json
if [ -e $D/nested ] && [ -z "$INNER" ]; then
  INNER=1 $0 --session-id 22222222-2222-4222-8222-222222222222 </dev/null &
fi
trap '[ -e $D/slowend ] && sleep 1.5; rm -f $f; exit 0' TERM HUP
echo '{"type":"user","message":{"content":"chat"}}' > $D/projects/p/$id.jsonl
echo "{\"pid\":$$,\"sessionId\":\"$id\",\"cwd\":\"$PWD\",\"startedAt\":$(date +%s)000,\"status\":\"${STATUS:-idle}\"$MORE}" > $f
[ -n "$JOB" ] && mkdir -p $D/jobs && echo $$ > $D/jobs/$JOB
[ -e $D/long ] && seq -f "line %g" 200 && echo needle.one && seq -f "line %g" 200
[ -e $D/fullscreen ] && printf '\e[?1049h' && stty raw -echo
echo "ready ${id:0:4}"
[ -e $D/fullscreen ] && echo "got $(head -c 2 | od -An -tx1 | xargs)"
while :; do sleep 0.2; done
"#;

struct World {
    dir: PathBuf,
}

impl World {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["claude/sessions", "claude/projects/p", "one", "two"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let fake = dir.join("claude.sh");
        std::fs::write(&fake, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&fake, PermissionsExt::from_mode(0o755)).unwrap();
        let config = format!("claude = [{:?}]\nshell = \"/bin/sh\"\n", fake);
        std::fs::write(dir.join("config.toml"), config).unwrap();
        Self { dir }
    }

    fn env(&self) -> Vec<(&'static str, String)> {
        let at = |p: &str| self.dir.join(p).display().to_string();
        vec![
            ("PATH", std::env::var("PATH").unwrap_or_default()),
            ("HOME", at("")),
            ("TERM", "xterm-256color".into()),
            ("CLAUDE_CONFIG_DIR", at("claude")),
            ("COUPLET_STATE_DIR", at("state")),
            (
                "COUPLET_RUNTIME_DIR",
                format!("/tmp/couplet-test-{}", self.tag()),
            ),
            ("COUPLET_CONFIG", at("config.toml")),
        ]
    }

    /// Socket paths have to be short, so they cannot be in the target folder.
    fn tag(&self) -> String {
        let name = self.dir.file_name().unwrap().to_string_lossy();
        format!("{}-{name}", std::process::id())
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_couplet"))
            .args(args)
            .env_clear()
            .envs(self.env())
            .output()
            .unwrap()
    }

    fn say(&self, args: &[&str]) -> String {
        String::from_utf8_lossy(&self.run(args).stdout)
            .trim()
            .to_string()
    }

    fn open(&self, folder: &str, size: (u16, u16), args: &[&str]) -> Screen {
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_couplet"));
        cmd.args(args);
        cmd.env_clear();
        for (k, v) in self.env() {
            cmd.env(k, v);
        }
        cmd.cwd(self.dir.join(folder));
        Screen::new(cmd, size)
    }

    /// A Claude process outside Couplet that has the chat open.
    fn claude_outside(&self, id: &str, env: &[(&str, &str)]) -> std::process::Child {
        let child = Command::new(self.dir.join("claude.sh"))
            .args(["--resume", id])
            .current_dir(self.dir.join("one"))
            .env_clear()
            .envs(self.env())
            .envs(env.iter().copied())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let record = format!("claude/sessions/{}.json", child.id());
        let limit = Instant::now() + Duration::from_secs(5);
        while !std::fs::read_to_string(self.dir.join(&record)).is_ok_and(|t| t.contains('}')) {
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(20));
        }
        child
    }

    /// Saves a chat with a title that was held in a folder of the test.
    fn save_titled(&self, id: &str, folder: &str, title: &str) {
        let folder = self.dir.join(folder).display().to_string();
        let project = folder.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let project = self.dir.join("claude/projects").join(project);
        std::fs::create_dir_all(&project).unwrap();
        let line = format!(
            "{{\"type\":\"user\",\"cwd\":{folder:?},\"message\":{{\"content\":{title:?}}}}}\n"
        );
        std::fs::write(project.join(format!("{id}.jsonl")), line).unwrap();
    }

    fn save_chat(&self, id: &str) {
        let line = "{\"type\":\"user\",\"message\":{\"content\":\"chat\"}}\n";
        let file = self.dir.join(format!("claude/projects/p/{id}.jsonl"));
        std::fs::write(file, line).unwrap();
    }

    fn flag(&self, name: &str) {
        std::fs::write(self.dir.join("claude").join(name), "").unwrap();
    }

    /// The arguments Claude was started with so far, and forgets them.
    fn starts(&self) -> Vec<String> {
        let file = self.dir.join("claude/starts");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let _ = std::fs::remove_file(file);
        text.lines().map(String::from).collect()
    }

    fn left(&self, token: &str) -> serde_json::Value {
        serde_json::from_str(&self.say(&["left", token])).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.run(&["stop"]);
        let _ = std::fs::remove_dir_all(format!("/tmp/couplet-test-{}", self.tag()));
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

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

/// A terminal with Couplet in it.
struct Screen {
    term: Arc<Mutex<Term<VoidListener>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
}

impl Screen {
    fn new(cmd: CommandBuilder, (cols, rows): (u16, u16)) -> Self {
        let size = PtySize {
            cols,
            rows,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pty = native_pty_system().openpty(size).unwrap();
        let child = pty.slave.spawn_command(cmd).unwrap();
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let term = Term::new(Config::default(), &Size(cols, rows), VoidListener);
        let term = Arc::new(Mutex::new(term));
        let (shown, answers) = (term.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buf = [0u8; 16384];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if buf[..n].windows(3).any(|w| w == b"\x1b[c") {
                    let _ = answers.lock().unwrap().write_all(b"\x1b[?62;c");
                }
                parser.advance(&mut *shown.lock().unwrap(), &buf[..n]);
            }
        });
        Self {
            term,
            writer,
            child,
            _master: pty.master,
        }
    }

    fn text(&self) -> String {
        let term = self.term.lock().unwrap();
        let mut out = String::new();
        let mut line = None;
        for cell in term.grid().display_iter() {
            if line
                .replace(cell.point.line)
                .is_some_and(|l| l != cell.point.line)
            {
                out.push('\n');
            }
            out.push(cell.c);
        }
        out
    }

    fn wait(&self, what: &str, ok: impl Fn(&str) -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !ok(&self.text()) {
            assert!(Instant::now() < limit, "no {what} in:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for(&self, text: &str) {
        self.wait(text, |t| t.contains(text));
    }

    fn send(&self, keys: &str) {
        self.writer
            .lock()
            .unwrap()
            .write_all(keys.as_bytes())
            .unwrap();
    }

    /// Presses the prefix and then a key.
    fn act(&self, key: &str) {
        self.send("\x11");
        std::thread::sleep(Duration::from_millis(60));
        self.send(key);
        std::thread::sleep(Duration::from_millis(150));
    }

    /// Waits until Couplet has ended by itself.
    fn ended(mut self) -> bool {
        let limit = Instant::now() + Duration::from_secs(10);
        while Instant::now() < limit {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("still open:\n{}", self.text());
    }

    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const WIDE: (u16, u16) = (160, 40);

fn idle(n: usize) -> impl Fn(&str) -> bool {
    move |t| {
        let rows = t.lines().filter(|l| {
            let mut c = l.chars().skip(2);
            c.next() == Some('\u{2219}') && c.next() == Some(' ')
        });
        rows.count() == n
    }
}

#[test]
fn a_space_reopens_with_its_layout_and_conversations() {
    let w = World::new("reopen");
    let s = w.open("one", WIDE, &[]);
    s.wait("one session", idle(1));
    s.act("%");
    s.act("a");
    s.wait("two sessions", idle(2));
    let ids: Vec<String> = w
        .starts()
        .iter()
        .map(|l| l.rsplit(' ').next().unwrap().to_string())
        .collect();
    assert_eq!(
        w.say(&["stop"]),
        "Stopped 2 sessions. `couplet` opens them again."
    );
    assert!(s.ended());

    let s = w.open("one", WIDE, &[]);
    s.wait("both sessions", idle(2));
    let mut again = w.starts();
    again.sort();
    let mut want: Vec<String> = ids.iter().map(|id| format!("--resume {id}")).collect();
    want.sort();
    assert_eq!(again, want);
    for id in &ids {
        s.wait_for(&format!("ready {}", &id[..4]));
    }
}

#[test]
fn a_space_that_stays_closed_keeps_its_running_sessions() {
    let w = World::new("closed");
    let s = w.open("one", WIDE, &[]);
    s.wait("a session", idle(1));
    w.say(&["stop"]);
    s.ended();
    let s = w.open("two", WIDE, &[]);
    s.wait("a session", idle(1));
    w.say(&["stop"]);
    s.ended();
    let running = std::fs::read_dir(w.dir.join("state/spaces"))
        .unwrap()
        .filter(|f| {
            let text = std::fs::read_to_string(f.as_ref().unwrap().path()).unwrap();
            text.contains("\"running\": true")
        })
        .count();
    assert_eq!(running, 2);
}

#[test]
fn a_click_on_a_pane_that_is_gone_does_nothing() {
    let w = World::new("click");
    let s = w.open("one", WIDE, &[]);
    s.wait("a session", idle(1));
    s.act("%");
    s.act("%");
    s.send("\x1b[<0;150;20M\x1b[<0;150;20m");
    s.act("a");
    s.wait("two sessions", idle(2));
    s.act("p");
    // The tab changes and the click arrives before the next frame.
    for _ in 0..5 {
        s.send("\x1b2\x1b[<0;150;20M\x1b[<0;150;20m\x11z");
        s.send("\x1b1\x1b[<0;150;20M\x1b[<0;150;20m\x11z");
        std::thread::sleep(Duration::from_millis(40));
    }
    s.wait("two sessions", idle(2));
    assert_eq!(w.say(&["ls"]).split_whitespace().nth(1), Some("2"));
}

#[test]
fn a_program_gets_the_size_of_the_terminal_in_use() {
    let w = World::new("size");
    let s = w.open("one", (80, 24), &[]);
    s.wait_for("ready");
    s.act("c");
    s.wait_for("$");
    s.act("d");
    assert!(s.ended());
    let s = w.open("one", (140, 45), &[]);
    s.send("\x1b[I");
    s.wait_for("$");
    std::thread::sleep(Duration::from_millis(300));
    s.send("stty size\r");
    s.wait_for("43 ");
}

#[test]
fn leaving_gives_the_chat_back_and_ends_it_here() {
    let w = World::new("back");
    w.save_chat(CHAT);
    let s = w.open("one", WIDE, &["--from-claude", "t", "--adopt", CHAT]);
    s.wait("the chat", idle(1));
    assert_eq!(w.say(&["holds", CHAT]), "yes");
    s.act("d");
    assert!(s.ended());
    assert_eq!(w.left("t")["takeBack"], CHAT);
    assert_eq!(w.say(&["holds", CHAT]), "no");
}

#[test]
fn a_chat_that_cannot_open_is_given_back() {
    let w = World::new("refused");
    w.save_chat(CHAT);
    let named = ["--from-claude", "a", "--adopt", CHAT, "nosuch"];
    assert!(w.open("one", WIDE, &named).ended());
    assert_eq!(w.left("a")["takeBack"], CHAT);

    w.flag("broken");
    let s = w.open("one", WIDE, &["--from-claude", "b", "--adopt", CHAT]);
    s.wait_for("ended with code");
    s.act("d");
    assert!(s.ended());
    assert_eq!(w.left("b")["takeBack"], CHAT);
}

#[test]
fn stopping_the_server_gives_the_chat_back() {
    let w = World::new("stopped");
    w.save_chat(CHAT);
    let s = w.open("one", WIDE, &["--from-claude", "t", "--adopt", CHAT]);
    s.wait("the chat", idle(1));
    w.say(&["stop"]);
    assert!(s.ended());
    assert_eq!(w.left("t")["takeBack"], CHAT);
}

#[test]
fn a_chat_keeps_running_when_its_terminal_closes() {
    let w = World::new("killed");
    w.save_chat(CHAT);
    let s = w.open("one", WIDE, &["--from-claude", "t", "--adopt", CHAT]);
    s.wait("the chat", idle(1));
    s.kill();
    assert_eq!(w.say(&["holds", CHAT]), "yes");
}

#[test]
fn a_conversation_opens_only_once() {
    let w = World::new("once");
    w.save_chat(CHAT);
    for (folder, token) in [("one", "a"), ("two", "b")] {
        let s = w.open(folder, WIDE, &["--from-claude", token, "--adopt", CHAT]);
        s.wait("the chat", idle(1));
        s.act("d");
        assert!(s.ended());
    }
    w.starts();
    w.flag("slow");
    let a = w.open("one", WIDE, &["--from-claude", "c", "--adopt", CHAT]);
    std::thread::sleep(Duration::from_millis(500));
    let b = w.open("two", WIDE, &["--from-claude", "d", "--adopt", CHAT]);
    a.wait("the chat", idle(1));
    b.wait_for("ready 1111");
    assert_eq!(w.starts(), [format!("--resume {CHAT}")]);
}

#[test]
fn a_claude_started_by_claude_does_not_take_its_place() {
    let w = World::new("nested");
    w.save_chat(CHAT);
    w.flag("nested");
    let s = w.open("one", WIDE, &["--from-claude", "t", "--adopt", CHAT]);
    s.wait("the chat", idle(1));
    let inner = w
        .dir
        .join("claude/projects/p/22222222-2222-4222-8222-222222222222.jsonl");
    let limit = Instant::now() + Duration::from_secs(5);
    while !inner.exists() {
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(w.say(&["holds", CHAT]), "yes");
}

#[test]
fn a_space_can_be_deleted_while_someone_leaves_it() {
    let w = World::new("deleted");
    w.save_chat(CHAT);
    w.flag("slowend");
    let s = w.open("one", WIDE, &["--from-claude", "t", "--adopt", CHAT]);
    s.wait("the chat", idle(1));
    s.act("d");
    w.say(&["rm", "one"]);
    assert!(s.ended());
    assert_eq!(w.left("t")["takeBack"], CHAT);
}

#[test]
fn a_server_of_another_version_can_be_stopped() {
    let w = World::new("version");
    let env = w.env();
    let run = env
        .iter()
        .find(|(k, _)| *k == "COUPLET_RUNTIME_DIR")
        .unwrap();
    std::fs::create_dir_all(&run.1).unwrap();
    std::fs::set_permissions(&run.1, PermissionsExt::from_mode(0o700)).unwrap();
    let socket = PathBuf::from(&run.1).join("couplet.sock");
    let server = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let served = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut asked = [0u8; 6];
        stream.read_exact(&mut asked).unwrap();
        stream.write_all(&[2, 0, 0, 0, 99, 99]).unwrap();
        asked
    });
    assert_eq!(w.say(&["stop"]), "Stopped the Couplet server.");
    assert_eq!(served.join().unwrap(), [2, 0, 0, 0, 3, 1]);
    std::fs::remove_file(socket).unwrap();
}

#[test]
fn a_damaged_space_is_reported_and_kept() {
    let w = World::new("damaged");
    let file = w.dir.join("state/spaces/x.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{").unwrap();
    let s = w.open("one", WIDE, &[]);
    s.wait_for("Cannot read");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "{");
}

#[test]
fn the_commands_show_after_a_pause() {
    let w = World::new("pause");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.send("\x11");
    s.wait_for("for new session");
    s.send("\x1b");
    s.wait("no commands", |t| !t.contains("for new session"));
}

#[test]
fn answering_no_keeps_the_sessions_running() {
    let w = World::new("answer");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("Q");
    s.wait_for("2. No");
    s.send("\x1b[B\r");
    s.wait("no question", |t| !t.contains("2. No"));
    s.wait("one session", idle(1));
}

#[test]
fn a_tab_shortcut_does_not_answer_a_question() {
    let w = World::new("shortcut");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("Q");
    s.wait_for("1. Yes");
    s.send("\x1b1");
    std::thread::sleep(Duration::from_millis(300));
    assert!(s.text().contains("1. Yes"));
}

#[test]
fn shift_and_an_arrow_change_the_tab() {
    let w = World::new("arrows");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("c");
    s.wait("the shell", |t| !t.contains("ready"));
    s.send("\x1b[1;2D");
    s.wait_for("ready");
    s.send("\x1b[1;2C");
    s.wait("the shell", |t| !t.contains("ready"));
    s.send("\x1b[1;2C");
    s.wait_for("ready");
}

#[test]
fn chats_of_other_folders_open_in_their_own_folder() {
    let w = World::new("everywhere");
    w.save_titled(CHAT, "one", "near chat");
    w.save_titled(FAR, "two", "far chat");
    let record = w.dir.join("claude/sessions/far.json");
    let text = format!(
        "{{\"pid\":{},\"sessionId\":\"{FAR}\",\"cwd\":\"/\",\"status\":\"idle\"}}",
        std::process::id()
    );
    std::fs::write(&record, text).unwrap();

    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("s");
    s.wait_for("far chat");
    let text = s.text();
    let line = |what: &str| text.lines().position(|l| l.contains(what)).unwrap();
    assert!(line("near chat") < line("~/two") && line("~/two") < line("far chat"));
    assert!(
        text.lines()
            .nth(line("far chat"))
            .unwrap()
            .contains("open in another terminal")
    );

    w.starts();
    s.send("two far\r");
    s.wait_for("far chat is open outside Couplet");
    assert!(w.starts().is_empty());
    // The test stands in for the chat that Couplet was opened from.
    s.send("\r");
    s.wait_for("Couplet was opened from this");
    std::fs::remove_file(record).unwrap();
    s.wait_for("far chat is stopped");
    s.send("\r");
    s.wait_for("ready 3333");
    assert!(w.starts()[0].contains(FAR));
    s.act("c");
    s.wait_for("$");
    s.send("pwd\r");
    s.wait_for("everywhere/two");
    s.act("p");
    s.act("%");
    s.act("c");
    s.wait_for("$");
    s.send("echo in $(basename $PWD)\r");
    s.wait_for("in two");
}

#[test]
fn a_chat_open_in_another_terminal_moves_here() {
    let w = World::new("move");
    w.save_titled(FAR, "two", "far chat");
    let mut outside = w.claude_outside(FAR, &[]);
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("s");
    s.wait_for("far chat");
    s.send("far\r");
    s.wait_for("close it there and open it here");
    w.starts();
    s.send("\r");
    s.wait_for("ready 3333");
    assert_eq!(w.starts(), [format!("--resume {FAR}")]);
    assert!(outside.wait().unwrap().success());
}

#[test]
fn a_busy_background_chat_moves_here_after_a_question() {
    let w = World::new("background");
    w.save_titled(FAR, "two", "far chat");
    let env = [
        ("STATUS", "busy"),
        ("JOB", "abcd"),
        ("MORE", ",\"kind\":\"bg\",\"jobId\":\"abcd\""),
    ];
    let mut outside = w.claude_outside(FAR, &env);
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("s");
    s.wait_for("far chat");
    s.send("far\r");
    s.wait_for("close it there and open it here");
    s.send("\r");
    s.wait_for("Stop this session and open it here?");
    assert!(outside.try_wait().unwrap().is_none());
    s.send("\x1b[A\r");
    s.wait_for("ready 3333");
    assert!(outside.wait().unwrap().success());
    let stops = std::fs::read_to_string(w.dir.join("claude/stops")).unwrap();
    assert_eq!(stops, "stop abcd\n");
}

#[test]
fn a_chat_open_twice_outside_moves_here_once_both_may_end() {
    let w = World::new("twice");
    w.save_titled(FAR, "two", "Is it far? Yes");
    let mut quiet = w.claude_outside(FAR, &[]);
    let mut busy = w.claude_outside(FAR, &[("STATUS", "busy")]);
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("s");
    s.wait_for("Is it far");
    s.send("far\r");
    s.wait_for("close it there and open it here");
    s.send("\r");
    s.wait_for("Stop this session and open it here?");
    s.wait_for("It is busy outside Couplet: Is it far? Yes");
    s.send("\r");
    s.wait("no question", |t| !t.contains("Stop this session"));
    assert!(quiet.try_wait().unwrap().is_none());
    s.send("\r");
    s.wait_for("Stop this session and open it here?");
    s.send("1\r");
    s.wait_for("ready 3333");
    assert!(quiet.wait().unwrap().success() && busy.wait().unwrap().success());
}

#[test]
fn marked_chats_open_together() {
    let w = World::new("marked");
    w.save_titled(CHAT, "one", "near chat");
    w.save_titled(FAR, "two", "far chat");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("s");
    s.wait_for("far chat");
    w.starts();
    s.send("\t\t");
    s.wait_for("enter to open 2");
    s.send("\r");
    s.wait("three sessions", idle(3));
    let starts = w.starts();
    for id in [CHAT, FAR] {
        assert!(starts.contains(&format!("--resume {id}")), "{starts:?}");
    }
}

#[test]
fn a_new_session_gets_its_own_worktree() {
    let w = World::new("worktree");
    std::fs::create_dir_all(w.dir.join("two/.git")).unwrap();
    std::fs::write(w.dir.join("two/.git/HEAD"), "ref: refs/heads/trunk\n").unwrap();
    let s = w.open("two", WIDE, &[]);
    s.wait_for("trunk");
    s.wait_for("ready");
    w.starts();
    s.act("g");
    s.wait_for("New session in a git worktree");
    s.send("fix login\r");
    s.wait("two sessions", idle(2));
    let starts = w.starts();
    assert!(
        starts[0].starts_with("--worktree=fix-login --session-id "),
        "{starts:?}"
    );
}

#[test]
fn a_search_finds_what_has_scrolled_away() {
    let w = World::new("find");
    w.flag("long");
    let s = w.open("one", WIDE, &[]);
    s.wait("the last lines", |t| {
        t.contains("line 200") && !t.contains("needle.one")
    });
    s.act("/");
    s.send("needle.");
    s.wait_for("needle.one");
    s.wait_for("enter for older");
    s.send("x");
    s.wait_for("not found");
    s.send("\x1b");
    s.wait_for("ready");
    s.wait("no search", |t| !t.contains("not found"));
}

#[test]
fn a_full_screen_claude_searches_its_own_chat() {
    let w = World::new("fullscreen");
    w.flag("fullscreen");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("/");
    s.wait_for("got 0f 2f");
}

#[test]
fn a_search_ends_with_the_shell_it_looks_through() {
    let w = World::new("findend");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("c");
    s.wait_for("$");
    s.send("sleep 1; exit\r");
    s.act("/");
    s.wait_for("esc to close");
    s.wait("no search", |t| !t.contains("esc to close"));
    s.wait_for("ready");
    s.act("c");
    s.wait_for("$");
    s.send("echo a$((1+1))b\r");
    s.wait_for("a2b");
}

#[test]
fn a_search_steps_through_what_it_finds() {
    let w = World::new("steps");
    let s = w.open("one", WIDE, &[]);
    s.wait_for("ready");
    s.act("c");
    s.wait_for("$");
    s.send("seq -f '<%g>' 1 200; seq 300 400\r");
    s.wait_for("400");
    s.act("/");
    s.send("<5");
    s.wait_for("<59>");
    s.send("\r\r\r\r\r\r\r\r\r\r");
    s.wait_for("<5>");
    assert!(!s.text().contains("<59>"));
    s.send("\x1b[B");
    s.wait_for("<50>");
}

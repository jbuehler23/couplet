use std::io::{IsTerminal, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};

use crate::proto::{self, Attach, Bye, Request, Rgb, Target, ToClient, ToServer};

const MAX_LOG: u64 = 1 << 20;

/// What the terminal reports about itself.
#[derive(Default)]
struct Terminal {
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    /// Whether it tells apart keys that share a code, such as ctrl+7 and ctrl+_.
    exact_keys: bool,
}

/// Connects to the server, starting it first when `start` is set.
pub fn connect(start: bool) -> Result<Option<UnixStream>> {
    let Some(mut stream) = dial(start)? else {
        return Ok(None);
    };
    proto::send(&mut stream, &ToServer::Hello(proto::VERSION))?;
    match proto::recv(&mut stream) {
        Ok(ToClient::Hello(proto::VERSION)) => Ok(Some(stream)),
        _ => {
            bail!("the running Couplet server is another version, run `couplet stop` and try again")
        }
    }
}

fn dial(start: bool) -> Result<Option<UnixStream>> {
    let path = crate::paths::socket()?;
    let mut stream = UnixStream::connect(&path).ok();
    if stream.is_none() {
        if !start {
            return Ok(None);
        }
        spawn_server()?;
        let limit = Instant::now() + Duration::from_secs(12);
        while stream.is_none() {
            if Instant::now() > limit {
                let log = crate::paths::state().join("server.log");
                bail!("the Couplet server did not start, see {}", log.display());
            }
            std::thread::sleep(Duration::from_millis(20));
            stream = UnixStream::connect(&path).ok();
        }
    }
    Ok(stream)
}

/// Stops the server, whatever its version, and waits until it has ended.
pub fn stop() -> Result<Option<String>> {
    let Some(mut stream) = dial(false)? else {
        return Ok(None);
    };
    proto::send(&mut stream, &ToServer::Ask(Request::Stop))?;
    let said = match proto::recv(&mut stream) {
        Ok(ToClient::Done(Ok(text))) => text,
        _ => "Stopped the Couplet server.".into(),
    };
    let _ = std::io::copy(&mut stream, &mut std::io::sink());
    Ok(Some(said))
}

fn spawn_server() -> Result<()> {
    let dir = crate::paths::state();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("server.log");
    let long = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!long)
        .truncate(long)
        .open(path)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("server")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().context("cannot start the Couplet server")?;
    Ok(())
}

pub fn ask(request: Request) -> Result<Option<ToClient>> {
    let Some(mut stream) = connect(false)? else {
        return Ok(None);
    };
    proto::send(&mut stream, &ToServer::Ask(request))?;
    Ok(Some(proto::recv(&mut stream)?))
}

fn restore() {
    let mut out = std::io::stdout();
    let _ = execute!(
        out,
        PopKeyboardEnhancementFlags,
        DisableFocusChange,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::SetCursorStyle::DefaultUserShape,
        cursor::Show
    );
    let _ = disable_raw_mode();
}

pub fn attach(target: Target, adopt: Option<String>, takes_back: bool) -> Result<Bye> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("Couplet needs a terminal");
    }
    let mut stream = connect(true)?.context("no server")?;
    let cwd = std::env::current_dir()?;
    enable_raw_mode()?;
    let terminal = question();
    let (cols, rows) = crossterm::terminal::size()?;
    let set = |name: &str, values: &[&str]| {
        std::env::var(name).is_ok_and(|v| values.is_empty() || values.contains(&v.as_str()))
    };
    let attach = Attach {
        pid: std::process::id(),
        cols,
        rows,
        cwd,
        env: std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect(),
        target,
        adopt,
        takes_back,
        fg: terminal.fg,
        bg: terminal.bg,
        truecolor: set("COLORTERM", &["truecolor", "24bit"]) || set("WT_SESSION", &[]),
    };

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        hook(info);
    }));
    std::thread::spawn(|| {
        use signal_hook::consts::{SIGHUP, SIGTERM};
        if let Ok(mut set) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP])
            && set.forever().next().is_some()
        {
            restore();
            std::process::exit(1);
        }
    });

    let mut out = std::io::stdout();
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        )
    )?;
    let result = relay(&mut stream, attach, terminal.exact_keys, &mut out);
    restore();
    result
}

fn relay(
    stream: &mut UnixStream,
    attach: Attach,
    exact_keys: bool,
    out: &mut impl Write,
) -> Result<Bye> {
    proto::send(stream, &ToServer::Attach(Box::new(attach)))?;
    let mut up = stream.try_clone()?;
    std::thread::spawn(move || {
        while let Ok(mut event) = crossterm::event::read() {
            if !exact_keys {
                event = usual_key(event);
            }
            if proto::send(&mut up, &ToServer::Input(event)).is_err() {
                break;
            }
        }
    });
    loop {
        match proto::recv(stream) {
            Ok(ToClient::Output(bytes)) => {
                out.write_all(&bytes)?;
                out.flush()?;
            }
            Ok(ToClient::Bye(bye)) => return Ok(bye),
            Ok(_) => {}
            Err(_) => bail!("lost the Couplet server, run `couplet` to reopen your sessions"),
        }
    }
}

/// Older terminals send one code for ctrl+4 and ctrl+\, and so on. Programs
/// bind the second of each pair.
fn usual_key(event: Event) -> Event {
    match event {
        Event::Key(mut key) if key.modifiers.contains(KeyModifiers::CONTROL) => {
            key.code = match key.code {
                KeyCode::Char('4') => KeyCode::Char('\\'),
                KeyCode::Char('5') => KeyCode::Char(']'),
                KeyCode::Char('6') => KeyCode::Char('^'),
                KeyCode::Char('7') => KeyCode::Char('_'),
                code => code,
            };
            Event::Key(key)
        }
        event => event,
    }
}

/// Asks the terminal for its colors and how it reports keys.
fn question() -> Terminal {
    let mut out = std::io::stdout();
    // Every terminal answers the last question, which ends the wait on those
    // that ignore the others.
    let asked = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[?u\x1b[c";
    if out.write_all(asked).and_then(|()| out.flush()).is_err() {
        return Terminal::default();
    }
    let mut seen = Vec::new();
    let limit = Instant::now() + Duration::from_secs(2);
    while !answered(&seen) {
        let left = limit.saturating_duration_since(Instant::now()).as_millis() as i32;
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        if left == 0 || unsafe { libc::poll(&mut fd, 1, left) } <= 0 {
            break;
        }
        let mut buf = [0u8; 256];
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        seen.extend_from_slice(&buf[..n as usize]);
    }
    let text = String::from_utf8_lossy(&seen);
    Terminal {
        fg: color_in(&text, "]10;"),
        bg: color_in(&text, "]11;"),
        exact_keys: reports_exact_keys(&text),
    }
}

fn reports_exact_keys(text: &str) -> bool {
    text.split("\x1b[?").skip(1).any(|p| {
        p.trim_start_matches(|c: char| c.is_ascii_digit())
            .starts_with('u')
    })
}

fn answered(seen: &[u8]) -> bool {
    let text = String::from_utf8_lossy(seen);
    text.rsplit_once("\x1b[?")
        .is_some_and(|(_, rest)| rest.contains('c'))
}

fn color_in(text: &str, code: &str) -> Option<Rgb> {
    let rest = text.split_once(code)?.1.strip_prefix("rgb:")?;
    let mut parts = rest
        .split(|c: char| !c.is_ascii_hexdigit() && c != '/')
        .next()?
        .split('/')
        .map(|p| u8::from_str_radix(p.get(..2)?, 16).ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_colors_are_read_from_the_reply() {
        let reply = "\x1b]10;rgb:c5c5/c8c8/c6c6\x1b\\\x1b]11;rgb:1d1d/1f1f/2121\x07\x1b[?62;c";
        assert!(answered(reply.as_bytes()));
        assert_eq!(color_in(reply, "]10;"), Some((0xc5, 0xc8, 0xc6)));
        assert_eq!(color_in(reply, "]11;"), Some((0x1d, 0x1f, 0x21)));
        assert_eq!(color_in("\x1b[?62;c", "]11;"), None);
        assert!(!answered(b"\x1b]10;rgb:c5c5/c8c8/c6c6\x1b\\"));
    }

    #[test]
    fn a_terminal_says_whether_it_reports_exact_keys() {
        assert!(reports_exact_keys("\x1b[?0u\x1b[?62;22c"));
        assert!(!reports_exact_keys("\x1b[?62;22c"));
        assert!(!answered(b"\x1b[?0u"));
    }
}

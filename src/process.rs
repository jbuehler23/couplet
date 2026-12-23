use std::collections::HashMap;
use std::path::PathBuf;

pub fn alive(pid: u32) -> bool {
    let ok = unsafe { libc::kill(pid as i32, 0) } == 0;
    ok || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether `pid` runs and is the process that started at `start`, not a later one.
pub fn is(pid: u32, start: Option<&str>) -> bool {
    alive(pid) && start.is_none_or(|want| started(pid).is_none_or(|is| is == want))
}

#[cfg(target_os = "linux")]
fn started(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    Some(rest.split_whitespace().nth(19)?.to_string())
}

#[cfg(not(target_os = "linux"))]
fn started(_pid: u32) -> Option<String> {
    None
}

/// Asks a single process to end.
pub fn terminate(pid: u32) {
    if pid > 1 {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
}

/// Signals the process group that `pid` leads.
pub fn signal_group(pid: u32, signal: i32) {
    if pid > 1 {
        unsafe { libc::killpg(pid as i32, signal) };
    }
}

#[cfg(target_os = "linux")]
pub fn parents() -> HashMap<u32, u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // The name is in parentheses and may itself hold spaces or parentheses.
            let rest = stat.rsplit_once(')')?.1;
            Some((pid, rest.split_whitespace().nth(1)?.parse().ok()?))
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
pub fn parents() -> HashMap<u32, u32> {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid="])
        .output()
    else {
        return HashMap::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|n| n.parse().ok());
            Some((it.next()??, it.next()??))
        })
        .collect()
}

pub fn descends_from(parents: &HashMap<u32, u32>, mut pid: u32, ancestor: u32) -> bool {
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        match parents.get(&pid) {
            Some(&up) if up > 1 => pid = up,
            _ => return false,
        }
    }
    false
}

#[cfg(target_os = "linux")]
pub fn cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .filter(|p| p.is_dir())
}

#[cfg(not(target_os = "linux"))]
pub fn cwd(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "linux")]
pub fn name(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(text.trim().to_string())
}

#[cfg(not(target_os = "linux"))]
pub fn name(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let base = text.rsplit('/').next()?.trim_start_matches('-');
    (!base.is_empty()).then(|| base.to_string())
}

use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// The folder for the socket, readable by this user alone. It is not in the
/// system's folder for sockets, which goes away when the person logs out.
pub fn runtime() -> Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let dir =
        std::env::var_os("COUPLET_RUNTIME_DIR").map_or_else(|| state().join("run"), PathBuf::from);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("cannot create {}", dir.display()))?;
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        bail!("{} must be a folder only you can open", dir.display());
    }
    Ok(dir)
}

pub fn state() -> PathBuf {
    if let Some(dir) = std::env::var_os("COUPLET_STATE_DIR") {
        return dir.into();
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/state"))
        .join("couplet")
}

pub fn socket() -> Result<PathBuf> {
    let path = runtime()?.join("couplet.sock");
    if path.as_os_str().len() > 100 {
        bail!("{} is too long, set COUPLET_RUNTIME_DIR", path.display());
    }
    Ok(path)
}

/// Text that is safe to print to a terminal.
pub fn plain(text: &str) -> String {
    text.replace(char::is_control, "?")
}

/// Shortens a path under the home folder to start with `~`.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Expands a leading `~` and makes the path absolute against `base`.
pub fn expand(text: &str, base: &Path) -> PathBuf {
    let text = text.trim();
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home().join(rest.trim_start_matches('/'))
        }
        _ => base.join(text),
    }
}

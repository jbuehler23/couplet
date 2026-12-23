use std::io::{self, Read, Write};
use std::path::PathBuf;

use crossterm::event::Event;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const VERSION: u32 = 2;
const MAX_FRAME: usize = 64 << 20;

pub type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Target {
    /// The space last used for the client's folder, or a new one.
    Folder,
    Recent,
    Named(String),
    New(Option<String>),
    Pick,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attach {
    pub pid: u32,
    pub cols: u16,
    pub rows: u16,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub target: Target,
    /// A Claude conversation to bring in from the terminal the client was started in.
    pub adopt: Option<String>,
    /// Whether that terminal can take a conversation back on leaving.
    pub takes_back: bool,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub truecolor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    List,
    Stop,
    /// Detach the clients that show this session.
    Leave(String),
    Delete(String),
    /// Whether a conversation is running in a session, "yes" or "no".
    Holds(String),
}

/// `Hello` and `Ask(Stop)` must keep their encoding, so that `couplet stop` can
/// end a server of any version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToServer {
    Hello(u32),
    Attach(Box<Attach>),
    Input(Event),
    Ask(Request),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Bye {
    pub message: Option<String>,
    pub take_back: Option<String>,
    pub running: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceInfo {
    pub name: String,
    pub root: PathBuf,
    pub sessions: usize,
    pub running: usize,
    pub waiting: usize,
    pub last_used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToClient {
    Hello(u32),
    Output(Vec<u8>),
    Bye(Bye),
    Spaces(Vec<SpaceInfo>),
    Done(Result<String, String>),
}

pub fn send<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = postcard::to_stdvec(msg).map_err(io::Error::other)?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out)?;
    w.flush()
}

pub fn recv<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::other("message too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    postcard::from_bytes(&body).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_reads_the_same_for_every_version() {
        let bytes = |msg| postcard::to_stdvec(&msg).unwrap();
        assert_eq!(bytes(ToServer::Hello(1)), [0, 1]);
        assert_eq!(bytes(ToServer::Ask(Request::Stop)), [3, 1]);
    }
}

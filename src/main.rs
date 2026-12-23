mod actions;
mod claude;
mod client;
mod config;
mod frame;
mod git;
mod glyphs;
mod keys;
mod layout;
mod paths;
mod process;
mod proto;
mod server;
mod session;
mod space;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

use proto::{Request, Target, ToClient};

/// Tabs, split panes and saved spaces for Claude Code sessions.
#[derive(Parser)]
#[command(name = "couplet", version = concat!(env!("CARGO_PKG_VERSION"), " for Claude Code"), args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    #[command(flatten)]
    open: Open,
}

#[derive(Args, Default)]
struct Open {
    /// Space to open. Without one, the space of the current folder.
    name: Option<String>,
    /// Open the space used last, whatever its folder.
    #[arg(short, long, conflicts_with = "name")]
    resume: bool,
    /// Choose from the saved spaces.
    #[arg(short, long, conflicts_with_all = ["name", "resume"])]
    pick: bool,
    /// Make a new space in the current folder.
    #[arg(short, long, conflicts_with_all = ["resume", "pick"])]
    new: bool,
    /// Bring in this conversation from the Claude session that ran Couplet.
    #[arg(long, hide = true)]
    adopt: Option<String>,
    /// The Claude session that ran Couplet can go on with a conversation.
    #[arg(long, hide = true)]
    from_claude: Option<String>,
    /// That Claude session still shows a chat of its own, so take none back.
    #[arg(long, hide = true)]
    keep: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the spaces.
    Ls,
    /// Delete a space. Its conversations are kept.
    Rm { name: String },
    /// Stop every session and the server. `couplet` reopens them.
    Stop,
    /// Leave Couplet from a session inside it.
    #[command(hide = true)]
    Leave,
    /// Print how the Couplet started by this Claude session ended.
    #[command(hide = true)]
    Left { token: String },
    /// Say whether a conversation is running in Couplet.
    #[command(hide = true)]
    Holds { id: String },
    /// Succeed when a conversation is saved, so that it can move.
    #[command(hide = true)]
    CanMove { id: String },
    #[command(hide = true)]
    Server,
}

fn left_file(token: &str) -> Result<PathBuf> {
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        bail!("bad token");
    }
    Ok(paths::runtime()?.join(format!("left-{token}.json")))
}

fn main() -> Result<()> {
    claude::use_dir(std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from));
    let cli = Cli::parse();
    match cli.command {
        None => open(cli.open),
        Some(Cmd::Server) => server::run(),
        Some(Cmd::Ls) => list(),
        Some(Cmd::Stop) => {
            let said = client::stop()?;
            println!("{}", said.as_deref().unwrap_or("No sessions are running."));
            Ok(())
        }
        Some(Cmd::Holds { id }) => done(client::ask(Request::Holds(id))?, "no"),
        Some(Cmd::CanMove { id }) => match claude::transcript(&id) {
            Some(_) => Ok(()),
            None => bail!("this conversation is not saved"),
        },
        Some(Cmd::Rm { name }) => {
            client::connect(true)?;
            done(client::ask(Request::Delete(name))?, "")
        }
        Some(Cmd::Leave) => match std::env::var("COUPLET_SESSION") {
            Ok(id) => done(client::ask(Request::Leave(id))?, ""),
            Err(_) => bail!("this is not a Couplet session"),
        },
        Some(Cmd::Left { token }) => {
            let file = left_file(&token)?;
            print!("{}", std::fs::read_to_string(&file)?);
            Ok(std::fs::remove_file(file)?)
        }
    }
}

fn open(open: Open) -> Result<()> {
    if std::env::var_os("COUPLET_SESSION").is_some() {
        bail!("you are in Couplet already");
    }
    let target = match (open.name, open.new) {
        (name, true) => Target::New(name),
        (Some(name), false) => Target::Named(name),
        _ if open.resume => Target::Recent,
        _ if open.pick => Target::Pick,
        _ => Target::Folder,
    };
    let bye = client::attach(target, open.adopt, open.from_claude.is_some() && !open.keep)?;
    if let Some(token) = open.from_claude {
        let report = serde_json::json!({
            "message": bye.message,
            "takeBack": bye.take_back,
            "running": bye.running,
        });
        std::fs::write(left_file(&token)?, report.to_string())?;
        return Ok(());
    }
    match (bye.message, bye.running) {
        (Some(text), _) => println!("{text}"),
        (None, 0) => {}
        (None, 1) => println!("1 session is still running. `couplet` goes back to it."),
        (None, n) => println!("{n} sessions are still running. `couplet` goes back to them."),
    }
    Ok(())
}

fn done(reply: Option<ToClient>, offline: &str) -> Result<()> {
    match reply {
        None if offline.is_empty() => Ok(()),
        None => {
            println!("{offline}");
            Ok(())
        }
        Some(ToClient::Done(Ok(text))) => {
            if !text.is_empty() {
                println!("{text}");
            }
            Ok(())
        }
        Some(ToClient::Done(Err(text))) => bail!(text),
        Some(_) => bail!("unexpected reply from the server"),
    }
}

fn list() -> Result<()> {
    client::connect(true)?;
    let Some(ToClient::Spaces(spaces)) = client::ask(Request::List)? else {
        bail!("no answer from the server");
    };
    if spaces.is_empty() {
        println!("No spaces yet. `couplet` makes one for the current folder.");
    }
    let wide = spaces.iter().map(|s| s.name.len()).max().unwrap_or(0);
    for s in spaces {
        let state = match (s.running, s.waiting) {
            (0, _) => format!("{} saved", s.sessions),
            (n, 0) => format!("{n} running"),
            (n, w) => format!("{n} running, {w} waiting"),
        };
        let root = paths::plain(&paths::tilde(&s.root));
        println!("{:wide$}  {state:<22}  {root}", paths::plain(&s.name));
    }
    Ok(())
}

# Couplet

Tabs and split panes for Claude Code, in your terminal.

![Couplet tour](media/tour.gif)

Once you have a few Claude Code sessions open it's hard to tell which one is waiting on you. Couplet puts them all in one window, with a sidebar showing which ones need input. Sessions keep running when you leave, and opening a project again brings back its tabs and chats.

The tour is also a [video](media/tour.mp4). I sped up the parts where Claude is working.

Couplet is unofficial and isn't made or endorsed by Anthropic. It was written with the help of AI.

## Features

- tabs and split panes for Claude sessions and shells
- a sidebar with the status of each session and what it's waiting for
- a key that jumps to whichever session has waited longest
- a space for each project, with its own tabs
- open saved chats from any folder
- move a chat in from another terminal or the background
- start a session in its own git worktree

| Sidebar and split | Saved chats |
| --- | --- |
| ![Main view](media/main.png) | ![Saved chats](media/saved.png) |

## Install

You need [Rust](https://rustup.rs) and Claude Code 2.1.356 or newer.

```
cargo install --git https://github.com/jbuehler23/couplet
claude plugin marketplace add jbuehler23/couplet
claude plugin install couplet@couplet
```

So far it's only been used on Linux. The tests pass on macOS too, so if you try it there and something breaks, please open an issue.

## Usage

```
claude tabs         open the space for this folder
couplet             same, without starting Claude first
couplet NAME        open a space by name
couplet --resume    open the last space you used
couplet --pick      pick a space from a list
couplet --new       make another space for this folder
couplet ls          list spaces
couplet rm NAME     delete a space, its chats are kept
couplet stop        stop all sessions
```

Type `/tabs` in a chat to move that chat into Couplet. When you leave, the focused chat goes back to your terminal if it's idle.

## Keys

Press `ctrl+q`, then a key. If you forget one, pause after `ctrl+q` and the common ones show up. `ctrl+q ?` lists them all.

![Common keys](media/commands.png)

| Key | Action |
| --- | --- |
| `a`, `c` | new Claude session, new shell |
| `f`, `g` | new session in another folder, in a git worktree |
| `%`, `"` | split right, split down |
| arrows | move between panes |
| `x`, `z` | close pane, zoom pane |
| `n`, `p`, `1` to `9` | next tab, previous tab, tab by number |
| `s` | open saved chats |
| `space` | go to the session that has waited longest |
| `t` | copy the chat into a new tab |
| `/` | search the pane |
| `w` | switch space |
| `b` | toggle the sidebar |
| `d`, `Q` | leave, stop everything and quit |

`shift+left` and `shift+right` change tabs without `ctrl+q`. To send `ctrl+q` itself to a pane, press it twice.

With the mouse you can drag a divider to resize, drag a tab to reorder it, drag a session onto a pane to split, and right-click a session for its menu.

## Sessions

- closing a pane stops the session if it's idle, a busy one carries on in the sidebar
- stopped sessions stay in the sidebar and resume where they left off
- reopening a space resumes its chats but doesn't send them anything
- to open several saved chats at once, mark them with `tab` and press `enter`
- if a saved chat is still open in another terminal, press `enter` in its pane to move it over. Couplet asks first if it's busy
- you get a notification when a session you can't see finishes or needs input

## Settings

Settings go in `~/.config/couplet/config.toml` and are read when Couplet opens. The main ones are:

```toml
prefix = "ctrl+q"
accent = "#d77757"
claude = ["claude"]        # command and arguments for every session
shell = "/usr/bin/fish"    # default: $SHELL
notify = "desktop"         # or "bell", "off"
restore = "all"            # or "tab" to start sessions when their tab is shown
idle_stop_minutes = 30     # stops idle sessions that aren't in a pane, 0 for never
scrollback = 5000

[keys]
tangent = "ctrl+f"
split-right = ["%", "|"]
zoom = false

[shortcuts]                # no prefix needed
zoom = "alt+z"
next-tab = "alt+right"
prev-tab = false
```

Spaces are saved in `~/.local/state/couplet`.

## Limits

- images don't show in panes
- a chat moved in with `/tabs` loses the options its `claude` command had, so put the ones you always want in `claude` above
- session status is read from files in `~/.claude/sessions`. They aren't documented, so a Claude Code update could break it

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT or Apache-2.0.

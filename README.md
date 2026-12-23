# Couplet

Tabs and split panes for Claude Code, in your terminal.

![Couplet tour](media/tour.gif)

With a few Claude Code sessions open, it's hard to tell which one is waiting on you. Couplet puts them in one window, with a sidebar that shows which ones need input. Sessions keep running when you leave, and each project reopens with the same tabs and chats.

There's a [video](media/tour.mp4) too. Waits are sped up in both.

Couplet is unofficial and not made or endorsed by Anthropic. It was written with the help of AI.

## Features

- tabs and split panes for Claude sessions and shells
- a sidebar with the status of each session and what it's waiting for
- one key to jump to the session that has waited longest
- a space per project that reopens with its layout and chats
- open saved chats from any folder, several at once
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

Tested on Linux. The tests pass on macOS, but nobody has tried it there by hand yet.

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

Press `ctrl+q`, then a key. Wait a moment to see the common ones, or press `ctrl+q ?` for the full list.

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

`shift+left` and `shift+right` change tabs without the prefix. Press `ctrl+q` twice to send it to the pane.

With the mouse you can drag a divider to resize, drag a tab to reorder it, drag a session onto a pane to split, and right-click a session for its menu.

## Sessions

- closing a pane stops an idle session, a busy one keeps running in the sidebar
- stopped sessions stay in the sidebar and resume where they left off
- reopening a space never sends a prompt
- in the saved chats list, `tab` marks chats and `enter` opens them
- to move over a chat that's open in another terminal, open it from that list and press `enter` in its pane. Couplet asks first if it's busy
- you get a notification when a session you can't see needs input or finishes

## Settings

`~/.config/couplet/config.toml`, read each time Couplet opens. These are the main options:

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
- session status comes from files in `~/.claude/sessions`. The format is undocumented, so a Claude Code update can break it

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT or Apache-2.0.

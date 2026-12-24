# Couplet

Tabs and split panes for Claude Code, in your terminal.

![Couplet tour](media/tour.gif)

[Video version](media/tour.mp4), sped up while Claude is working.

Run `claude tabs` in a project and you get one window for your Claude sessions and shells. The sidebar shows which sessions need input. They keep running when you close the window, and you get the same tabs back next time.

Not made or endorsed by Anthropic. Written with the help of AI.

## Features

- split panes, for Claude or a normal shell
- `ctrl+q space` jumps to the session that has waited longest
- type `/tabs` in a chat to move it in
- open old chats from any folder
- start a session in its own git worktree
- each project gets its own space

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

I've only run it on Linux. The tests pass on macOS but I haven't tried it there, so open an issue if something breaks.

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

When you leave, the chat you were looking at goes back to your terminal if it's idle.

## Keys

Press `ctrl+q` and then a key. If you pause, the common ones show up. `ctrl+q ?` shows all of them.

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

`shift+left` and `shift+right` also switch tabs. Press `ctrl+q` twice to send it to the pane.

The mouse works too. Drag a divider to resize or a tab to reorder, and right-click a session for its menu. Dragging a session onto a pane splits it.

## Sessions

- closing a pane stops the session if it's idle. If it's busy it keeps running in the sidebar
- stopped sessions stay in the sidebar and pick up where they left off
- chats come back when you reopen a space, but Couplet doesn't send them anything
- `tab` marks saved chats, so you can open a few at once
- if a chat is still open in another terminal, open it from saved chats and press `enter` in its pane to move it over. It asks first if the chat is busy
- you get a notification when a session you can't see finishes or needs input

## Settings

Couplet reads `~/.config/couplet/config.toml` when it opens. The main options:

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

Your spaces are in `~/.local/state/couplet`.

## Limits

- images don't show in panes
- moving a chat in with `/tabs` drops the options you started `claude` with. Put the ones you always want in `claude` above
- session status comes from undocumented files in `~/.claude/sessions`, so a Claude Code update could break it

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT or Apache-2.0.

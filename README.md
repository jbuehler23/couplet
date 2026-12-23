# claude-mux

Tabs, split panes and saved spaces for Claude Code sessions, inside your terminal.
The command is `cmux`.

![A tour of cmux](media/tour.gif)

Each pane runs a real `claude` process, or a shell. A background server owns the
processes, so they keep working when you leave, and a space reopens with its
layout and conversations after a restart. The recording has its waiting times
shortened, and there is a [video](media/tour.mp4) of it.

This is an unofficial project. It is not made or endorsed by Anthropic.

## Features

- Tabs and split panes with Claude Code sessions and shells, by keyboard or mouse
- A sidebar that groups sessions by status and says what each is waiting for
- A key that goes to the session that has waited for you longest
- Spaces, one per project, that reopen with all their sessions
- Every saved conversation from any folder in one list, to open one or several
- Moving a chat in from another terminal or from the background
- Sessions in their own git worktree

| Sessions, a split and what is waiting | Saved conversations from every folder |
| --- | --- |
| ![Main view](media/main.png) | ![Saved conversations](media/saved.png) |

## Install

You need [Rust](https://rustup.rs) and Claude Code 2.1.356 or newer. It is tested
on Linux. macOS is meant to work and has not been tried.

```
cargo install --git https://github.com/jbuehler23/claude-mux
claude plugin marketplace add jbuehler23/claude-mux
claude plugin install cmux@cmux
```

From a checkout, use `cargo install --path .` and
`claude plugin marketplace add "$PWD"`.

## Open

| Command | What it does |
| --- | --- |
| `claude cmux` | Opens the space of the current folder. Leaving goes back to the shell. |
| `/cmux` in a chat | Moves that chat into cmux. Leaving takes the focused chat back out if it is idle. |
| `/cmux` in a pane | Leaves cmux. |
| `cmux` | Same as `claude cmux`, without starting Claude first. |
| `cmux NAME`, `cmux --resume`, `cmux --pick` | Opens a space by name, the last one used, or a list to choose from. |
| `cmux --new` | Makes another space for the current folder. |
| `cmux ls`, `cmux rm NAME`, `cmux stop` | Lists spaces, deletes one, or stops every session. |

`claude cmux` works because the plugin catches `cmux` as the first prompt of a
new chat.

## Keys

Press `ctrl+q`, then a key. The common ones show if you wait a moment, and
`ctrl+q ?` lists and searches all of them.

![The panel with the common keys](media/commands.png)

| Key | Action |
| --- | --- |
| `a`, `c` | New Claude session, new shell |
| `f` | New Claude session in another folder |
| `g` | New Claude session in its own git worktree |
| `%`, `"` | Split right, split down. `shift` with an arrow splits that way. |
| arrows | Move between panes |
| `h`, `l`, `z` | Shrink, grow, zoom the pane |
| `{`, `}` | Swap the pane with the one before or after |
| `x`, `&` | Close the pane, close the tab |
| `n`, `p`, `1` to `9` | Next tab, previous tab, tab by number |
| `[`, `]`, `,` | Move the tab left, move it right, rename it |
| `s` | Resume saved conversations, from this folder or any other |
| `/` | Search what the pane has printed |
| `t` | Tangent: a copy of the conversation in a new tab |
| `space` | Go to the session that has waited for you longest |
| `w`, `W` | Open a space, make a new one |
| `b`, `tab` | Show or hide the sidebar, move into it |
| `d` | Leave. Sessions keep running. |
| `Q` | Stop every session and quit |

`shift+left` and `shift+right` change tabs without the prefix, as do
`ctrl+pageup`, `ctrl+pagedown` and `alt+1` to `alt+9`. Press the prefix twice to
send it to the program in the pane.

The mouse works too. Click tabs, panes and sessions, drag a line between panes to
resize, drag a tab to move it, drag a session from the sidebar onto a pane to
split, use the wheel over the tabs or a pane, and right-click a session for its
menu. Selecting text in a shell copies it.

## Sessions

The sidebar groups sessions by what they are doing: needs input, working, done,
idle, shells, open elsewhere and stopped. A session that ended with an error is
listed under needs input. A second line says what a session is waiting for, or
its folder and branch when it works outside the folder of the space. The terminal shows a notification when one you cannot
see needs input or finishes.

Closing a pane stops an idle session and leaves a working one running in the
sidebar. Stopped sessions stay in the list and resume where they were. Reopening
a space never sends a prompt.

`ctrl+q s` finds every conversation Claude Code has saved, running or not. Those
of this folder come first, the rest are grouped by folder, and typing searches
titles and folders. Each opens in the current space, unless another space already has it, and works
in its own folder.
Mark several with `tab` and `enter` opens them all.

A conversation that is open in another terminal or in the background is marked
in that list. Pressing `enter` in its pane closes it there and opens it here. If
it is busy, cmux asks first.

`ctrl+q /` searches from the newest line up. Claude Code keeps the chat to itself
in full-screen mode, so there it opens the search of its transcript.

A chat stays where it is when `/cmux` cannot move it, for example during a turn.

## Settings

`~/.config/cmux/config.toml`, read each time cmux opens:

```toml
prefix = "ctrl+q"
accent = "#d77757"
claude = ["claude"]        # command and arguments for every session
shell = "/usr/bin/fish"    # default: $SHELL
notify = "desktop"         # or "bell", "off"
restore = "all"            # or "tab": start a tab's sessions when it is shown
idle_stop_minutes = 30     # for idle sessions in no pane, 0 to keep them
scrollback = 5000

[keys]
tangent = "ctrl+f"
split-right = ["%", "|"]
zoom = false

[shortcuts]                # keys that work without the prefix
zoom = "alt+z"
next-tab = "alt+right"     # replaces shift+right and ctrl+pagedown
prev-tab = false
```

Spaces are saved in `~/.local/state/cmux`.

## Limits

- Images do not show in panes.
- Moving a chat with `/cmux` resumes it, so options given to that `claude`
  command do not carry over. Put the ones you always want in `claude` above.
- Session status comes from files Claude Code keeps in `~/.claude/sessions`. That
  format is not documented and can change.
- An unrelated macOS terminal also installs a command called `cmux`. With both
  installed, the one that comes first in your `PATH` starts.

## Develop

See [CONTRIBUTING.md](CONTRIBUTING.md) and the [changelog](CHANGELOG.md).

## License

MIT or Apache-2.0.

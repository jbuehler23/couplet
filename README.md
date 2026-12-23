# cmux

Tabs, split panes and saved spaces for Claude Code sessions, inside your terminal.

Each pane runs a real `claude` process, or a shell. A background server owns the
processes, so they keep working when you leave, and a space reopens with its
layout and conversations after a restart.

## Install

You need Rust and Claude Code 2.1.356 or newer. It is tested on Linux. macOS is
meant to work and has not been tried.

```
cargo install --path .
claude plugin marketplace add "$PWD"
claude plugin install cmux@cmux
```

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

| Key | Action |
| --- | --- |
| `a`, `c` | New Claude session, new shell |
| `f` | New Claude session in another folder |
| `%`, `"` | Split right, split down. `shift` with an arrow splits that way. |
| arrows | Move between panes |
| `h`, `l`, `z` | Shrink, grow, zoom the pane |
| `{`, `}` | Swap the pane with the one before or after |
| `x`, `&` | Close the pane, close the tab |
| `n`, `p`, `1` to `9` | Next tab, previous tab, tab by number |
| `[`, `]`, `,` | Move the tab left, move it right, rename it |
| `s` | Resume a saved conversation, from this folder or any other |
| `t` | Tangent: a copy of the conversation in a new tab |
| `space` | Go to the session that has waited for you longest |
| `w`, `W` | Open a space, make a new one |
| `b`, `tab` | Show or hide the sidebar, move into it |
| `d` | Leave. Sessions keep running. |
| `Q` | Stop every session and quit |

`shift+left` and `shift+right` change tabs without the prefix, as do
`ctrl+pageup`, `ctrl+pagedown` and `alt+1` to `alt+9`. Press the prefix twice to send it to the program in the pane.

The mouse works too. Click tabs, panes and sessions, drag a line between panes to resize,
drag a tab to move it, drag a session from the sidebar onto a pane to split, use
the wheel over the tabs or a pane, and right-click a session for its menu.
Selecting text in a shell copies it.

## Sessions

The sidebar groups sessions by what they are doing: needs input, working, done,
idle, shells, open elsewhere and stopped. A session that ended with an error is
listed under needs input. The terminal shows a notification when one you cannot
see needs input or finishes.

Closing a pane stops an idle session and leaves a working one running in the
sidebar. Stopped sessions stay in the list and resume where they were. Reopening
a space never sends a prompt.

`ctrl+q s` finds every conversation Claude Code has saved, running or not. Those
of this folder come first, the rest are grouped by folder, and typing searches
titles and folders. Each opens in the current space and works in its own folder.

A conversation that is open in another terminal is marked in that list and is not
opened a second time unless you ask for it. Close it there, then press enter in
its pane.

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
- An unrelated macOS app also installs a command called `cmux`.

## Develop

`cargo test` drives the real program in a terminal, with a script in place of
Claude. `claude plugin test plugin` tests the plugin.

## License

MIT or Apache-2.0.

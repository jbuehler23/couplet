# Contributing

Bug reports and pull requests are welcome. For a larger change, open an issue
first so we can agree on the approach.

## Build and test

```
cargo build
cargo test
cargo clippy --all-targets
cargo fmt --check
claude plugin test plugin
```

`cargo test` drives the real program in a terminal, with a script in place of
Claude, so it needs no account and starts no chats.

To try a build next to the Couplet you use, give it its own folders:

```
export COUPLET_STATE_DIR=$HOME/couplet-dev COUPLET_RUNTIME_DIR=/tmp/couplet-dev
cargo run
```

## Where things are

- `src/client.rs` draws frames and sends keys to the server.
- `src/server` owns the sessions, handles input and draws the screen for each client.
- `src/session.rs` runs one process in a terminal.
- `src/space.rs` holds tabs, panes and what is saved.
- `src/claude.rs` reads what Claude Code stores about sessions and chats.
- `plugin` is the Claude Code plugin behind `claude tabs` and `/tabs`.

## License

Contributions are licensed under MIT or Apache-2.0, at the user's choice.

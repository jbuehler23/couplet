# Contributing

Bug reports and pull requests are welcome. Open an issue first for larger changes.

## Build and test

```
cargo test
cargo clippy --all-targets
cargo fmt --check
claude plugin test plugin
```

The tests use a fake `claude` script, so you don't need an account.

To run a dev build next to your installed Couplet, give it its own folders:

```
export COUPLET_STATE_DIR=$HOME/couplet-dev COUPLET_RUNTIME_DIR=/tmp/couplet-dev
cargo run
```

## Layout

- `src/client.rs` draws frames and sends keys to the server
- `src/server` owns the sessions, handles input and draws each client's screen
- `src/session.rs` runs a process in a terminal
- `src/space.rs` has the tabs and panes, and saves them
- `src/claude.rs` reads Claude Code's session and chat files
- `plugin` is the Claude Code plugin

## License

Contributions are licensed under MIT or Apache-2.0, at the user's choice.

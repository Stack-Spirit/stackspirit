# stackspirit-tmux

Safe tmux window management for [StackSpirit](https://github.com/Stack-Spirit/stackspirit) job sessions. This crate is part of
the StackSpirit workspace.

## What it provides

- Creation and lookup of StackSpirit's fixed windows (board, supervisor, planner, keeper, inbox) and per-job
  windows, always in the `stackspirit-` session namespace.
- A narrow command surface: StackSpirit attaches viewers and follows logs; it never respawns processes or sends
  keystrokes through tmux.
- Per-home socket names and shell quoting helpers.
- An in-memory fake window manager for tests.

The crate refuses to kill windows it did not create. It is the only crate in the workspace that runs the
`tmux` binary.

## Status

StackSpirit 0.5.1-dev is an early release. The window-manager API is used by the shipped `stackspirit` CLI, but it is not yet
stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-tmux)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

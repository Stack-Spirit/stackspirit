# stackspirit-core

The supervisor core of [StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI coding
agents. This crate is part of the StackSpirit workspace.

## What it provides

- The session service: append-only event logs, handoff capsules, session switching between harnesses,
  models and nodes, and session bundle export/import.
- Gates: command, report, review, deploy and secret-scan checks with recorded evidence.
- The cost ledger and cron/interval schedules.
- The deterministic supervisor loops: the L1 tick (reconcile, dispatch, gates and merge queue), worker
  prompts, independent verify, planner, keeper, limit failover/probe-back, inbox answers, watchdog and
  schedules.
- Guarded Work -> Production promotion and rollback.

The crate depends on `stackspirit-protocol`, `stackspirit-store`, `stackspirit-graph`, `stackspirit-tmux` and `stackspirit-adapters`. It
contains the rules; the `stackspirit` binary wires them to the command line.

## Status

StackSpirit 0.5.1-dev is an early release. Some supervisor loops are merged but not yet complete against the design
spec; the release notes list the known gaps. The Rust API is not yet stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-core)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

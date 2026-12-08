# stackspirit-store

SQLite storage, JSONL session logs and content-addressed blobs for
[StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI coding agents. This crate is part
of the StackSpirit workspace.

## What it provides

- The split SQLite schema (one global database plus one database per project), the v0.1→v0.2
  migration, cross-file reconcile and typed repository access for jobs, runs, sessions, loops,
  nodes, the cost ledger and miscellaneous state.
- The append-only JSONL session log and session file layout under a node's home directory.
- Content-addressed blob storage, `reindex` recovery and consistent backups.
- Path helpers and typed errors for the storage layer.

The crate owns persistence only. It does not decide job-state transitions, run loops or talk to harnesses;
those rules live in `stackspirit-graph`, `stackspirit-core` and `stackspirit-adapters`.

## Status

StackSpirit 0.5.1-dev is an early release. The schema is versioned and migrated forward, but the Rust API is not yet
stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-store)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

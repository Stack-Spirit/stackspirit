# stackspirit-protocol

Shared data types and traits for [StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI
coding agents. This crate is part of the StackSpirit workspace and is the foundation the other `stackspirit-*` crates are
built on.

## What it provides

- The wire and storage types for jobs, events, sessions, capsules, gates, reports, costs, inbox items,
  releases and configuration.
- Adapter and service traits, identifiers, time helpers and the `Clock` abstraction.
- Serde support for the JSON, JSONL and TOML representations used by the supervisor.
- JSON Schema export for the data that crosses a process or node boundary.

The crate contains no I/O of its own; it defines the vocabulary and validation rules that the store, graph,
adapters, core and CLI use.

## Status

StackSpirit 0.5.1-dev is an early release. The types in this crate back the shipped `stackspirit` CLI, but the API is not yet
stable and may change in a minor release while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-protocol)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

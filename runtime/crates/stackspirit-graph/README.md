# stackspirit-graph

Deterministic job graph, state machine, ownership checks and dispatch planning for
[StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI coding agents. This crate is part
of the StackSpirit workspace.

## What it provides

- The job DAG and dependency planning.
- The job state machine with bounded attempts, hang restarts and explicit effects.
- Ownership-overlap checks for the paths a job declares.
- Dispatch planning: which ready jobs may start, and in what priority order.
- ASCII and Mermaid rendering, plus YAML import and export.

The crate is pure: no I/O, no clock reads and no threads. `stackspirit-core` loads rows from `stackspirit-store`, feeds
them to the graph, and applies the effects the graph returns.

## Status

StackSpirit 0.5.1-dev is an early release. The graph and state-machine API is used by the shipped `stackspirit` CLI, but it is
not yet stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-graph)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

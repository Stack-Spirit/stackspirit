# stackspirit-agent

The Mac-side local agent for [StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI
coding agents. This crate is part of the StackSpirit workspace.

## What it provides

- Local agent configuration and the ed25519 node key, with private file permissions.
- The SSH stdio and TLS WebSocket transports for `stackspirit-protocol` agent frames.
- Surface pairing, local surface state and the authenticated local agent socket.
- The run-assignment executor with its spool and result bundles, and the chat lease loop.
- The opencode SSE bridge, the local orchestrator host and the bounded offline read cache.
- The launchd/systemd-user service files and the worktree path map.

The crate depends on `stackspirit-protocol` only. It never opens a store or a database and never depends on
`stackspirit-core`; it dials a home only through the injected transport.

## Status

StackSpirit 0.5.1-dev is an early release. The agent client and the local orchestrator are new in 0.4.0 and their
interfaces are not yet stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-agent)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

# stackspirit-adapters

Harness adapters for [StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI coding agents.
This crate is part of the StackSpirit workspace.

## What it provides

- A Claude Code adapter over `claude -p` stream-JSON output, including limit and error classification.
- An opencode adapter over `opencode run --format json`.
- A generic CLI adapter configured by a TOML mapping file.
- A shared process runner, streaming parser and secret redaction for adapter output.
- Test helpers behind the `testing` feature.

Adapters drive the harnesses' documented headless/JSON interfaces. StackSpirit does not fork or spoof a harness,
does not scrape a TUI, and does not read or forward harness login tokens.

## Status

StackSpirit 0.5.1-dev is an early release. The adapter interfaces are used by the shipped `stackspirit` CLI, but they are not
yet stable while StackSpirit is in 0.x.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [API documentation](https://docs.rs/stackspirit-adapters)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

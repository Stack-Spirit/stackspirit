# stackspirit-cli

The command-line interface for [StackSpirit](https://github.com/Stack-Spirit/stackspirit), a local-first supervisor for AI
coding agents. This crate is part of the StackSpirit workspace.

The crate is named `stackspirit-cli`; the binary it builds and installs is named `stackspirit`. There is no separate
`stackspirit` meta-crate: installing this package is how you get the command.

## Install

Once version 0.5.1-dev is on crates.io:

```sh
cargo install stackspirit-cli
stackspirit --version
```

From a checkout of the repository, install from the workspace root instead. The publishable
package manifest lives there so the `framework/` assets embedded with `include_str!` are inside the
package; the source is in `crates/stackspirit-cli/src`:

```sh
cargo install --path .
stackspirit --version
```

## What it provides

- The `stackspirit` binary and its command tree: project and node setup, jobs and graph, sessions, the supervisor,
  inbox, costs, loops, schedules, backups, schema export and Work -> Production promotion.
- A small library (`stackspirit_cli::run`) so command behaviour is tested in-process.

## Status

StackSpirit 0.5.1-dev is an early release. The `stackspirit` command tree is implemented, but some supervisor loops and
optional features have known gaps; the release notes list them.

## Links

- [StackSpirit README](https://github.com/Stack-Spirit/stackspirit/blob/main/README.md)
- [CLI reference](https://github.com/Stack-Spirit/stackspirit/blob/main/docs/reference/cli.md)
- [API documentation](https://docs.rs/stackspirit-cli)
- [Design notes](https://github.com/Stack-Spirit/stackspirit/tree/main/docs/design)

## License

MIT. See the [StackSpirit license](https://github.com/Stack-Spirit/stackspirit/blob/main/LICENSE).

# Install

> **StackSpirit compatibility.** Commands are shown as `stackspirit`; `stackspirit` is the same binary under its compatibility name, and an existing home, `stackspirit.toml` and `~/.stackspirit` are used in place. See the [StackSpirit migration guide](stackspirit-migration.md) and the [deprecation policy](../deprecation-policy.md).

StackSpirit 0.4 has two core roles and an optional third:

| Role | What it is | What it owns |
|---|---|---|
| **home** | One Linux VPS. | The global database, every project database, all session logs and the one supervisor. |
| **control machine** | A laptop, desktop or phone that talks to the home. | A snapshot cache, SSH tunnels and the local app configuration. It holds no truth. |
| **agent node** | An optional Mac or Linux machine that dials the home. | Its node key, path map, harness login, worktrees and surface tokens. It holds no truth. |

Most people set up the home first, then make the computer they already use the control machine. The
phone needs no install at all: an SSH app and the owner's key are enough (see
[Using your phone](phone.md)).

> **Status: current.** `stackspirit setup plan`, `setup home`, `setup control`, `stackspirit init`,
> `stackspirit project`, `stackspirit control` and the install script are implemented.

## The recommended path: let an agent run the setup

The setup contract is designed around one copyable prompt. It names a release tag and sends the
agent to [the setup contract](../setup/agent-setup.md), which asks the owner five questions once,
shows the whole plan once and runs it after one approval. The `stackspirit setup` commands do the work, so
the result does not depend on which harness runs the prompt. If the README you are reading has the
prompt, paste it into any harness; if not, run the same commands yourself.

```sh
stackspirit setup plan --target <home-ssh-target> \
  --repository <path-on-the-home> \
  --harness <harness> \
  --provider <provider>
```

`--target` is the home's SSH destination (`<user>@<host>` or an SSH config alias), not the `--home`
directory. `--repository`, `--harness`, `--provider` and `--secret` are repeatable and carry names
only; never put a key in an argument. The plan prints every phase, command and file, and changes
nothing. It needs key-only SSH:

```sh
ssh -o BatchMode=yes -o ConnectTimeout=10 <home-ssh-target> true
```

Then apply the home plan:

```sh
stackspirit setup home --target <home-ssh-target> --apply --yes \
  --repository <path-on-the-home> \
  --harness <harness> \
  --provider <provider>
```

`--yes` is the single approval for the plan that was just shown. `setup home` is idempotent and stops
cleanly at a hand-off instead of guessing:

| Phase | What it does |
|---|---|
| `preflight` | Checks SSH, OS/architecture, disk, `git`, `tmux` and `curl`; reads no secret. |
| `user` | Creates a non-root `stackspirit` user when sudo allows it; otherwise records no-sudo mode. |
| `install` | Installs the pinned binary and verifies the version. |
| `home` | Creates the home, the global database and the machine registry, then runs `stackspirit doctor`. |
| `service` | Installs the user unit `stackspirit.service`, enables linger and starts it. |
| `vault` | Creates the vault user when sudo allows it, otherwise uses basic secret mode. It never stores a value. |
| `projects` | Registers the repositories the owner named. A repository must already have `stackspirit.toml`; `stackspirit init` is offered, not forced. |
| `tunnels` | Nothing by default. Tunnels are opened from the control machine when needed. |

A hand-off exits 5 with a `handoff` object: a sudo command the owner runs, a harness login, a secret
value entered with `stackspirit secret set NAME` or `stackspirit secret request NAME`, or an owner answer. Relay the
question, wait for the owner, then run the same command again. Never ask for a secret in chat.

When the home phase succeeds, make this computer the control machine:

```sh
stackspirit setup control --apply
stackspirit control status
stackspirit fleet status
```

`setup control` reuses the target from the home run (or takes `--target`) and writes
`~/.stackspirit-control/`; it installs no supervisor. `fleet status` fetches the home's snapshot and caches
it with an `as of` time, so the answer is still useful when SSH is down.

## Add an agent node

A Mac or Linux machine that should run local surfaces or offloaded jobs joins as a v0.4 **agent
node**, not as a second home. Create the node and its one-time code on the home, then enroll on
that machine:

```sh
# on the home
stackspirit node enroll mac-studio --label mac

# on the Mac, with the printed code on stdin
stackspirit agent enroll --target <home-ssh-target> --code-file - --project ~/src/stackspirit
stackspirit agent status
```

The agent dials the home; the home never dials the agent. It can run in a terminal with
`stackspirit agent run --foreground` or under the service manager with
`stackspirit agent service install --now`.
The WSS alternative, separate-user shape, surface rotation, bundle result and capacity history
are in [The agent node](agent-node.md). The home remains the only writer.

## Prerequisites

For a home:

- Linux on `x86_64` or `arm64`.
- `git`, `tmux`, `curl` and a C toolchain for the bundled SQLite build. Debian/Ubuntu:
  `sudo apt-get install -y build-essential curl git pkg-config tmux`; Fedora/RHEL:
  `sudo dnf install -y curl gcc git make pkgconf-pkg-config tmux`.
- A non-root account with key-only SSH. The setup can create a dedicated `stackspirit` user when sudo is
  available; without sudo it runs as the SSH user and records basic secret mode.
- At least one harness installed and signed in **on the home**, with its own login flow. StackSpirit drives
  the harness's documented headless interface and never reads its login.
- One or more git repositories the home can fetch and push. The merge queue needs a remote.

For a control machine:

- Linux or macOS, `ssh`, and key-only access to the home.
- The same `stackspirit` binary for the control commands. It can be installed per user; no service is needed.
- Optional: the opencode desktop app or a Claude app for the app surfaces. `stackspirit chat` works in any
  terminal and needs nothing extra.

Check the basics on a machine you build on:

```sh
git --version
tmux -V
cargo --version
rustc --version
ssh -V
```

## Build and install by hand

From the repository root, with Rust from [`rust-toolchain.toml`](../../rust-toolchain.toml):

```sh
cargo build --release --workspace
./scripts/install.sh --bin target/release/stackspirit
stackspirit --version
```

The install script puts the binary in `~/.local/bin` and, unless told otherwise, installs the user
unit and the five-minute watchdog. Preview it first if you like:

```sh
./scripts/install.sh --dry-run
./scripts/install.sh --no-service --no-watchdog   # control machine: no enabled service, no watchdog
```

Use `--linger` to keep the user service available after logout. On a control machine,
`--no-service --no-watchdog` is the normal choice; the home runs the supervisor, not the laptop.
`--no-service` leaves the unit installed but does not enable or start it; `--no-watchdog` skips the
watchdog script and its crontab entry (it implies `--no-cron`). The unit is `stackspirit.service`, one
service for the whole home, and its `ExecStart` is `stackspirit up --foreground`.

If you build with `cargo install` instead, the binary lands in `$CARGO_HOME/bin` (usually
`~/.cargo/bin`); add that directory to `PATH` or pass `--root <dir>`.

## The web window daemon

The loopback web window and HTTP/SSE API are served by the separate `stackspirit-daemon` binary. The release
archives and the npm package contain `stackspirit` only, so install the matching daemon when you want the
window:

```sh
cargo install stackspirit-daemon --version 0.4.0 --locked
stackspirit-daemon --help
```

`stackspirit up` looks for `stackspirit-daemon` next to the running `stackspirit` executable, then on `PATH`;
`STACKSPIRIT_DAEMON_BIN` overrides the lookup. A missing daemon is not fatal: the supervisor prints a warning
and keeps running without the window. The daemon binds `127.0.0.1` on the home; reach it through the
managed SSH tunnel that `stackspirit up` prints.

## Create the home without the setup command

The setup command is only a wrapper around the same local commands. On the home, as the runtime user:

```sh
cd /path/to/<your-first-repo>
stackspirit init --name <your-project>
stackspirit doctor
```

`stackspirit init` writes `stackspirit.toml`, the framework files, `.vowp/jobs` and `.stackspirit/checkpoints`, creates the
home if it does not exist, registers the project and its database, and seeds the default loops. Commit
the generated files before the first run. For each further repository that already has a `stackspirit.toml`:

```sh
stackspirit project add /path/to/<your-project>
stackspirit project ls
```

The install script does not run `stackspirit init` for you. Run it once per checkout, or let `setup home
--repository <path>` register a checkout that is already initialised.

## Where things go

| Path | Contents |
|---|---|
| `~/.stackspirit/stackspirit.db` | The global database: machines (`nodes` table), the project registry, sessions, surfaces, leases, capacity, limits and the catalog. The fleet snapshot is a separate file. |
| `~/.stackspirit/projects/<name>/project.db` | One database per project: jobs, edges, runs, gates, workers, loops, schedules, inbox, ledger and releases. |
| `~/.stackspirit/sessions/<id>/log.jsonl` | Authoritative conversation content. Append-only; never edited by hand. |
| `~/.stackspirit/snapshot.json` | Last fleet snapshot, written every tick. |
| `~/.stackspirit/orchestrators/<name>/` | Project-local app config, instructions, lease token and host state for an orchestrator. |
| `~/.stackspirit/secrets/` | Basic-mode secret files (mode 0600); vault mode keeps them under the vault user. |
| `~/.stackspirit/backups/` | Backup directories and the pre-migration backup. Secrets are never included. |
| `~/.stackspirit-control/` | Control-machine config, snapshot cache, spool, surface state and tunnel records. |
| `~/.stackspirit-agent/` | Agent-node config, node key, status, spool, cache and surface tokens (0700; files 0600). |
| `<repo>/stackspirit.toml` | Project configuration, committed. |
| `<repo>/.stackspirit/` | Job briefs and reports, checkpoints and runtime files. Never the database. |

Treat `~/.stackspirit` and `~/.stackspirit-control` as sensitive: they can contain prompts, tool output and file
contents. The [security model](../security.md) describes the limits, and
[Operating a home](operating.md) covers backup and lifecycle.

## Verify the home

```sh
stackspirit doctor
stackspirit fleet status
stackspirit setup verify
```

`doctor` exits 0 only when no check failed. On a control machine, `stackspirit fleet status` proves that the
SSH route and the snapshot cache work; `stackspirit control status` shows the cached `as of` time. If a
harness or provider check fails, fix it on the home, not on the laptop.

`setup verify` is the end-to-end fixture check: a gc dry run, a fixture project through one fake
harness turn and the real merge queue, a fresh snapshot, and one orchestrator chat turn. It creates
the fixture under the home's `setup-verify/` area and removes it on every exit path; it does not touch
your repositories. On a control machine it runs the home checks over SSH and refreshes the local
snapshot cache. It prints `ok`, `warn` or `fail` per check and exits 1 when a check fails.

Next: [Getting started](quickstart.md) for the first project and the first conversation, or
[Running a home on a VPS](vps.md) for the server details.

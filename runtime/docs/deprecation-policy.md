# Legacy name deprecation policy

> **Status: current.** This is a policy, not a command reference.

StackSpirit is the primary product name. The original StackSpirit names are **supported for all of v6**.

| Legacy name | v6 behaviour |
|---|---|
| `stackspirit` binary | Installed beside `stackspirit`; identical command tree, flags, exit codes and JSON. |
| `stackspirit-daemon` | Installed beside `stackspirit-daemon`; both are discovered by sibling name. |
| `stackspirit.toml` | Read when there is no `stackspirit.toml`; a conflict is reported, never silently resolved. |
| `~/.stackspirit`, `~/.stackspirit-agent`, `~/.stackspirit-control` | Used in place when no StackSpirit directory exists; data is never moved automatically. |
| `STACKSPIRIT_HOME` and related variables | Still read and still exported alongside the `STACKSPIRIT_*` names. |
| Legacy systemd/launchd units and watchdog | Updated in place by the installer; never duplicated. |
| The `stackspirit` MCP key | Kept by existing orchestrators; only new orchestrators use `stackspirit`. |
| `.stackspirit/`, `stackspirit.db`, wire formats, routes, MCP tool names | Frozen. They are data and protocol, not branding. |

Rules:

- No v6 release prints a "removed" error for a legacy name.
- Removing any legacy name is a **v7 decision**. It requires that stored orchestrator configs and
  agent transports have been migrated, and it needs its own migration plan.
- The public StackSpirit repository, its archive names and its tags are not changed by this policy.

See the [migration guide](guides/stackspirit-migration.md) for the upgrade sequence and the
[rebrand plan](design/stackspirit-engine-rebrand.md) for the reasoning.

## Decision: runtime crate names (ss-234, owner override)

**Decision: the runtime crates are renamed to `stackspirit-*` packages with `stackspirit_*` library
names.** This overrides the earlier ss-226 decision to keep `stackspirit-*` through v6. StackSpirit is open
source and every file is publicly viewable, so the internal crate names are StackSpirit names too.

- The `stackspirit-*` crate names are frozen on crates.io at their last release; new `stackspirit-*`
  packages publish going forward.
- Deliberate compatibility aliases are unchanged: the `stackspirit` and `stackspirit-daemon` binaries, wire
  strings (`stackspirit-agent/1`, `stackspirit-snapshot/1`, `stackspirit-bundle-v1`), on-disk data (`.stackspirit/`, `stackspirit.db`,
  `~/.stackspirit*`), the `STACKSPIRIT_*` environment fallbacks, `stackspirit.toml`, legacy unit paths and the `stackspirit` MCP
  key migration.
- Release builds use `-p stackspirit-cli` and `-p stackspirit-daemon` (`.github/workflows/release.yml`).

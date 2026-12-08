---
job: ss-226-rename-runtime-crates-to-stackspirit-decision
status: done
branch: job/ss-226-rename-runtime-crates-to-stackspirit-decision
commits:
  - fd4d87fa
tests: none (docs-only change; the brief lists no gates)
---

The brief gave no explicit direction, so I treated this as a decision job.

**Decision: keep the `vowp-*` crate names through v6.** This matches the existing rebrand plan
(`runtime/docs/design/stackspirit-engine-rebrand.md` §3.7). I recorded it, with the conditions for
revisiting it in v7, in `runtime/docs/deprecation-policy.md`.

Why: the crates are internal and already published on crates.io. About 480 files reference them.
The product name is already carried by the `stackspirit` binaries, `stackspirit-daemon` and the npm
packages. I changed nothing in `scripts/verify-cross-surface.sh` or `.github/workflows/release.yml`.

questions_for_owner: none. If you want the rename done anyway, say so and it should become a separate, larger job.

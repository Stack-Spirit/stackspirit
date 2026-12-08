#!/usr/bin/env bash
# Hermetic verification of the embedded terminal (docs/EMBEDDED-TERMINAL-PLAN.md).
#
# Runs, in order:
#   1. runtime: real tmux on a private TMUX_TMPDIR + unique -L socket (fixed slots 1..N, in-place
#      reuse, N+1 overflow, takeover/release transcript sync) with fake claude/opencode CLIs;
#   2. spirit-core: portable-pty open/resize/write/close against a local fake CLI, takeover glue;
#   3. spirit-ui: embedded terminal, Take over / Resume / Release flows, replay.
# No network, no real CLI, never the user's tmux server.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Fake stock CLIs. tmux panes inherit PATH from the process that runs the tmux command, so the
# runtime tests need this directory first on PATH. State lives in the pane's working directory:
# `.<cli>.argv` records the arguments, a `.hold` file keeps the pane open (otherwise it exits).
FAKE_BIN="$WORK/bin"
mkdir -p "$FAKE_BIN"
for cli in claude opencode; do
  cat >"$FAKE_BIN/$cli" <<EOF
#!/bin/sh
if [ "\$1" = "--e2e-fake" ]; then echo FAKE-E2E; exit 0; fi
echo "\$@" > "\$PWD/.$cli.argv"
echo FAKE-$cli
if [ -e "\$PWD/.hold" ]; then exec cat; fi
EOF
  chmod +x "$FAKE_BIN/$cli"
done
# Fake engine for the desktop PTY tests: `stackspirit terminal attach <id> --readonly|--interactive`.
cat >"$FAKE_BIN/stackspirit" <<'EOF'
#!/bin/sh
if [ "$1" = "--e2e-fake" ]; then echo FAKE-E2E; exit 0; fi
echo "FAKE-ATTACH $3 $4"
if [ "$4" = "--interactive" ]; then exec cat; fi
exec sleep 30
EOF
chmod +x "$FAKE_BIN/stackspirit"

echo "== runtime (stackspirit-core embedded_terminal_e2e, real tmux, private socket) =="
(
  cd runtime
  PATH="$FAKE_BIN:$PATH" \
    cargo test -p stackspirit-core --test embedded_terminal_e2e -- --test-threads=1 --nocapture 2>&1 |
    tee "$WORK/runtime.log"
  if grep -q "SKIP" "$WORK/runtime.log"; then
    echo "runtime embedded-terminal tests were skipped (is tmux installed?)" >&2
    exit 1
  fi
)

echo "== spirit-core (terminal_pty, terminal_view, terminal_handoff) =="
PATH="$FAKE_BIN:$PATH" scripts/cargo-gate.sh test -p spirit-core \
  --test terminal_pty --test terminal_view --test terminal_handoff -- --test-threads=1 --nocapture 2>&1 |
  tee "$WORK/core.log"
if grep -q "SKIP" "$WORK/core.log"; then
  echo "spirit-core embedded-terminal tests were skipped" >&2
  exit 1
fi

echo "== spirit-ui (embedded terminal) =="
scripts/node.sh node_modules/vitest/vitest.mjs run \
  --root packages/spirit-ui src/test/next/workerTerminalView.test.tsx src/test/next/embeddedTerminalFlows.test.tsx

echo "embedded terminal verification: OK"

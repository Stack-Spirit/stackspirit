#!/bin/sh
# Cross-surface switching verification (docs/SESSION-TAKEOVER.md "Cross-surface verification").
#
# Runs only hermetic tests: temp dirs, fake clocks, fake adapters and fake stackspirit. It never
# reads .env/keychain/~/.stackspirit*, never opens a network socket, and never touches the live
# global orchestrator session or any real server profile.
#
# Usage: scripts/verify-cross-surface.sh [stage1|stage2|stage3|workspace|all]   (default: all)
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)
cd "$repo_root"

step() { printf '\n== %s ==\n' "$1"; }

stage1() {
  step "Stage 1: VPS <-> VPS (epoch fencing, Universal Session continuity)"
  (cd runtime && cargo test -p stackspirit-core --test universal_session_e2e)
}

stage2() {
  step "Stage 2: Local <-> Local (multi-surface, opencode PATH under launchd)"
  (cd runtime && cargo test -p stackspirit-agent --test orchestrator)
  (cd runtime && cargo test -p stackspirit-agent --lib orchestrator)
}

stage3() {
  step "Stage 3: Local <-> VPS <-> Local (Home -> Desktop -> Home)"
  sh scripts/cargo-gate.sh test -p spirit-core --test chat_writer
  npm run test -w @stackspirit/ui -- --run chatTakeover ownershipBanner
}

workspace() {
  step "Workspace: runtime cargo test"
  (cd runtime && cargo test --workspace)
  step "Workspace: spirit-core cargo test"
  sh scripts/cargo-gate.sh test -p spirit-core
  step "Workspace: spirit-ui vitest"
  npm run test -w @stackspirit/ui -- --run
  step "Workspace: spirit-desktop typecheck + vitest"
  npm run typecheck -w @stackspirit/desktop
  npm run test -w @stackspirit/desktop -- --run
}

case "${1:-all}" in
  stage1) stage1 ;;
  stage2) stage2 ;;
  stage3) stage3 ;;
  workspace) workspace ;;
  all) stage1; stage2; stage3; workspace ;;
  *) echo "usage: $0 [stage1|stage2|stage3|workspace|all]" >&2; exit 2 ;;
esac
printf '\nOK\n'

#!/usr/bin/env bash
# Build and serve the DeepSeek Harness web app (read-only reference) without sudo.
# The reference checkout is never modified: it is copied to $DSH_WORK (default /tmp/dsh-ref).
#
# Usage: scripts/ui-parity-reference.sh [build|serve|url]
#   build  copy + pnpm install + build libs + build web (about 7-8 min cold)
#   serve  start `dsh web` on $DSH_PORT (default 4180) with an isolated HOME; URL (with token) is
#          written to $DSH_WORK/url.txt, never printed to logs you commit.
#   url    print the tokenised URL for a running server
set -euo pipefail
umask 077   # url.txt carries an access token: keep it owner-only from creation
REF=${DSH_REF:-/home/dev/ref/deepseek-harness}
WORK=${DSH_WORK:-/tmp/dsh-ref}
PORT=${DSH_PORT:-4180}
NODE_BIN=${DSH_NODE_BIN:-$HOME/.nvm/versions/node/v24.21.0/bin}  # pnpm lives here, not on default PATH
export PATH="$NODE_BIN:$PATH"

case "${1:-build}" in
  build)
    mkdir -p "$WORK"
    rsync -a --exclude .git --exclude node_modules "$REF"/ "$WORK"/
    cd "$WORK"
    pnpm install --frozen-lockfile --ignore-scripts
    pnpm run build:lib:host || true      # tsc part emits the declarations; the desktop bundle step fails and is not needed
    pnpm run build:lib:client
    pnpm --filter @deepseek-ai/dsh-web-frontend run build
    ;;
  serve)
    cd "$WORK"
    mkdir -p "$WORK/home"
    HOME="$WORK/home" nohup pnpm dsh web --no-open --port "$PORT" > "$WORK/web.log" 2>&1 &
    for _ in $(seq 60); do grep -o 'http://[^ ]*' "$WORK/web.log" > "$WORK/url.txt" 2>/dev/null && [ -s "$WORK/url.txt" ] && break; sleep 1; done
    chmod 600 "$WORK/url.txt"; echo "serving on port $PORT; url in $WORK/url.txt"
    ;;
  url) cat "$WORK/url.txt" ;;
  *) echo "usage: $0 [build|serve|url]" >&2; exit 2 ;;
esac

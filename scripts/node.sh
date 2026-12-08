#!/bin/sh
# Resolve and exec `node` even when the caller's PATH is minimal (e.g. the worker gate runner).
#
# Usage: scripts/node.sh <node args...>
set -eu

if command -v node >/dev/null 2>&1; then
  exec node "$@"
fi

home=${HOME:-}
tried=""
for candidate in \
  "$home/.local/bin/node" \
  "$home"/.nvm/versions/node/*/bin/node \
  /opt/homebrew/bin/node \
  /usr/local/bin/node \
  /usr/bin/node \
  /bin/node
do
  tried="$tried $candidate"
  if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    exec "$candidate" "$@"
  fi
done

echo "node.sh: node not found on PATH or in:$tried" >&2
exit 127

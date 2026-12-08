#!/usr/bin/env bash
# Prove that a StackSpirit Desktop user turn reached the Home DB's Universal Session.
#
# Read-only: this script runs the local `stackspirit --json session tail` (and a
# `session show` for the current owner metadata) and inspects the JSON with python3.
# It never writes the home, takes a lease, starts a harness, opens a socket or prints
# secret values.
#
# Usage:
#   scripts/verify-desktop-universal-session.sh [SESSION_ID] [options]
#
# The default session is the live Universal Session named in the ss-292 brief.
# Options:
#   --since-seq <N>   only consider events after sequence N (default: 0)
#   --needle <TEXT>   require the Desktop user turn's text to contain TEXT
#   --project <NAME>  project that owns the session (default: $STACKSPIRIT_PROJECT,
#                     then the [project] name in ./stackspirit.toml or ./stackspirit.toml)
#   --home <DIR>      node home for the CLI (read-only; default: the CLI's own choice)
#   --binary <PATH>   stackspirit binary (default: $STACKSPIRIT_BIN or `stackspirit`)
#   -h, --help        print this help
#
# Exit codes:
#   0  a Desktop-originated user turn was found
#   1  no Desktop-originated user turn matched
#   2  usage error
#   3  the local CLI could not read the session tail
set -euo pipefail

SESSION_ID="01M7NQ6PMAYBZM69BG55DZ78YA"
SINCE_SEQ=0
NEEDLE=""
PROJECT="${STACKSPIRIT_PROJECT:-${STACKSPIRIT_PROJECT:-}}"
HOME_DIR=""
BINARY="${STACKSPIRIT_BIN:-stackspirit}"
HAVE_SESSION=0

usage() {
    sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --since-seq)
            [ "$#" -ge 2 ] || die "--since-seq needs a value"
            SINCE_SEQ=$2
            shift 2
            ;;
        --needle)
            [ "$#" -ge 2 ] || die "--needle needs a value"
            NEEDLE=$2
            shift 2
            ;;
        --project)
            [ "$#" -ge 2 ] || die "--project needs a value"
            PROJECT=$2
            shift 2
            ;;
        --home)
            [ "$#" -ge 2 ] || die "--home needs a value"
            HOME_DIR=$2
            shift 2
            ;;
        --binary)
            [ "$#" -ge 2 ] || die "--binary needs a value"
            BINARY=$2
            shift 2
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        --*)
            die "unknown option: $1"
            ;;
        *)
            [ "$HAVE_SESSION" -eq 0 ] || die "only one session id may be given"
            SESSION_ID=$1
            HAVE_SESSION=1
            shift
            ;;
    esac
done

case "$SINCE_SEQ" in
    '' | *[!0-9]*) die "--since-seq must be a non-negative integer" ;;
esac

command -v "$BINARY" >/dev/null 2>&1 || die "stackspirit binary not found: $BINARY (set STACKSPIRIT_BIN or --binary)"
command -v python3 >/dev/null 2>&1 || die "python3 is required to inspect the session tail"

# When run from a project checkout, let the CLI resolve the project the same way the
# `stackspirit` command does. An explicit --home is not paired with the cwd's project.
if [ -z "$PROJECT" ] && [ -z "$HOME_DIR" ]; then
    for manifest in stackspirit.toml stackspirit.toml; do
        [ -f "$manifest" ] || continue
        PROJECT=$(awk '
            /^[[:space:]]*\[project\][[:space:]]*$/ { section = 1; next }
            /^[[:space:]]*\[/ { section = 0 }
            section && /^[[:space:]]*name[[:space:]]*=/ {
                line = $0
                sub(/^[^=]*=[[:space:]]*"/, "", line)
                sub(/".*$/, "", line)
                print line
                exit
            }
        ' "$manifest")
        break
    done
fi

args=("$BINARY" --json)
[ -n "$HOME_DIR" ] && args+=(--home "$HOME_DIR")
[ -n "$PROJECT" ] && args+=(--project "$PROJECT")
tail_args=(session tail "$SESSION_ID" --limit 10000)
[ "$SINCE_SEQ" -gt 0 ] && tail_args+=(--from "$SINCE_SEQ")

tmpdir=$(mktemp -d "${TMPDIR:-/tmp}/stackspirit-desktop-proof.XXXXXX")
trap 'rm -rf "$tmpdir"' EXIT HUP INT TERM

set +e
"${args[@]}" "${tail_args[@]}" >"$tmpdir/tail.jsonl" 2>"$tmpdir/tail.err"
tail_status=$?
set -e
if [ "$tail_status" -ne 0 ]; then
    printf 'error: `%s %s` failed with exit %s\n' "${args[*]}" "${tail_args[*]}" "$tail_status" >&2
    sed -n '1,6p' "$tmpdir/tail.err" >&2
    if grep -q 'no project selected' "$tmpdir/tail.err"; then
        printf 'hint: run inside the project checkout or pass --project <name>\n' >&2
    fi
    exit 3
fi

# The owner is supplemental: the per-event origin comes from the tail's own `source`
# and `raw.bridge` metadata. A failed show must not hide an otherwise valid tail.
set +e
"${args[@]}" session show "$SESSION_ID" >"$tmpdir/show.json" 2>"$tmpdir/show.err"
show_status=$?
set -e
if [ "$show_status" -ne 0 ]; then
    printf 'null\n' >"$tmpdir/show.json"
fi

python3 - "$tmpdir/tail.jsonl" "$tmpdir/show.json" "$SINCE_SEQ" "$NEEDLE" "$SESSION_ID" <<'PY'
import json
import sys

tail_path, show_path, since_text, needle, requested_session = sys.argv[1:6]
since = int(since_text)
needle_lower = needle.lower()


def load_json(path):
    try:
        with open(path, encoding="utf-8") as handle:
            return json.load(handle)
    except (OSError, ValueError):
        return None


show = load_json(show_path)
owner = show.get("owner") if isinstance(show, dict) and isinstance(show.get("owner"), dict) else None

events = []
with open(tail_path, encoding="utf-8") as handle:
    for number, line in enumerate(handle, 1):
        line = line.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except ValueError as error:
            print(f"error: tail line {number} is not JSON: {error}", file=sys.stderr)
            sys.exit(3)
        if isinstance(event, dict):
            events.append(event)

if not events:
    print(f"error: session {requested_session} has no tail events", file=sys.stderr)
    sys.exit(1)


def surface_from_actor(actor):
    if not isinstance(actor, str):
        return None
    marker = "surface:"
    if marker not in actor:
        return None
    value = actor.split(marker, 1)[1].strip()
    return value or None


def owner_for_node(node):
    if not owner or owner.get("node") != node:
        return None
    return owner if owner.get("surface_id") else None


def origin_of(event):
    source = event.get("source") if isinstance(event.get("source"), dict) else {}
    harness = source.get("harness") or "unknown"
    node = source.get("node") or "unknown"
    raw = event.get("raw")
    bridge = raw.get("bridge") if isinstance(raw, dict) and isinstance(raw.get("bridge"), dict) else None

    if bridge:
        label = str(bridge.get("origin") or "mcp")
        lower = label.lower()
        surface = surface_from_actor(bridge.get("actor"))
        if "antigravity" in lower:
            return {
                "kind": "antigravity",
                "label": label,
                "surface": surface or "mcp-bridge",
                "holder": "antigravity",
                "app": label,
            }
        if "claude" in lower:
            return {
                "kind": "claude",
                "label": label,
                "surface": surface or "mcp-bridge",
                "holder": "claude",
                "app": label,
            }
        if "stackspirit" in lower or lower in {"desktop", "stackspirit-desktop"}:
            return {
                "kind": "desktop",
                "label": label,
                "surface": surface or "stackspirit-desktop",
                "holder": "stackspirit",
                "app": "stackspirit-desktop",
            }
        matched_owner = owner_for_node(node)
        is_desktop = bool(matched_owner and matched_owner.get("kind") in {"desktop", "desktop-ui"})
        return {
            "kind": "desktop" if is_desktop else "mcp",
            "label": label,
            "surface": surface or "mcp-bridge",
            "holder": (matched_owner or {}).get("holder") or "mcp",
            "app": label,
        }

    # A mirrored Desktop turn reaches the Home through this node's paired OpenCode
    # bridge, so the persisted event metadata is `source.harness = opencode` on the
    # session node and `raw` is absent. That is the shape the ss-292 proof asserts.
    if harness == "opencode":
        matched_owner = owner_for_node(node)
        desktop_owner = bool(
            matched_owner
            and (
                matched_owner.get("kind") in {"desktop", "desktop-ui"}
                or str(matched_owner.get("holder", "")).lower() == "stackspirit"
            )
        )
        return {
            "kind": "desktop-bridge",
            "label": "StackSpirit Desktop bridge",
            "surface": (matched_owner or {}).get("surface_id") if desktop_owner else f"opencode-bridge:{node}",
            "holder": (matched_owner or {}).get("holder") if desktop_owner else "opencode",
            "app": "opencode",
        }

    if harness == "stackspirit":
        return {
            "kind": "stackspirit",
            "label": "StackSpirit home",
            "surface": "home",
            "holder": "stackspirit",
            "app": "stackspirit",
        }

    return {
        "kind": str(harness),
        "label": f"{harness} · {node}",
        "surface": f"{harness}:{node}",
        "holder": str(harness),
        "app": str(harness),
    }


groups = {}
candidates = []
for event in events:
    seq = event.get("seq")
    if not isinstance(seq, int):
        continue
    event_type = event.get("type")
    if event_type not in {"user.message", "assistant.message"}:
        continue
    origin = origin_of(event)
    key = (origin["kind"], origin["surface"], origin["holder"], origin["app"], origin["label"])
    group = groups.setdefault(
        key,
        {"user": 0, "assistant": 0, "first": seq, "last": seq},
    )
    group["user" if event_type == "user.message" else "assistant"] += 1
    group["last"] = max(group["last"], seq)
    if event_type != "user.message" or seq <= since:
        continue
    text = event.get("payload", {}).get("text", "")
    if needle_lower and (not isinstance(text, str) or needle_lower not in text.lower()):
        continue
    if origin["kind"] in {"desktop", "desktop-bridge"}:
        candidates.append((event, origin, text))

session_id = next((event.get("session_id") for event in events if event.get("session_id")), requested_session)
print("StackSpirit Desktop -> Universal Session proof")
print(f"session: {session_id}")
print(f"since_seq: {since}")
if needle:
    print(f"needle: {needle}")
if owner:
    print(
        "current owner: "
        f"surface={owner.get('surface_id')} holder={owner.get('holder')} "
        f"kind={owner.get('kind')} state={owner.get('state')} label={owner.get('label')}"
    )
else:
    print("current owner: (not reported by session show)")
print("recent turns by origin (surface / holder / app):")
if not groups:
    print("  (no user or assistant turns in the tail)")
else:
    for (kind, surface, holder, app, label), group in sorted(
        groups.items(), key=lambda item: (item[1]["first"], item[0][0])
    ):
        print(
            f"  - {label} [{kind}]: surface={surface} holder={holder} app={app} | "
            f"user={group['user']} assistant={group['assistant']} seq={group['first']}..{group['last']}"
        )

if candidates:
    event, origin, text = candidates[-1]
    preview = " ".join(str(text).split())
    if len(preview) > 120:
        preview = preview[:117] + "..."
    print(
        f"OK: Desktop-originated user turn at seq {event.get('seq')} "
        f"(surface={origin['surface']} holder={origin['holder']} app={origin['app']})"
    )
    print(f"    source: harness={event.get('source', {}).get('harness')} node={event.get('source', {}).get('node')}")
    print(f"    text: {preview}")
    sys.exit(0)

print(
    f"FAIL: no Desktop-originated user turn found after seq {since}"
    + (f' matching needle "{needle}"' if needle else ""),
    file=sys.stderr,
)
origins = sorted({f"{label} [{kind}]" for (kind, _surface, _holder, _app, label) in groups})
if origins:
    print("origins seen: " + "; ".join(origins), file=sys.stderr)
else:
    print("origins seen: (none: the tail has no user or assistant turns)", file=sys.stderr)
print(
    "hint: send a turn from StackSpirit Desktop while it holds the Universal Session "
    "lease, then re-run with --since-seq <previous last seq>",
    file=sys.stderr,
)
sys.exit(1)
PY

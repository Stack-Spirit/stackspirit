#!/bin/sh
# Start, stop or inspect a private X display + VNC server for viewing desktop apps
# (Electron/Tauri) on this host. Runtime needs no root; the one-time package install does:
#
#   sudo apt-get update && sudo apt-get install -y x11vnc openbox
#
# Then, from your local machine:
#   ssh -N -L 5900:127.0.0.1:5900 <user>@<host>
#   open vnc://127.0.0.1:5900  # or connect with any VNC viewer to 127.0.0.1:5900
#
# VNC binds to IPv4 loopback only (`-listen 127.0.0.1 -localhost`) and requires no password
# because it is reachable solely through the SSH tunnel. Never change that without
# authentication. The display number is chosen free (the capture harness also uses :99).
set -eu

PORT=${RFB_PORT:-5900}
GEOM=${GEOMETRY:-1600x1000x24}
RUN="${XDG_RUNTIME_DIR:-/tmp}/vps-desktop"
DISP_FILE="$RUN/display"

need() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "missing $1 — install once with:" >&2
    echo "  sudo apt-get update && sudo apt-get install -y x11vnc openbox" >&2
    exit 2
  }
}

free_display() {
  n=97
  while [ -e "/tmp/.X${n}-lock" ] || [ -e "/tmp/.X11-unix/X${n}" ]; do n=$((n + 1)); done
  echo "$n"
}

running() {
  [ -f "$DISP_FILE" ] || return 1
  disp=$(cat "$DISP_FILE")
  [ -f "$RUN/xvfb.pid" ] && kill -0 "$(cat "$RUN/xvfb.pid")" 2>/dev/null && return 0
  return 1
}

case "${1:-start}" in
  start)
    need Xvfb
    need x11vnc
    if running; then
      disp=$(cat "$DISP_FILE")
      echo "display :$disp already running"
      pgrep -af "x11vnc -display :$disp" || true
      exit 0
    fi
    rm -rf "$RUN"
    mkdir -p "$RUN"
    chmod 700 "$RUN"
    n=$(free_display)
    DISP=":$n"
    Xvfb "$DISP" -screen 0 "$GEOM" -nolisten tcp >"$RUN/xvfb.log" 2>&1 &
    echo $! >"$RUN/xvfb.pid"
    # Wait for the socket rather than sleeping blindly.
    i=0
    while [ ! -e "/tmp/.X11-unix/X$n" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
    if [ ! -e "/tmp/.X11-unix/X$n" ]; then
      echo "Xvfb failed to start; see $RUN/xvfb.log" >&2
      cat "$RUN/xvfb.log" >&2 || true
      exit 1
    fi
    echo "$n" >"$DISP_FILE"
    if command -v openbox >/dev/null 2>&1; then
      DISPLAY="$DISP" openbox >"$RUN/wm.log" 2>&1 &
      echo $! >"$RUN/wm.pid"
    fi
    # IPv4 loopback only, no password, reachable only through the SSH tunnel.
    x11vnc -display "$DISP" -listen 127.0.0.1 -localhost -nopw -forever -shared \
      -rfbport "$PORT" -o "$RUN/x11vnc.log" -bg >/dev/null 2>&1
    sleep 0.5
    echo "display $DISP running, VNC on 127.0.0.1:$PORT"
    echo "from your local machine: ssh -N -L $PORT:127.0.0.1:$PORT $(whoami)@$(hostname -I 2>/dev/null | awk '{print $1}')"
    echo "then connect VNC viewer: vnc://127.0.0.1:$PORT"
    echo "run an app:    DISPLAY=$DISP <app> --no-sandbox --disable-gpu"
    ;;
  stop)
    if [ -f "$DISP_FILE" ]; then
      disp=":$(cat "$DISP_FILE")"
      pkill -f "x11vnc -display $disp" 2>/dev/null || true
      if [ -f "$RUN/wm.pid" ]; then kill "$(cat "$RUN/wm.pid")" 2>/dev/null || true; fi
      if [ -f "$RUN/xvfb.pid" ]; then kill "$(cat "$RUN/xvfb.pid")" 2>/dev/null || true; fi
      echo "display $disp stopped"
    else
      echo "no managed display"
    fi
    rm -rf "$RUN"
    ;;
  status)
    if running; then
      disp=":$(cat "$DISP_FILE")"
      echo "display $disp running (pid $(cat "$RUN/xvfb.pid"))"
      ss -ltn 2>/dev/null | grep ":$PORT " || true
      pgrep -af "x11vnc -display $disp" || true
    else
      echo "no managed display running"
      exit 1
    fi
    ;;
  *)
    echo "usage: $0 [start|stop|status]" >&2
    exit 1
    ;;
esac

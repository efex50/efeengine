#!/usr/bin/env bash
# Runs a command on a private X server, so windows open on it and not on a display that is already
# running (xvfb-run -a can attach to one). The server is stopped when the command ends.
#
#   scripts/with_xvfb.sh node run.mjs --headed
set -euo pipefail

if [ $# -eq 0 ]; then
    echo "usage: $0 COMMAND [ARGS...]" >&2
    exit 2
fi

ready=$(mktemp)
Xvfb -displayfd 3 -nolisten tcp -screen 0 1280x800x24 +extension GLX 3>"$ready" &
xvfb_pid=$!
cleanup() {
    kill "$xvfb_pid" 2>/dev/null || true
    rm -f "$ready"
}
trap cleanup EXIT

# Xvfb writes its display number to fd 3 once it accepts connections.
for _ in $(seq 100); do
    [ -s "$ready" ] && break
    kill -0 "$xvfb_pid" 2>/dev/null || { echo "Xvfb did not start" >&2; exit 1; }
    sleep 0.1
done
[ -s "$ready" ] || { echo "Xvfb gave no display number" >&2; exit 1; }

env -u WAYLAND_DISPLAY DISPLAY=":$(tr -d '[:space:]' < "$ready")" "$@"

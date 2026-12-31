#!/usr/bin/env bash
set -euo pipefail

PORT="${PORT:-27015}"
MAP="${MAP:-dust2}"
MODE="${MODE:-defuse}"
BOTS="${BOTS:-6}"

TS_IP=""
if command -v tailscale >/dev/null 2>&1; then
    TS_IP="$(tailscale ip -4 2>/dev/null | head -n 1 || true)"
fi

echo "=== Adana 1.6 Dedicated Server (Tailscale WebSocket) ==="
echo "Map: $MAP | Mode: $MODE | Bots: $BOTS | Port: $PORT"
if [ -n "$TS_IP" ]; then
    echo ""
    echo "Tailscale IPv4 detected: $TS_IP"
    echo "  Native client : cargo run -p adana_1_6 --bin adana_1_6 -- --connect ws://$TS_IP:$PORT"
    echo "  Web client URL: http://$TS_IP:8080/?server=ws://$TS_IP:$PORT"
    echo ""
else
    echo "Note: 'tailscale' CLI not found or not connected. Binding 0.0.0.0:$PORT anyway."
    echo "  Local connect : ws://127.0.0.1:$PORT"
fi

exec cargo run --release -p adana_1_6 --no-default-features --features server --bin adana_1_6_server -- \
    --listen "0.0.0.0:$PORT" --map "$MAP" --mode "$MODE" --bots "$BOTS"

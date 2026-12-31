#!/usr/bin/env bash
set -euo pipefail

PORT="${PORT:-27015}"
MAP="${MAP:-dust2}"
MODE="${MODE:-defuse}"
BOTS="${BOTS:-6}"

echo "=== Adana 1.6 Dedicated Server (Playit.gg WebSocket over TCP Tunnel) ==="
echo "Map: $MAP | Mode: $MODE | Bots: $BOTS | Local Port: $PORT"
echo ""
echo "Playit.gg setup (WebSocket uses plain TCP — zero UDP fragmentation issues!):"
echo "  1. Start 'playit' agent in another terminal (https://playit.gg)."
echo "  2. Create a Custom TCP tunnel pointing to 127.0.0.1:$PORT."
echo "  3. Share the assigned address (e.g. ws://example.gl.at.ply.gg:12345):"
echo "     - Native: enter ws://<playit-host>:<playit-port> in Adana 1.6 Multiplayer box"
echo "     - Web   : open http://<your-host>:8080/?server=ws://<playit-host>:<playit-port>"
echo "     (If the web build is hosted over HTTPS, put a WSS/TLS reverse proxy in front.)"
echo ""

exec cargo run --release -p adana_1_6 --no-default-features --features server --bin adana_1_6_server -- \
    --listen "127.0.0.1:$PORT" --map "$MAP" --mode "$MODE" --bots "$BOTS"

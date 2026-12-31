#!/usr/bin/env bash
# Rebuilds every Sculta-Pipe 3D asset (.sculta -> .glb + studio quad preview .png)
# for Adana 1.6. Requires `sculta` CLI in PATH.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

mkdir -p assets/models/{weapons,props,characters,maps} sculta/previews

for f in ak47 m4a1 awp mp5 deagle usp glock18 knife; do
  sculta eval --strict --scene --smooth 35 \
    --out "assets/models/weapons/${f}.glb" \
    --render "sculta/previews/${f}.png" \
    --view quad --size 768 --aa \
    "sculta/weapons/${f}.sculta" >/dev/null
  echo "[ok] assets/models/weapons/${f}.glb"
done

for f in c4 grenade_he grenade_flash grenade_smoke smoke_cloud muzzle_flash dust2_car assault_apc crate_wood oil_barrel hanging_lamp; do
  sculta eval --strict --scene --smooth 35 \
    --out "assets/models/props/${f}.glb" \
    --render "sculta/previews/${f}.png" \
    --view quad --size 768 --aa \
    "sculta/props/${f}.sculta" >/dev/null
  echo "[ok] assets/models/props/${f}.glb"
done

for f in soldier_ct soldier_t; do
  sculta eval --strict --scene --smooth 45 \
    --out "assets/models/characters/${f}.glb" \
    --render "sculta/previews/${f}.png" \
    --view quad --size 768 --aa \
    "sculta/characters/${f}.sculta" >/dev/null
  echo "[ok] assets/models/characters/${f}.glb"
done

for m in de_dust2 cs_assault dust2_arch assault_arch; do
  sculta eval --strict --scene --smooth 30 \
    --out "assets/models/maps/${m}.glb" \
    --render "sculta/previews/${m}_quad.png" \
    --view quad --size 1024 --aa \
    "sculta/maps/${m}.sculta" >/dev/null
  sculta render --scene --smooth 30 \
    --out "sculta/previews/${m}_iso.png" \
    --view iso --size 1024 --aa \
    "sculta/maps/${m}.sculta" >/dev/null
  echo "[ok] assets/models/maps/${m}.glb"
done

echo "All 25 Sculta GLB assets built cleanly!"

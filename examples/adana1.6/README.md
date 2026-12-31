# Adana 1.6

Classic Counter-Strike 1.6 inspired 3D tactical FPS built on `efeengine` for **Native Desktop (SDL3 + wgpu)** and **Web (wasm32 + WebGPU/WebGL2 + Pointer Lock)**.

## Features

- **2 Game Modes**:
  - **Defuse (C4)**: Classic rounds, Freeze Time, `$800` starting economy, round win/loss bonuses, Buy Zones, C4 plant (`E`, 3.2s) & defuse (`E`, 10s / 5s with Defuse Kit), 40s accelerating C4 timer, first to 13 rounds.
  - **Deathmatch**: Fast 2s respawn at safe spawn points, free weapon switching/buy menu anywhere, 30-frag limit.
- **2 Classic Maps** with PBR **Normal Maps** (Nano Banana 3 textures + Sobel tangent-space normal maps):
  - **`de_dust2`**: T-Spawn mid AWP ledge, Suicide, Top Mid, Xbox, penetrable Mid/Long/B Double Doors, Catwalk / A-Short, A-Long & Pit, Bombsite A & B, Upper/Lower B-Tunnels, CT-Spawn.
  - **`cs_assault`**: CT-Spawn street with APC, Elevated Train/Highway Bridge, Industrial Warehouse (big main gate + side door + crates Site B + upper security loft Site A), flat Warehouse Roof, and drop-in **Roof Vents**!
- **Classic CS 1.6 Arsenal**: Knife, Glock-18, USP .45, Desert Eagle, MP5 Navy, AK-47, M4A1, AWP (2-stage zoom scope shader!), HE Grenade, Flashbang (fullscreen whiteout shader!), Smoke Grenade (volumetric smoke cloud + vision occlusion), Kevlar + Helmet, Defuse Kit, C4.
- **Offline vs Bots & Multiplayer with Bots**: Play offline instantly on Native or Web, or connect over single-protocol **WebSocket** to a dedicated server that also runs tactical bots!

## Controls

| Key | Action |
|---|---|
| `W A S D` | Move |
| `Mouse` | Aim (click viewport to lock mouse) |
| `Left Click` | Fire / Throw grenade / Plant C4 |
| `Right Click` | AWP 2-stage Scope Zoom |
| `Space` | Jump |
| `Ctrl` / `C` | Crouch (better accuracy & tighter hitbox) |
| `Shift` | Silent Walk |
| `R` | Reload |
| `E` | Plant C4 (T in Site A/B) / Defuse C4 (CT near bomb) |
| `B` | Open Buy Menu (`1`-`0` hotkeys or click) |
| `1` - `5` / `Q` | Switch weapon slots / quick-switch |
| `Tab` | Scoreboard |
| `Esc` | Pause Menu / Release Mouse |

## Running

### Native Client (Offline + Online Menu)
```bash
cargo xtask run adana1.6 native
# Or jump straight into Offline de_dust2 Defuse:
cargo run -p adana_1_6 --bin adana_1_6 -- --offline --map dust2 --mode defuse --bots 6
# Or connect directly to a server:
cargo run -p adana_1_6 --bin adana_1_6 -- --connect ws://127.0.0.1:27015 --name Efe
```

### Web Client (Browser / PWA)
```bash
cargo xtask run adana1.6 web --port 8080
# Open http://127.0.0.1:8080/
# Optional URL params: ?server=ws://HOST:27015&name=Efe&map=assault&mode=dm
```

### Dedicated Server (Headless WebSocket — no SDL/GPU)
```bash
cargo run --release -p adana_1_6 --no-default-features --features server --bin adana_1_6_server -- \
    --listen 0.0.0.0:27015 --map dust2 --mode defuse --bots 6
```

### Hosting over Tailscale
```bash
MAP=dust2 MODE=defuse BOTS=6 ./examples/adana1.6/scripts/run_server_tailscale.sh
```
Friends on your Tailscale tailnet connect using `ws://<your-tailscale-ip>:27015` (works from both native clients and `http://<your-tailscale-ip>:8080` web clients).

### Hosting over Playit.gg
```bash
MAP=assault MODE=deathmatch BOTS=8 ./examples/adana1.6/scripts/run_server_playit.sh
```
Create a Playit.gg **Custom TCP** tunnel targeting `127.0.0.1:27015` and connect to `ws://<your-playit-address>:<port>`.

## Asset Credits
- 3D M4A1 carbine mesh (`src/assets/models/m4a1.glb`, converted from `MachineGun.fbx`) and firearm/reload audio clips (`src/assets/sfx/*.wav`) sourced from OpenGameArt.org community packs.

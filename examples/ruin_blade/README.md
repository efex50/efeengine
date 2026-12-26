# Ruin Blade

A mini 2D Metroidvania example built with `efeengine` (`efeengine-core`, `efeengine-ui`, `efeengine-world-ui`, `efeengine-audio`).

## Features

- **Interconnected Castle Map**: Five seamless zones (**Sanctuary**, **Mossy Crypt**, **East Ascent**, **Moonlit Gallery**, and the secret **Crown Vault**).
- **Two Attacks Only**:
  - **Sword Slash** (`J` / `Z` / Left Click): Fast melee crescent arc with knockback that restores Mana on hit.
  - **Magic Bolt** (`K` / `X` / Right Click): Ranged arcane projectile that consumes Mana for high damage.
- **Two Enemy Types**:
  - **Ruin Stalker**: Ground melee skeleton warrior that patrols ledges, chases nearby players, and drops gold coins.
  - **Void Wisp**: Flying arcane creature that hovers, fires dark energy orbs, and drops gold coins.
- **Gold Drops & Merchant Shop**:
  - Defeated enemies burst out bouncing gold coins with magnetic pickup.
  - Visit the **Merchant** in the Sanctuary (`E`) to buy **Health Potions**, **Sharpen Blade**, **Arcane Focus**, **Vitality Heart**, and **Wind Boots (Double Jump)** — needed to reach the high **Crown Vault**!
- **Nano Banana Textures & Procedural SFX**:
  - All sprite and tile textures under `assets/` were generated with Nano Banana and bundled as embedded PNGs.
  - Retro sound effects are synthesized procedurally into PCM clips via `efeengine-audio`.

- **Sound setting**: the `Sound: On/Off` button of the main and pause menus is saved with `efeengine-storage`
  (slot `sound`) and survives restarts, natively and in the browser.
- **Bundled 2D shader mod (`arcane_sparks`)**: additive cyan/magenta spark trails and impact bursts
  for magic bolts, written in Büke (`mods/arcane_sparks/src/main.buke`) with a loop-free WESL
  fragment shader (`mods/arcane_sparks/assets/shaders/spark.wesl`) on `efeengine-sprite-shaders`.
  Ruin Blade exposes only the read-only `ruin_blade.spells` snapshot and has no particle code.
- **Branded PWA**: `ruin_blade.efproj` names the installed web app and its icon. `icon.png` is made from
  the relic sprite by `make_icon.py`. The level is built in code; `scenes/start.ron` is only the start
  scene the project file requires.

## Controls

| Action | Keys |
|---|---|
| Move | `A` / `D` or `Left` / `Right` |
| Jump / Double Jump | `Space`, `W`, or `Up` |
| Sword Slash (Melee) | `J`, `Z`, or Left Mouse Button |
| Magic Bolt (Ranged) | `K`, `X`, or Right Mouse Button |
| Open Merchant Shop | `E` (near Merchant in Sanctuary) |
| Pause / Back | `Esc` |

## Running

```bash
cargo run -p ruin_blade
# or via xtask (also packs mods/arcane_sparks into target/mods/ruin_blade/):
cargo xtask mods ruin_blade
cargo xtask run ruin_blade native
# web (installable, works offline, bundles dist/ruin_blade/mods/):
cargo xtask run ruin_blade web
```

Disable the bundled shader mod with `mods=0` (or deny its fragment shader grant with
`shader_grant=0` to verify the fallback): `RUIN_BLADE_MODS=0` / `RUIN_BLADE_SHADER_GRANT=0` or
`--mods=0` / `--shader_grant=0` natively, `?mods=0` / `?shader_grant=0` in the browser. Only the
bundled package is loaded and granted `engine.shader`, `engine.math`, `ruin_blade.spells`, and
`shader.fragment` (no loops, no JIT); a missing or broken package logs a warning and the game keeps
running normally.

## Testing

```bash
cargo test -p ruin_blade
```

## Touch

On a touch-first device (or once a finger touches the canvas) buttons for left, right, jump, sword, magic, pause and,
at the merchant, the shop are shown; several can be held at once (`src/touch.rs`). A touch-first screen also zooms the
camera so that it shows 240 world units from top to bottom.

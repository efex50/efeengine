# World-space UI panels (WorldPanel): taffy layout, in-world input, 3D

> **Status:** Planned (not implemented)\
> **Date:** 2026-11-25\
> **Builds on:** [`FALLBACK_NATIVE.md`](FALLBACK_NATIVE.md) (fallback backend, taffy layout, `Draw2D` painting) and the display-only `crates/world-ui`\
> **Crates touched:** `crates/world-ui` (new `WorldPanel`), `crates/ui` (reused, no API change planned)

## 1. Summary

Interactive, taffy-laid-out UI that lives in the world (a shop sign, a terminal, a nameplate with a
button) belongs in the engine, not in each game. The engine owns layout, drawing, input routing and
focus. Game developers only declare panels, place them in the world, and handle the signals they
emit.

## 2. Current state

- `taffy` 0.15 is already a dependency of `crates/ui`, behind its `fallback` feature. The fallback
  backend uses it for flexbox layout, measured text and value widgets, all in logical px (see
  `FALLBACK_NATIVE.md` sections 1 and 3).
- `crates/world-ui` is display-only. Its components are `Text2D`, `Rect2D`, `Bar2D`, `Sprite2D`,
  `Container2D` and `Floating2D` (with `Fill` supporting solid colours or 9-slice images for
  `Container2D::background` and `Bar2D::{back, fill}`), anchored with `Anchor2D` or `Anchor3D` and
  drawn by `WorldUiOverlay` through `Draw2D`. It takes no input.
- `Container2D` is a hand-written vertical or horizontal stacker with `gap` and `padding`. It does
  no real layout (no flex grow, no wrapping, no measured children in both axes).
- `world-ui` only enables the `text` feature of `efeengine-ui`, so it does not pull in taffy or the
  widgets today.

## 3. Design

- A new `WorldPanel` component in `world-ui`. It holds a small `UiTree`, built with the same `El`,
  `column!` and `row!` API as screen UI. Game code writes a panel the same way it writes a menu.
- A panel has a fixed logical size, for example 300 x 120 px. The size is the panel's own space and
  is independent of the camera zoom in 2D.
- Layout runs through the same taffy code as the fallback backend. Widgets, themes and text inputs
  come for free, and there is no second layout engine to keep in sync.
- Gated by a new optional `world-ui` feature, for example `panels`, which enables
  `efeengine-ui/fallback`. Games that only use the display components keep today's dependency set.

## 4. Rendering

**Phase 1 (2D).** Project the panel anchor to screen the same way `world-ui` does now. Paint the
laid-out rects through `Draw2D`, reusing the fallback painter.

**Later (3D), two modes:**

- **Billboard.** Same as 2D: the panel faces the camera and keeps a constant screen size. Suited to
  nameplates and HP bars with buttons.
- **Diegetic.** The panel is rendered to an offscreen texture, and that texture is shown on a quad
  in the world. Suited to terminals and shop signs. This needs render-to-texture in the 3D renderer,
  which does not exist yet.

Layout code does not change between modes. Only the final transform (screen position for 2D and
billboard, world quad for diegetic) differs.

## 5. Input

- Cast a ray from the pointer. Intersect it with the panel's plane. In 2D, invert the projection
  instead of casting a ray.
- The hit point becomes panel-local px. From there, reuse the fallback hit testing, focus handling
  and `UiCapture`.
- Arbitration order, first match wins:
  1. Screen UI (HUD, menus).
  2. World panels, nearest to farthest from the camera.
  3. The game.

Only the first step needs the engine to know about every layer. The game never has to decide who
gets the click.

## 6. Why engine-owned

- **Central input arbitration.** HUD, world panels and game input must agree on who owns a pointer
  press. Mods must share the same rules, so the rules cannot live in each game.
- **One code path for 2D and 3D.** Taffy output is just rects in panel coordinates. The 2D
  renderer and the future 3D renderer both consume those rects.
- **Same code on every target.** wgpu, SDL and web run the same panel code. On web, world panels
  use the fallback painter, not the DOM backend, because CSS 3D transforms cannot be occluded by
  scene geometry.
- **Scripting and mods** reach panels through the existing UI bindings. No new scripting surface
  is planned.

## 7. Performance and what stays

- Keep the lightweight `Text2D`, `Bar2D` and `Rect2D` for things that come in large numbers, such
  as hundreds of damage numbers and HP bars. They do not get a taffy tree each.
- Only `WorldPanel` uses taffy.
- Relayout only when the panel's tree changes. Taffy caches results, so an unchanged panel costs
  nothing per frame beyond painting its cached rects.

## 8. Phases

1. **2D `WorldPanel` layout and drawing.** Panels laid out with taffy, anchored in world space,
   painted through `Draw2D`. No input yet.
2. **Pointer input and `UiCapture` arbitration.** Ray or inverse-projection hit testing, focus, and
   the screen, panel, game order from section 5.
3. **3D billboard mode.** Panels face the camera at constant screen size.
4. **Diegetic render-to-texture panels.** Once the 3D renderer supports render-to-texture.

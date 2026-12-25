# coin_dash_3d

[`examples/coin_dash`](../coin_dash) as a 3D game on `efeengine-render3d`, for desktop, Android
and phone browsers: collect the coins, keep away from the three patrols, and go round what is in
the way. A hit takes the score and puts you back at the start; a cleared field starts a round with
more coins. Everything is made in code.

Move with WASD, the arrows, a gamepad stick or the floating touch joystick in the lower part of
the screen (appears under the thumb, follows past full reach, and eases back to the lower left on
release). Esc or P pauses. On Android, Back pauses during play, returns to the main menu from pause,
and exits from the main menu (on the web, Back stays the browser's). The words are Turkish or
English, after the system or browser language, and the sound switch and best score are kept.

```sh
cargo xtask run coin_dash_3d native
cargo xtask build coin_dash_3d web --release      # both wasm variants
cargo xtask capture coin_dash_3d --input "1 key Enter 0.1; 2 key D 1.5"
```

`autoplay=1` lets a bot play, `ui=fallback` picks the engine-drawn UI (native), `mute=1` silences,
`lang=tr|en` sets the language, `trace=1` logs the player's position, `mods=0` turns the bundled
black hole shader mod off and `shader_grant=0` denies its `shader.fragment` permission: query
parameters in a browser, `COIN_DASH_3D_AUTOPLAY=1` and so on natively.

## Shader mod

`mods/black_hole/` is a bundled shader mod (WESL compiled to WGSL by `cargo xtask mods coin_dash_3d`,
`cargo xtask build coin_dash_3d native`, or `cargo xtask build coin_dash_3d web`). Only the bundled
package is loaded and granted `shader.fragment`; player-imported mods are not exposed.

## Tests

```sh
cargo test -p coin_dash_3d                        # rules, spawns, lanes, stick, camera, menus, the bot
cd examples/coin_dash_3d/tests/web && npm install
node run.mjs                                      # Chromium, mt and st: menu, keys, touch, autoplay
```

The rules are plain data in `src/rules.rs`, stepped once a frame; `look` makes the models and the
scenery, `level.rs` is the field they share.

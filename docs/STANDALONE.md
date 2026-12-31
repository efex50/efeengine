# A game outside the engine repository

A game can live in its own folder and repository, and use the engine by path. `cargo xtask` then
builds that game instead of `examples/*`: run, build, dist, serve, capture, mods and scripts work as usual.

```
projects/
  efeengine/       the engine
  my-game/         the game (one package at the root of its own workspace)
    .cargo/config.toml
    rust-toolchain
    Cargo.toml
```

1. In `Cargo.toml`: engine crates by path (`efeengine-core = { path = "../efeengine/crates/core" }`),
   an empty `[workspace]` table and a committed `Cargo.lock`. The package needs the same
   targets as an example: a library (`cdylib`) for the web and a binary with the package's name.
2. Copy the engine's `rust-toolchain` and `.cargo/config.toml` (the web build needs its linker
   flags), then replace the alias and add the project's folder:

   ```toml
   [alias]
   xtask = "run --quiet --manifest-path ../efeengine/Cargo.toml --package xtask --"

   [env]
   EFE_PROJECT = { value = "", relative = true }
   ```

3. Run `cargo xtask` in the game's root folder: `cargo xtask run my-game native`,
   `cargo xtask dist my-game`. The name is that of the folder or of the package; results are in
   the game's own `target/` and `dist/`.

`EFE_PROJECT` is the folder of the game's workspace. Without it `xtask` builds the engine's examples.
The page template always comes from the engine; `web/` in the game's folder overrides files of it.

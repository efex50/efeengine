# Changelog

All crates of the engine share one version. Until 1.0.0 a new minor version may break the API; the sections say what changed. `efecs` (a fork of `hecs`) and `calc` have their own versions.

## 0.9.0 (2027-01-01)

The first numbered version. The engine has the parts a game needs; the API may still change before 1.0.0.

### What is in it

- **Core:** ECS world, systems in stages with parallel execution, scenes and prefabs, input, several windows, headless mode. Linux desktop (SDL3) and browsers, as a PWA with and without threads.
- **Rendering:** sprites with layers, 9-slice panels, particles and text in the world, custom sprite shaders, your own renderer. Optional 3D: GLB models, PBR materials, lights, shadows, sky, animation with bone sockets and layers.
- **Physics:** 2D and 3D on Rapier, with character controllers, one-way platforms, queries and sensors. Same inputs gave bit-identical results on Linux and in the browser.
- **Navigation:** maps for 3D ground, top-down rooms and platformers, made at run time or baked to `.efnav` files; paths, agents, moving obstacles, holes around resting obstacles, jumps, ladders and doors.
- **Multiplayer:** replication, prediction, interpolation, rooms; TCP, UDP, WebSocket and encrypted renet with login tickets; server-simulated physics with a predicted character.
- **Scripts and mods:** the Büke language, a sandboxed VM with JIT (and AOT on Linux x86-64), `.efmod` packages with permissions, mods in Rust or C through wasm, systems that run on the server or the client only.
- **Native mods:** Rust, C and C++ libraries in a mod, loaded only after the player approved exactly that content, with an optional portable fallback. The permission screen is also an API for custom launchers.
- **UI, audio, video, storage** for desktop and web.
- **Documentation:** a wiki with compiled examples, a generated API reference and a start page for AI agents, also as a zip.

### Known limits

- The in-game editor is work in progress; the separate editor app is no longer developed.
- Not tested on Windows, macOS, real phones or Safari. Android builds ran in an emulator only.
- A native mod runs inside the game's process: a crash in it ends the game.
- Browsers cannot load native mods.

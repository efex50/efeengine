# Documents of efeengine

What each document is, so that you read a guide and not an old plan. Agents start at [AGENTS.md](../AGENTS.md).

## Start here

| | |
|---|---|
| [gamewiki/](gamewiki/SKILL.md) | **The wiki**: how to make games with the engine, in Rust and Büke, with recipes and a generated reference. Its examples are compiled by tests |
| [buke/](buke/SKILL.md) | How to write Büke, the script language |
| [../buke/buke_lang_en.md](../buke/buke_lang_en.md) | Full specification of the language, for work on the compiler |

## Guides: how it works now

| Document | About |
|---|---|
| [STANDALONE](STANDALONE.md) | a game in its own repository |
| [SYSTEMS](SYSTEMS.md), [THREADING](THREADING.md) | order and conditions of systems; running them in parallel |
| [RENDERING](RENDERING.md), [RENDER3D](RENDER3D.md) | 2D and the render pipeline; the 3D plugin |
| [MULTI_WINDOW](MULTI_WINDOW.md) | several windows, native and web |
| [SCENES](SCENES.md), [STORAGE](STORAGE.md) | scene files and prefabs; saves in the player's storage |
| [NAVIGATION](NAVIGATION.md), [NAVIGATION_FORMAT](NAVIGATION_FORMAT.md) | pathfinding in depth; the `.efnav` file |
| [MULTIPLAYER](MULTIPLAYER.md) | replication, prediction, rooms, transports, network physics |
| [MOD_LOADING](MOD_LOADING.md), [NATIVE_MODS](NATIVE_MODS.md) | scripts, mods, policy and reload; native mods and consent |
| [ui/GUIDE](ui/GUIDE.md), [ui/API](ui/API.md), [ui/WORLD_PANELS](ui/WORLD_PANELS.md), [ui/FALLBACK_NATIVE](ui/FALLBACK_NATIVE.md) | the UI system |
| [IN_GAME_EDITOR](IN_GAME_EDITOR.md) | the editor inside the game (work in progress) |
| [PLATFORM](PLATFORM.md) | files, network, time and threads on every target |
| [PROJECT_FILE](PROJECT_FILE.md) | the `.efproj` file |
| [ANDROID](ANDROID.md), [WEB_VARIANTS](WEB_VARIANTS.md), [WEB_EMBEDDING](WEB_EMBEDDING.md) | the other targets |
| [CAPTURE](CAPTURE.md), [TESTING](TESTING.md), [REMOTE_BUILD](REMOTE_BUILD.md) | pictures without a window; tests and benchmarks; building on another machine |
| [JIT](JIT.md) | native compilation of scripts: what is built, and the original design |

## Designs and plans

The parts marked as built in these files exist; the rest may not. Their status line is at the top. Look in the wiki for what you can use.

| Document | State |
|---|---|
| [AUDIO_PLAN](AUDIO_PLAN.md), [VIDEO_PLAN](VIDEO_PLAN.md) | built, except the editor parts; use [audio](gamewiki/rust/media/audio.md) and [video](gamewiki/rust/media/video.md) |
| [PWA_PLAN](PWA_PLAN.md) | mostly built |
| [RENDERER_PLAN](RENDERER_PLAN.md) | built except 4C.7; the current state is in [RENDERING](RENDERING.md) |
| [WEB_POPUP_PLAN](WEB_POPUP_PLAN.md) | built; the guide is [MULTI_WINDOW](MULTI_WINDOW.md) |
| [PARALLEL_SPEC](PARALLEL_SPEC.md), [design-io-and-loop](design-io-and-loop.md) | contracts the core follows, for engine work |
| [WEB_LAUNCHER](WEB_LAUNCHER.md) | idea only |
| [EDITOR](EDITOR.md) | replaced by [IN_GAME_EDITOR](IN_GAME_EDITOR.md) |

`reports/` has dated reports of single pieces of work and `archive/` has outdated documents. Both are in the repository only, not in the documentation package.

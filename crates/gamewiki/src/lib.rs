//! Keeps `docs/gamewiki` true. See `structure.md`.
//!
//! The `rust` blocks of every note below are compiled as doctests. `tests/notes.rs` fails when a
//! note is missing here.

macro_rules! notes {
    ($($name:ident = $path:literal;)*) => {
        $(
            #[cfg(doctest)]
            #[doc = include_str!(concat!("../../../docs/gamewiki/", $path))]
            pub struct $name;
        )*
    };
}

notes! {
    Root = "SKILL.md";
    BukeIndex = "buke/index.md";
    BukeWorld = "buke/world.md";
    BukeFrame = "buke/frame.md";
    BukeEvents = "buke/events.md";
    BukeAudio = "buke/audio.md";
    BukeUi = "buke/ui.md";
    BukeVideo = "buke/video.md";
    BukeParticles2d = "buke/particles2d.md";
    BukeText2d = "buke/text2d.md";
    BukePhysics2d = "buke/physics2d.md";
    BukePhysics3d = "buke/physics3d.md";
    BukeNavigation = "buke/navigation.md";
    BukeShader = "buke/shader.md";
    BukeMods = "buke/mods.md";
    BukeStd = "buke/std.md";
    BukeRecipes = "buke/recipes.md";
    RustIndex = "rust/index.md";
    RustStart = "rust/start.md";
    RustTesting = "rust/testing.md";
    RustCapture = "rust/capture.md";
    RustRecipes = "rust/recipes.md";
    RustTools = "rust/tools.md";
    RustPhysics2d = "rust/physics2d.md";
    RustPhysics3d = "rust/physics3d.md";
    RustNavigation = "rust/navigation.md";
    RustCoreIndex = "rust/core/index.md";
    RustCoreWorld = "rust/core/world.md";
    RustCoreSystems = "rust/core/systems.md";
    RustCoreResources = "rust/core/resources.md";
    RustCoreInput = "rust/core/input.md";
    RustCoreTime = "rust/core/time.md";
    RustCoreScenes = "rust/core/scenes.md";
    RustCoreWindows = "rust/core/windows.md";
    RustCoreThreads = "rust/core/threads.md";
    RustRenderIndex = "rust/render/index.md";
    RustRenderSprites = "rust/render/sprites.md";
    RustRenderTextures = "rust/render/textures.md";
    RustRenderDraw2d = "rust/render/draw2d.md";
    RustRenderParticles = "rust/render/particles.md";
    RustRenderText = "rust/render/text.md";
    RustRenderRender3d = "rust/render/render3d.md";
    RustRenderShaders = "rust/render/shaders.md";
    RustRenderCustom = "rust/render/custom.md";
    RustUiIndex = "rust/ui/index.md";
    RustUiTree = "rust/ui/tree.md";
    RustUiSignals = "rust/ui/signals.md";
    RustUiTheme = "rust/ui/theme.md";
    RustUiWorldUi = "rust/ui/world-ui.md";
    RustUiOwnUi = "rust/ui/own-ui.md";
    RustMediaIndex = "rust/media/index.md";
    RustMediaAudio = "rust/media/audio.md";
    RustMediaVideo = "rust/media/video.md";
    RustScriptingIndex = "rust/scripting/index.md";
    RustScriptingHost = "rust/scripting/host.md";
    RustScriptingGameApi = "rust/scripting/game-api.md";
    RustScriptingMods = "rust/scripting/mods.md";
    RustOnlineIndex = "rust/online/index.md";
    RustOnlineStorage = "rust/online/storage.md";
    RustOnlinePlatform = "rust/online/platform.md";
    RustOnlineMultiplayer = "rust/online/multiplayer.md";
}

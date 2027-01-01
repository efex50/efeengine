// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

// Lets `#[derive(ScriptType)]` (which names `::efeengine_core::...`) work inside this crate.
extern crate self as efeengine_core;

#[allow(unused)]
pub mod engine;
pub mod prelude;

// Internal paths (`crate::Engine`, `crate::debug_info`, ...); not part of the public surface.
#[allow(unused_imports)]
pub(crate) use engine::*;
#[allow(unused_imports)]
pub(crate) use engine::{log::*, messages::*};

//---- domain facades (extra front doors; the full internals stay under `engine`) ----
pub mod math {
    //! Math: all of `glam` (matrices, quaternions, integer vectors, ...).
    pub use glam::*;
}

#[cfg(feature = "client")]
pub mod render {
    //! Writing a renderer or touching the GPU: `Renderer2D`, `Renderer3D`, `CustomRenderer`, `Gpu`, `Target`, the `RenderFrame` and its parts, textures, `Draw2D` and its `DrawList` / wgpu backend, the `DebugDraw2D` resource, offscreen rendering and the SDL-mode 2D renderer `SdlDraw2D` / `SdlSpriteRenderer` (native), plus the `wgpu` and `bytemuck` crates.
    pub use crate::engine::render::{
        Blend, CameraError, CameraView, ClearRenderer, CustomRenderer, DebugDraw2D, Draw2D, Draw2DOverlay, DrawCommand, DrawList,
        DrawState, ExtraSurface, Filter, Frame2D, Frame3D, Frame3DData, Gpu, GpuAttachments, GpuPrepare, GpuTextures, Image, LayerStep,
        MAX_NINE_PARTS, MAX_QUADS_PER_FRAME, MeshInstance, NineEdges, NinePart, NineSlice, OVERLAY_TEXTURE_BASE, Overlay2D,
        OverlayTextures, PngDecoder, PngError, Quad2D, QuadBatch, QuadList, QuadStyle, Quads2D, Ray, Rect, RectI, RenderFrame,
        RenderOverlay, RenderWarnings, Renderer2D, Renderer3D, SpriteInstance, SpriteLayerHook, SpriteRenderer, SurfaceFrame, Target,
        TextureChanges, TextureError, TexturePatch, Textures, Vertex2D, WgpuDraw2D, WindowFrame, YuvImage, camera_matrices_3d, layer_steps,
        nine_slice,
    };
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::engine::render::{OffscreenGpu, SdlDraw2D, SdlSpriteRenderer, encode_png, write_png};
    pub use bytemuck;
    pub use wgpu;
}

#[cfg(all(feature = "client", not(target_family = "wasm")))]
pub mod capture {
    //! Offscreen capture: screenshots, video and sound of a game without a window (native).
    pub use crate::engine::capture::*;
}

pub mod input {
    //! The input types: events, keys, modifiers, mouse and gamepads.
    pub use crate::engine::input::{
        ElementState, Filter, GameInput, Gamepad, GamepadAxis, GamepadButton, GamepadId, GamepadState, InputCapture, InputEvent,
        InputEventKind, InputFilter, InputState, Key, KeyCode, Modifiers, MouseButton, NamedKey, TouchPhase, WHEEL_LINES_PER_PAGE,
        WHEEL_PIXELS_PER_LINE, WheelUnit, WindowEvent, WindowId,
    };
}

pub mod scripting {
    //! Running scripts: the VM host, script components, events and errors.
    pub use crate::engine::config::{JitConfig, ScriptBackend};
    #[cfg(feature = "buke")]
    pub use crate::engine::scripting::buke_rt::{self, BukeHeap, BukeQuota, BukeStats, RootMaps};
    pub use crate::engine::scripting::{
        CodeStats, LogLevel, LogLine, ModuleId, ModuleInfo, ProviderDiagnostics, Script, ScriptError, ScriptEvent, ScriptEventError,
        ScriptHost, ScriptReloadPolicy, ScriptStats, Scripting,
    };
    #[cfg(feature = "buke")]
    pub use crate::engine::scripting::{DEFAULT_REPL_BUDGET, LoadBukeError, REPL_MODULE, ReplSession};
    pub use crate::engine::wire_vec::{
        WIRE_VEC2, WIRE_VEC3, WIRE_VEC4, ensure_wire_vec, is_canonical_wire_vec, read_wire_vec2, read_wire_vec3, read_wire_vec4,
        wire_vec_desc, wire_vec_name, write_wire_vec2, write_wire_vec3, write_wire_vec4,
    };
}

pub mod mods {
    //! Loading mods: policy, sources, reports and errors.
    #[cfg(not(target_family = "wasm"))]
    pub use crate::engine::scripting::DirSource;
    pub use crate::engine::scripting::{
        ApprovalPolicy, ApprovedDependency, ApprovedLibrarySource, ApprovedProviderRequest, AssetHandler, BoundConsent, CapabilityInfo,
        ConsentDecision, ConsentError, DefaultPolicy, ExternalProvider, ExternalProviderFactory, Grant, LoadError, LoadInput, LoadReport,
        Loaded, MAX_CONSENT_BYTES, ModBody, ModComponent, ModError, ModItem, ModOptions, ModOverride, ModPolicy, ModRequest, ModSource,
        NATIVE_PERMISSION, NativeBackend, NativeMode, NativeSelection, NativeSelectionReason, PackageInfo, Preset, PresetPolicy,
        ProviderError, ProviderStats, Reloaded, RiskLevel, SpawnedBy, UnloadReport, approve_mod, capability_catalog, capability_info,
        load_approved_mod,
    };
    pub use crate::engine::scripting::{consent_request, consent_store};
}

pub mod cache {
    //! The compiled-script cache.
    pub use crate::engine::scripting::{CACHE_FORMAT, CACHE_STORE_PREFIX, CacheConfig, CacheDir, CacheStats, ScriptCache};
}

pub mod ecs {
    //! ECS and type-registry details: hecs, change ticks, the schedule builders and errors.
    pub use crate::engine::commands::{EngineCommands, ParCommands};
    pub use crate::engine::plugin::PluginError;
    pub use crate::engine::resources::Resources;
    pub use crate::engine::scene::{
        RestartSnapshot, RestoreReport, RestoreSnapshotPlugin, SCENE_FORMAT, Scene, SceneEntity, SceneError, SceneFileSource, SceneFiles,
        SceneLoaded, SceneOwned, SceneUnloaded, SceneValue, Snapshot, StdSceneFiles,
    };
    pub use crate::engine::schedule::{PendingSystem, ScheduleCommands, ScheduleError};
    pub use crate::engine::transform::HierarchyWarnings;
    pub use crate::engine::types::{CompError, ScriptField, TypeEntry, TypeError, TypeRegistry, entity_from_bits, entity_to_bits};
    pub use crate::engine::{EngineState, WindowActivity, WindowState, Windows};
    pub use hecs::*;
}

pub mod window {
    //! The window layer: `CursorIcon`, the clipboard functions, the window traits and backends.
    pub use crate::engine::window::*;
}

pub mod clipboard {
    //! System clipboard text (main thread). Native: SDL; headless / SDL not initialised: an
    //! in-process store; web: unsupported (`None` / `false`, DOM inputs handle it).
    pub use crate::engine::window::{clipboard_text, set_clipboard_text};
}

pub mod thread {
    //! The engine's global thread pool.
    pub use crate::engine::thread_pool::{JobHandle, global_pool_size, init_global_pool, set_global_pool_size, spawn_global};
    #[cfg(target_arch = "wasm32")]
    pub use crate::engine::thread_pool::{close_current_worker, spawn_event_worker};
    #[cfg(target_arch = "wasm32")]
    pub use gloo_timers::callback;
}

pub mod log {
    //! The logger trait and message types (`global_*` / `debug_*` are also in the prelude).
    pub use crate::engine::log::*;
}

#[cfg(feature = "buke")]
pub use buke;
/// Re-exported so `#[script_component]` and renderers need no direct dependency.
pub use bytemuck;
#[cfg(feature = "efa")]
pub use efa;
#[cfg(all(feature = "wasm-mods", not(target_arch = "wasm32")))]
pub use efe_wasm;
pub use efemod;
/// The VM crate; its `StructDesc` / `FieldDesc` / `Prim` describe script-visible layouts.
pub use efevm;
/// The Cranelift JIT (feature `jit`, native only), re-exported for its diagnostics counters.
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub use efevm_jit;
/// Math types used by components, re-exported as-is.
pub use glam;
/// The ECS used for the game world (ROADMAP Phase 3), re-exported as-is.
pub use hecs;
#[cfg(target_arch = "wasm32")]
pub use wasm_bindgen;
#[cfg(feature = "client")]
/// The GPU API the renderer traits is written against (re-exported so versions always match).
pub use wgpu;

#[cfg(target_family = "wasm")]
mod wasm {

    use wasm_bindgen::prelude::{Closure, wasm_bindgen};
    #[wasm_bindgen(js_namespace = console)]
    unsafe extern "C" {
        pub fn log(s: &str);
        pub fn warn(s: &str);
        pub fn error(s: &str);
    }

    #[wasm_bindgen]
    pub fn zort() -> wasm_bindgen::JsValue {
        web_sys::console::log_1(&"safasfi".into());
        let closure = Closure::wrap(Box::new(move |message: String| {
            web_sys::console::log_1(&message.into());
        }) as Box<dyn FnMut(String)>);

        // 2. Extract the JS function wrapper
        let js_func = closure.as_ref().clone();

        // 3. IMPORTANT: Forget the closure to keep it alive
        // If you don't do this, Rust will drop the 'closure' variable
        // at the end of this scope, and the JS function will become invalid.
        closure.forget();

        js_func
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::engine::messages::Message;

    /// JS sends messages in serde's default (externally tagged) shape;
    /// pin it so a refactor can't silently break `send_message` from JS.
    #[test]
    fn message_json_shape() {
        let shape = |m: &Message| serde_json::to_value(m).unwrap();
        assert_eq!(shape(&Message::Start), json!("Start"));
        assert_eq!(shape(&Message::Say("hi".into())), json!({ "Say": "hi" }));
        assert_eq!(shape(&Message::SetThreads(4)), json!({ "SetThreads": 4 }));

        let parsed: Message = serde_json::from_value(json!({ "ChangeTitle": "x" })).unwrap();
        assert!(matches!(parsed, Message::ChangeTitle(t) if t == "x"));
    }
}

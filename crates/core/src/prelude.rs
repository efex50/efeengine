//! `use efeengine_core::prelude::*;` brings in what a typical game file uses. The domains
//! have their own front doors at the crate root: [`render`](crate::render),
//! [`input`](crate::input), [`scripting`](crate::scripting), [`mods`](crate::mods),
//! [`ecs`](crate::ecs), [`math`](crate::math), [`cache`](crate::cache), [`log`](crate::log) and
//! [`thread`](crate::thread). Everything else, in full, is under [`engine`](crate::engine).

pub use crate::engine::{
    Engine,
    commands::Commands,
    components::{
        Children, EditorId, EditorOnly, GlobalTransform, GlobalTransform3D, Name, Parent, PreviousTransform3D, Transform, Transform3D,
        Velocity, interpolate_transform_3d,
    },
    config::{EngineConfig, Threads},
    events::Events,
    input::{InputState, Key, KeyCode, MouseButton},
    log::{debug_alert, debug_error, debug_info, debug_warn, global_alert, global_error, global_info, global_warn},
    order,
    parallel::{Access, ParCtx},
    plugin::Plugin,
    resources::{Res, ResMut},
    schedule::{Ctx, RunCtx, Stage, SystemEntry},
    time::Time,
    types::{ComponentInfo, ScriptBool, ScriptType},
};
#[cfg(feature = "client")]
pub use crate::engine::{
    components::{Camera, MeshHandle, NineSlice2D, Sprite, TextureHandle, Visibility},
    render::{DebugDraw2D, SpriteRenderer, Textures},
};
pub use efeengine_macros::{Component, ScriptType, main, script_component};
pub use glam::{Vec2, Vec3, Vec4, vec2, vec3, vec4};
pub use hecs::{Added, Changed, Entity, Mut, World};
#[cfg(target_arch = "wasm32")]
pub use wasm_bindgen;

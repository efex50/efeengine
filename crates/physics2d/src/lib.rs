//! Opt-in 2D physics plugin for `efeengine` built on `rapier2d` `0.36.1`.
//!
//! Works identically natively, on `wasm32`, and on headless dedicated servers (depends on
//! `efeengine-core` with `default-features = false`, no `client` feature required).
//!
//! Add [`Physics2DPlugin`] to an `Engine`, spawn entities with `Transform`, [`RigidBody2D`]
//! and [`Collider2D`], query the [`Physics2D`] resource (rays, shape/capsule casts, overlaps,
//! point queries), and move characters with [`CharacterController2D`].
//!
//! 2D games in `efeengine` typically use pixels or world units (16–100 units per object, speed
//! ~120 units/s). [`Physics2DConfig::length_unit`] configures how many world units equal one
//! metre (default `32.0`), scaling Rapier's internal solver tolerances, default gravity, and
//! collider density so a `length_unit x length_unit` box with density `1.0` weighs `1 kg`.
//!
//! Rapier uses `glam` 0.33 via `glamx`; `efeengine-core` uses `glam` 0.34. All conversions live
//! in a single private border module (`convert.rs`), so the public API shows only the engine's
//! math types. Advanced users who need joints or direct Rapier calls can access the raw Rapier
//! sets on [`Physics2D`], which follow `rapier2d` `0.36.1`.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod character;
mod character_cast;
mod character_move;
mod collider_build;
mod components;
mod convert;
#[cfg(feature = "debug-draw")]
mod debug_draw;
mod error;
mod events;
mod hierarchy;
mod plugin;
mod query;
mod records;
pub mod scripting;
mod shapes;
mod sync;
mod sync_colliders;
#[cfg(test)]
mod sync_tests;
mod warnings;
mod world;
mod writeback;

pub use character::{CharacterCollision2D, CharacterController2D, CharacterMoveResult2D};
pub use components::{
    Collider2D, ColliderShape2D, CollisionGroups2D, LockedAxes2D, MassProps2D, PreviousTransform, RigidBody2D, RigidBodyType2D,
    interpolate_transform_2d,
};
#[cfg(feature = "debug-draw")]
pub use debug_draw::{DebugLine2D, DebugRenderFlags2D};
pub use error::Physics2DError;
pub use events::{CollisionEvent2D, SensorEvent2D};
pub use plugin::{
    CAPTURE_PREV_SYSTEM, CHARACTER_STEP_SYSTEM, INTERPOLATE_SYSTEM, PRE_VELOCITY_SYSTEM, Physics2DPlugin, SCRIPT_BEGIN_SYSTEM,
    SCRIPT_END_SYSTEM, SCRIPT_PUMP_SYSTEM, STEP_SYSTEM, SYNC_SYSTEM,
};
pub use query::{PointProjection2D, QueryFilter2D, RayHit2D, ShapeCastHit2D};
pub use scripting::{Physics2DScripts, Violation};
pub use world::{DEFAULT_LENGTH_UNIT, Physics2D, Physics2DConfig};

/// Re-exported `rapier2d` crate (`0.36.1`) for advanced users accessing raw Rapier sets on
/// [`Physics2D`]. Follows Rapier's version and types (`glamx` / `glam` 0.33).
pub use rapier2d;

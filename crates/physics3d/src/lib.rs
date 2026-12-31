//! Opt-in 3D physics plugin for `efeengine` built on `rapier3d` `0.36.1`.
//!
//! Works identically natively, on `wasm32`, and on headless dedicated servers (depends on
//! `efeengine-core` with `default-features = false`, no `client` feature required).
//!
//! Add [`Physics3DPlugin`] to an `Engine`, spawn entities with `Transform3D`, [`RigidBody3D`]
//! and [`Collider3D`], query the [`Physics3D`] resource (rays, shape/capsule casts, overlaps,
//! point queries), and move characters with [`CharacterController3D`].
//!
//! Rapier uses `glam` 0.33 via `glamx`; `efeengine-core` uses `glam` 0.34. All conversions live
//! in a single private border module (`convert.rs`), so the public API shows only the engine's
//! math types. Advanced users who need joints or direct Rapier calls can access the raw Rapier
//! sets on [`Physics3D`], which follow `rapier3d` `0.36.1`.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod character;
mod character_cast;
mod components;
mod contacts;
mod convert;
#[cfg(feature = "debug-draw")]
mod debug_draw;
mod error;
mod events;
mod forces;
mod hierarchy;
mod joint_components;
mod joint_records;
mod plugin;
mod query;
mod records;
pub mod scripting;
mod shapes;
mod sync;
mod sync_colliders;
mod sync_joints;
#[cfg(test)]
mod sync_tests;
mod warnings;
mod world;
mod world_contacts;
mod world_forces;
mod world_static;
mod writeback;

pub use character::{CharacterCollision3D, CharacterController3D, CharacterMoveResult};
pub use components::{Collider3D, ColliderShape3D, CollisionGroups3D, LockedAxes3D, MassProps3D, RigidBody3D, RigidBodyType3D};
pub use contacts::{Contact3D, Impact3D};
#[cfg(feature = "debug-draw")]
pub use debug_draw::{DebugLine3D, DebugRenderFlags3D};
pub use error::Physics3DError;
pub use events::{CollisionEvent3D, SensorEvent3D};
pub use forces::{ConstantForce3D, ExplosionHit3D, ForceSpace3D};
pub use joint_components::{Joint3D, JointBroken3D, JointKind3D, JointLimits3D, JointMotor3D};
pub use plugin::{
    CHARACTER_STEP_SYSTEM, FORCE_FIXED_BEGIN_SYSTEM, FORCE_UPDATE_BEGIN_SYSTEM, Physics3DPlugin, SCRIPT_BEGIN_SYSTEM, SCRIPT_END_SYSTEM,
    SCRIPT_PUMP_SYSTEM, STEP_SYSTEM, SYNC_SYSTEM,
};
pub use query::{PointProjection3D, QueryFilter3D, RayHit3D, ShapeCastHit3D};
pub use scripting::{Physics3DScripts, Violation};
pub use world::{Physics3D, Physics3DConfig};

/// Re-exported `rapier3d` crate (`0.36.1`) for advanced users accessing raw Rapier sets on
/// [`Physics3D`]. Follows Rapier's version and types (`glamx` / `glam` 0.33).
pub use rapier3d;

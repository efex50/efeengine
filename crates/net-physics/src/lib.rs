//! Authoritative multiplayer physics replication (2D and 3D) and opt-in 2D/3D static-world
//! character prediction for `efeengine`.
//!
//! Works headless on servers and on `wasm32` clients; pulls in no rendering crates.
//!
//! - Enable `dim2` for [`NetPhysics2dPlugin`], 2D authoritative pose capture/presentation,
//!   [`motor::dim2::CharacterMotor2d`], and [`static_world::dim2::StaticCollision2d`].
//! - Enable `dim3` for [`NetPhysics3dPlugin`], 3D authoritative pose capture/presentation,
//!   [`motor::dim3::CharacterMotor3d`], and [`static_world::dim3::StaticCollision3d`].
//!
//! Games without `MultiplayerPlugin` or without this crate pay nothing. Replication is opt-in per
//! body via [`NetworkBody`]. Dynamic rigid-body transforms should never be marked `PREDICTED`
//! because multiplayer replay invokes only the simulation callback, not the full Rapier step.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod authority;
pub mod config;
pub mod motor;
pub mod plugin;
pub mod presentation;
pub mod replication;
pub mod static_world;

#[cfg(feature = "dim2")]
pub use authority::{capture_poses_2d, teleport_body_2d};
#[cfg(feature = "dim3")]
pub use authority::{capture_poses_3d, teleport_body_3d};
pub use config::{NetPhysicsConfig, NetPhysicsError, PhysicsNetMode};
#[cfg(feature = "dim2")]
pub use motor::dim2::{
    CharacterInput2d, CharacterMotor2d, CharacterMotorConfig2d, MotorResult2d, geometry_digest_2d, interpolate_motor_2d,
    predict_character_2d, sync_character_proxy_2d,
};
#[cfg(feature = "dim3")]
pub use motor::dim3::{
    CharacterInput3d, CharacterMotor3d, CharacterMotorConfig3d, MotorResult3d, geometry_digest_3d, interpolate_motor_3d,
    predict_character_3d, sync_character_proxy_3d,
};
pub use motor::{MOTOR_FLAG_CEILING_HIT, MOTOR_FLAG_JUMPED, MOTOR_FLAG_LANDED, MOTOR_FLAG_SLIDING};
#[cfg(feature = "dim2")]
pub use plugin::{
    CAPTURE_2D_SYSTEM, CHAR_POST_RECEIVE_2D_SYSTEM, CHAR_PRE_RECEIVE_2D_SYSTEM, CHAR_PRESENT_2D_SYSTEM, CHAR_SERVER_SYNC_2D_SYSTEM,
    CHAR_SYNC_2D_SYSTEM, NetPhysics2dPlugin, PRESENT_2D_SYSTEM,
};
#[cfg(feature = "dim3")]
pub use plugin::{
    CAPTURE_3D_SYSTEM, CHAR_POST_RECEIVE_3D_SYSTEM, CHAR_PRE_RECEIVE_3D_SYSTEM, CHAR_PRESENT_3D_SYSTEM, CHAR_SERVER_SYNC_3D_SYSTEM,
    CHAR_SYNC_3D_SYSTEM, NetPhysics3dPlugin, PRESENT_3D_SYSTEM,
};
pub use plugin::{CAPTURE_ORDER, CHARACTER_PRESENT_ORDER, POST_RECEIVE_ORDER, PRE_RECEIVE_ORDER, PRESENT_ORDER};
#[cfg(feature = "dim2")]
pub use presentation::{CharacterPresenter2d, present_poses_2d};
#[cfg(feature = "dim3")]
pub use presentation::{CharacterPresenter3d, present_poses_3d};
pub use replication::{
    CosmeticPhysics, NetworkBody, NetworkPose2d, NetworkPose3d, PredictedCharacter, interpolate_pose_2d, interpolate_pose_3d,
};
#[cfg(feature = "dim2")]
pub use static_world::dim2::{StaticCollider2d, StaticCollision2d};
#[cfg(feature = "dim3")]
pub use static_world::dim3::{StaticCollider3d, StaticCollision3d};

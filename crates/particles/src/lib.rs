//! Shared deterministic particle spawn clock and 2D CPU particle emitter plugin.
//!
//! The [`spawn`] module has no dependency on `efeengine-core` and is shared with
//! `efeengine-render3d` so 3D and 2D particles use the exact same RNG, spawn accumulator, burst
//! queue and range sanitisation helpers. Enable the default `d2` feature (and install
//! [`Particles2DPlugin`]) for [`ParticleEmitter2D`], [`Particles2D`], `Quads2D` extraction and
//! the `engine.particles2d` script namespace. See `structure.md` for the module graph.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod spawn;

#[cfg(feature = "d2")]
mod component;
#[cfg(feature = "d2")]
mod plugin;
#[cfg(feature = "d2")]
mod pool;
#[cfg(feature = "d2")]
pub mod scripting;
#[cfg(feature = "d2")]
mod sim;

#[cfg(feature = "d2")]
pub use component::{DEFAULT_MAX_PARTICLES, MAX_PARTICLES_PER_EMITTER, MAX_PARTICLES_TOTAL, PARTICLE_QUAD_RANK, ParticleEmitter2D};
#[cfg(feature = "d2")]
pub use plugin::{EXTRACT_SYSTEM, Particles2DPlugin, SCRIPT_PUMP_SYSTEM, STEP_SYSTEM};
#[cfg(feature = "d2")]
pub use pool::Particles2D;
#[cfg(feature = "d2")]
pub use scripting::Particles2DScripts;

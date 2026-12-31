//! Pluggable occlusion queries for 3D-anchored world UI elements.
//!
//! Hardware depth testing cannot fade an element smoothly behind a wall and would require
//! exposing the 3D renderer's depth buffer to the `Draw2D` overlay pipeline (with extra work on
//! WebGL2, where a depth attachment cannot be sampled while bound, and with no depth buffer in
//! SDL mode). A pluggable [`OcclusionQuery3D`] resource avoids GPU readback, runs identically on
//! native wgpu, SDL, WebGL2 and headless tests, and lets games answer occlusion with a physics
//! raycast or any custom visibility test.

use std::sync::Arc;

use efeengine_core::ecs::Resources;
use efeengine_core::prelude::{Entity, Vec3, World};

/// Arguments passed to an [`OcclusionQuery3D`] callback for one `(window, element)` pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OcclusionCheck {
    /// Window id whose active 3D camera is being tested (`0` = main window).
    pub window: u32,
    /// Camera eye position in world space.
    pub eye: Vec3,
    /// Target world position (already includes [`Anchor3D::world_offset`](crate::Anchor3D::world_offset)).
    pub target: Vec3,
    /// Unit direction from [`eye`](Self::eye) toward [`target`](Self::target).
    pub direction: Vec3,
    /// Distance from [`eye`](Self::eye) to [`target`](Self::target) in world units.
    pub distance: f32,
    /// Entity referenced by [`Target3D::Entity`](crate::Target3D::Entity), if any, so a physics
    /// raycast can exclude the anchored entity itself.
    pub target_entity: Option<Entity>,
    /// The UI entity carrying [`Anchor3D`](crate::Anchor3D).
    pub ui_entity: Entity,
}

type OcclusionFn = dyn Fn(&World, &Resources, &OcclusionCheck) -> f32 + Send + Sync + 'static;

/// Optional resource answering whether a 3D-anchored UI element with
/// [`Depth3D::occlude`](crate::Depth3D::occlude) is blocked from a window's 3D camera.
///
/// Register one with `engine.insert_resource(OcclusionQuery3D::new(...))`. Without this resource,
/// occlusion checks are skipped at zero cost.
#[derive(Clone)]
pub struct OcclusionQuery3D {
    query: Arc<OcclusionFn>,
}

impl OcclusionQuery3D {
    /// Create an occlusion query returning `true` when the line of sight is blocked.
    pub fn new(f: impl Fn(&World, &Resources, &OcclusionCheck) -> bool + Send + Sync + 'static) -> Self {
        Self { query: Arc::new(move |world, resources, check| if f(world, resources, check) { 0.0 } else { 1.0 }) }
    }

    /// Create an occlusion query returning a visibility factor in `0.0..=1.0` (`0.0` = fully
    /// blocked, `1.0` = clear; intermediate values represent partial occlusion).
    /// Non-finite values are treated as `1.0`.
    pub fn with_visibility(f: impl Fn(&World, &Resources, &OcclusionCheck) -> f32 + Send + Sync + 'static) -> Self {
        Self {
            query: Arc::new(move |world, resources, check| {
                let v = f(world, resources, check);
                if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 }
            }),
        }
    }

    /// Evaluate visibility (`0.0` = blocked, `1.0` = clear) for `check`.
    pub fn visibility(&self, world: &World, resources: &Resources, check: &OcclusionCheck) -> f32 {
        (self.query)(world, resources, check)
    }
}

impl std::fmt::Debug for OcclusionQuery3D {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcclusionQuery3D").finish_non_exhaustive()
    }
}

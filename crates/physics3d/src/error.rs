//! Error types returned by validation, shape construction, character queries and body helpers.

use efeengine_core::hecs::Entity;
use thiserror::Error;

/// Errors produced when validating physics inputs or querying entities.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum Physics3DError {
    /// A numeric parameter was NaN, infinite, or outside its valid range.
    #[error("invalid {name}: {reason}")]
    InvalidValue { name: &'static str, reason: &'static str },

    /// A transform quaternion was zero-length or non-finite.
    #[error("invalid rotation quaternion (zero or non-finite)")]
    InvalidRotation,

    /// A transform scale was non-finite or non-positive.
    #[error("invalid scale {scale:?}: all axes must be finite and positive")]
    InvalidScale { scale: [f32; 3] },

    /// A parent's world transform was singular, reflected, or non-finite.
    #[error("parent world transform cannot be inverted into a rigid local pose")]
    InvalidParentTransform,

    /// A convex hull had too few points or was degenerate (collinear, coplanar, or duplicate).
    #[error("invalid convex hull: {0}")]
    InvalidConvexHull(&'static str),

    /// A triangle mesh was empty, had out-of-range indices, or failed Rapier validation.
    #[error("invalid triangle mesh: {0}")]
    InvalidTriMesh(String),

    /// A heightfield had invalid dimensions, mismatched length, or non-finite values.
    #[error("invalid heightfield: {0}")]
    InvalidHeightField(&'static str),

    /// The requested entity does not currently have a synced rigid body.
    #[error("entity {0:?} has no rigid body in the physics world")]
    MissingBody(Entity),
}

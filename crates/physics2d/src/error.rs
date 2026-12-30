//! Error types returned by validation, shape construction, character queries and body helpers.

use efeengine_core::hecs::Entity;
use thiserror::Error;

/// Errors produced when validating 2D physics inputs or querying entities.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum Physics2DError {
    /// A numeric parameter was NaN, infinite, or outside its valid range.
    #[error("invalid {name}: {reason}")]
    InvalidValue { name: &'static str, reason: &'static str },

    /// A transform rotation angle was non-finite.
    #[error("invalid rotation angle (must be finite)")]
    InvalidRotation,

    /// A transform scale was non-finite or non-positive.
    #[error("invalid scale {scale:?}: all axes must be finite and positive")]
    InvalidScale { scale: [f32; 2] },

    /// A parent's world transform was singular, reflected, or non-finite.
    #[error("parent world transform cannot be inverted into a rigid local pose")]
    InvalidParentTransform,

    /// A segment had zero length or non-finite endpoints.
    #[error("invalid segment: {0}")]
    InvalidSegment(&'static str),

    /// A polyline had too few vertices, out-of-range indices, or only degenerate edges.
    #[error("invalid polyline: {0}")]
    InvalidPolyline(String),

    /// A convex hull had too few points or was degenerate (collinear or duplicate).
    #[error("invalid convex hull: {0}")]
    InvalidConvexHull(&'static str),

    /// A triangle mesh was empty, had out-of-range indices, or failed Rapier validation.
    #[error("invalid triangle mesh: {0}")]
    InvalidTriMesh(String),

    /// A heightfield had invalid length, invalid scale, or non-finite values.
    #[error("invalid heightfield: {0}")]
    InvalidHeightField(&'static str),

    /// The requested entity does not currently have a synced rigid body.
    #[error("entity {0:?} has no rigid body in the physics world")]
    MissingBody(Entity),
}

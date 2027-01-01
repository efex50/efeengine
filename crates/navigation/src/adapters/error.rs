use efeengine_core::hecs::Entity;
use thiserror::Error;

/// Why a source could not contribute geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SkipReason {
    /// The entity has no synchronized collider or model handle.
    #[error("missing synchronized source")]
    Missing,
    /// The source or its owning body is disabled.
    #[error("disabled source")]
    Disabled,
    /// The game's selection excluded the source.
    #[error("excluded by source filter")]
    Filtered,
    /// The source contains invalid data.
    #[error("{0}")]
    Invalid(&'static str),
    /// The adapter cannot convert this kind of geometry.
    #[error("unsupported shape")]
    Unsupported,
}

/// A source capture or conversion failed.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AdapterError {
    /// An adapter setting is invalid.
    #[error("invalid adapter setting: {0}")]
    Config(&'static str),
    /// A required source or an anonymous raw physics source failed.
    #[error("navigation source {entity:?} ({shape}): {reason}")]
    Source {
        /// Entity, if the source has one.
        entity: Option<Entity>,
        /// Shape or source kind.
        shape: &'static str,
        /// Why it failed.
        reason: SkipReason,
    },
    /// A resource limit was exceeded.
    #[error("navigation source {entity:?} ({shape}): {limit} limit {max} exceeded (found {found})")]
    Limit {
        /// Entity, if known.
        entity: Option<Entity>,
        /// Shape or source kind.
        shape: &'static str,
        /// Name of the resource limit.
        limit: &'static str,
        /// Configured maximum.
        max: usize,
        /// Observed size.
        found: usize,
    },
    /// A selected model has yet to publish its first revision.
    #[error("navigation model {id} on {entity:?} is loading")]
    NotReady {
        /// Selected entity.
        entity: Entity,
        /// Model handle ID.
        id: u32,
    },
    /// The synchronized sources changed during a live extraction.
    #[error("navigation sources changed during extraction")]
    Changed,
    /// The job already failed or returned its output.
    #[error("navigation extraction has ended")]
    Ended,
}

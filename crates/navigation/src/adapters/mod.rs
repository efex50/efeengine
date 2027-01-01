//! Optional, CPU-side adapters from synchronized colliders and static scene models.

#[cfg(any(feature = "physics2d", feature = "physics3d"))]
mod curves;
mod error;
mod filter;
mod gather;
#[cfg(any(feature = "physics2d", feature = "physics3d"))]
mod physics;
#[cfg(feature = "physics2d")]
pub mod physics2d;
#[cfg(feature = "physics3d")]
pub mod physics3d;
#[cfg(feature = "scene3d")]
pub mod scene3d;
#[cfg(any(feature = "physics3d", feature = "scene3d"))]
mod triangles;

pub use error::{AdapterError, SkipReason};
pub use filter::{SourceFilter, SourcePredicate, SourceSelection};
pub use gather::{AdapterLimits, GatherJob, Gathered, SourceReport, SourceTracker};
#[cfg(any(feature = "physics3d", feature = "scene3d"))]
pub use triangles::NavTriangle;

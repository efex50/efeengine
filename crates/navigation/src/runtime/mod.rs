//! Runtime maps, generational request storage, scratch pooling, transactional publication and
//! deterministic fixed-tick scheduler.

pub mod changes;
pub(crate) mod link_index;
pub mod maps;
pub mod overlay;
pub mod overlay_geom;
pub mod requests;
pub mod scheduler;
pub mod stats;

pub use changes::{MapSourceKey, PublishBatch, PublishDiscardReason, PublishOp, PublishOutcome, PublishTarget};
pub use overlay_geom::{Obstacle, ObstacleEffect, ObstacleShape};
pub use scheduler::Navigation;
pub use stats::{NavStats, PathValidity, RequestKind, RequestStatus};

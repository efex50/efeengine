//! Immutable navigation graph data, builder, spatial BVH and topology validation.

pub mod builder;
pub mod mesh;
pub mod overlay;
pub mod region;
pub mod spatial;
pub mod validate;

pub use builder::NavGraphBuilder;
pub use mesh::{NavMesh, NavSnapshot};
pub use overlay::{NavOverlay, effective_area_cost_q8, effective_transition_cost};
pub use region::{
    ActionKind, ActionRecord, LinkDirection, LinkSpec, PortalEdge, Region, RegionKind, Transition, TransitionKind, TransitionSpec,
};
pub use spatial::{BvhNode, SpatialIndex};
pub use validate::validate_mesh;

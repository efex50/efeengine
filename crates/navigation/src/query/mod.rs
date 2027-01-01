//! Nearest-point lookup, weighted incremental A* search, filters, funnel smoothing and paths.

pub mod astar;
pub mod corridor;
pub mod filter;
pub mod funnel;
pub mod heap;
pub mod nearest;
pub mod path;
pub mod scratch;

pub use astar::{NavSearch, PathQuery, SearchProgress, find_path_blocking};
pub use filter::{AREA_COST_ONE_Q8, NavFilter};
pub use nearest::{NavLocation, NearestQuery, NearestSearch, nearest_point, nearest_point_in_snapshot};
pub use path::{NavPath, PartialReason, PathAction, PathOutcome, PathPoint};
pub use scratch::SearchScratch;

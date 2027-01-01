//! Background precise obstacle carving into registered navigation map sources (WP12 part 2).
//!
//! When a blocking obstacle marked with [`Obstacle::carve`](crate::Obstacle::carve) comes to rest
//! on a map whose source was registered on [`NavCarving`], a low-priority background job re-bakes
//! the map from its immutable source plus all settled carved obstacles and swaps it in atomically
//! at the fixed-tick publication boundary.
//!
//! Until the background bake publishes, the obstacle continues closing the whole region it touches
//! in the conservative overlay.

mod manager;
mod shape;
mod source;

pub use manager::{CARVE_SYSTEM, CarveConfig, CarveStatus, NavCarving, run_carve_tick};

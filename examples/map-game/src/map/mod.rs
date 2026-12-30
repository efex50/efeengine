//! The baked map: what `maps/*.svg` becomes and what the game loads.

mod demo;
mod format;

pub use demo::demo;
pub use format::{Border, Country, Lod, MAP_VERSION, MapData, MapError, NO_PROVINCE, Province, WORLD_WIDTH};

//! The baked map: what the Natural Earth GeoJSON becomes and what the game loads.

mod demo;
mod format;
mod packed;

pub use demo::demo;
pub use format::{Border, Country, Lod, MAP_VERSION, MapData, MapError, NO_PROVINCE, Province, WORLD_WIDTH};
pub use packed::PACK_SCALE;

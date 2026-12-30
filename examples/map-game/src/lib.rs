//! Country strategy example: one world map of provinces, owners that change, occupied provinces
//! drawn with stripes. `map` is the data, `world` the rules, `render` the province renderer.

pub mod map;
pub mod view;

#[cfg(feature = "bake")]
pub mod bake;

pub fn run() {
    println!("map_game: not playable yet");
}

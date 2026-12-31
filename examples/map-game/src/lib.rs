//! Country strategy example: one world map of provinces, owners that change, occupied provinces
//! drawn with stripes. `map` is the data, `world` the rules, `view` what both share
//! with the province renderer in `render`.

#[cfg(feature = "bake")]
pub mod bake;
pub mod camera;
pub mod country_names;
pub mod game;
pub mod labels;
pub mod loader;
pub mod map;
pub mod maps;
pub mod picking;
pub mod province_names;
pub mod render;
pub mod sim;
pub mod text;
pub mod ui;
pub mod view;
pub mod world;

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_platform::fs::{AssetStore, Key};
use efeengine_storage::StoragePlugin;
use efeengine_ui::UiPlugin;
use efeengine_world_ui::WorldUiPlugin;

use map::MapData;
use text::Lang;
use view::{MapSlot, SharedMapView};

pub const GAME: &str = "map_game";
pub const WORLD_MAP_KEY: &str = "assets/world.map";

/// Loads a map from `store` at `key`, falling back to [`map::demo()`] with a toast if absent or
/// invalid. Purely reads `store` so tests are independent of the working tree.
pub fn load_map_from_store(store: &dyn AssetStore, key: &str) -> (Arc<MapData>, Option<String>) {
    let parsed = Key::parse(key).ok();
    let bytes = parsed.as_ref().and_then(|k| store.get_bytes(k).ok());
    match bytes {
        Some(data) => match MapData::from_bytes(&data) {
            Ok(map) => (Arc::new(map), None),
            Err(err) => {
                global_warn(&format!("[{GAME}] invalid {key}: {err}; using demo map"));
                (Arc::new(map::demo()), Some(Lang::default().msg_demo_fallback().to_string()))
            }
        },
        None => {
            global_warn(&format!("[{GAME}] {key} not found; using demo map"));
            (Arc::new(map::demo()), Some(Lang::default().msg_demo_fallback().to_string()))
        }
    }
}

/// Sets up plugins, loads or uses the given map, and wires the game without starting the loop.
pub fn setup_with_map(engine: &mut Engine, map: Arc<MapData>, initial_toast: Option<String>) -> SharedMapView {
    let view = game::setup(engine, map, initial_toast);
    render::install_map_renderer(engine, view.clone());
    view
}

#[main]
fn main() {
    match Engine::new(GAME) {
        Ok(mut engine) => {
            if let Ok(storage) = StoragePlugin::new(GAME) {
                if let Err(e) = engine.add_plugin(storage) {
                    global_warn(&format!("[{GAME}] storage plugin failed: {e}"));
                }
            } else {
                global_warn(&format!("[{GAME}] storage unavailable; saves disabled"));
            }
            engine.add_plugin(UiPlugin::new()).expect("UiPlugin");
            engine.add_plugin(WorldUiPlugin).expect("WorldUiPlugin");
            let slot = MapSlot::empty();
            render::install_pending_map_renderer(&mut engine, slot.clone());
            loader::install(&mut engine, slot);
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}

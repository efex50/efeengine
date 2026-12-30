//! Country strategy example: one world map of provinces, owners that change, occupied provinces
//! drawn with stripes. `map` is the data, `world` the rules, `view` the shared render state.

pub mod camera;
pub mod game;
pub mod labels;
pub mod map;
pub mod picking;
pub mod text;
pub mod ui;
pub mod view;
pub mod world;

use std::sync::Arc;

use efeengine_core::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use efeengine_storage::Storage;
use efeengine_storage::StoragePlugin;
use efeengine_ui::UiPlugin;
use efeengine_world_ui::WorldUiPlugin;

use map::MapData;
use text::Lang;
use view::SharedMapView;

pub const GAME: &str = "map_game";
const WORLD_MAP_KEY: &str = "assets/world.map";
#[cfg(not(target_arch = "wasm32"))]
const MAX_MAP_BYTES: u64 = 128 * 1024 * 1024;

include!(concat!(env!("OUT_DIR"), "/embedded_map.rs"));

/// Installs the province map renderer. Agent 2 connects the real renderer here when merging.
pub fn install_renderer(engine: &mut Engine, view: SharedMapView) {
    let _ = (engine, view);
}

/// Loads `assets/world.map` (embedded on wasm32 when present at build time; read from storage or
/// disk natively), falling back to [`map::demo()`] with a warning if absent or invalid.
pub fn load_map(engine: &Engine) -> (Arc<MapData>, Option<String>) {
    let bytes = read_world_map_bytes(engine);
    match bytes {
        Some(data) => match MapData::from_bytes(&data) {
            Ok(map) => (Arc::new(map), None),
            Err(err) => {
                let msg = format!("[{GAME}] invalid {WORLD_MAP_KEY}: {err}; using demo map");
                global_warn(&msg);
                (Arc::new(map::demo()), Some(Lang::default().msg_demo_fallback().to_string()))
            }
        },
        None => {
            global_warn(&format!("[{GAME}] {WORLD_MAP_KEY} not found; using demo map"));
            (Arc::new(map::demo()), Some(Lang::default().msg_demo_fallback().to_string()))
        }
    }
}

fn read_world_map_bytes(engine: &Engine) -> Option<Vec<u8>> {
    if let Some(embedded) = EMBEDDED_WORLD_MAP {
        return Some(embedded.to_vec());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(key) = efeengine_platform::fs::Key::parse(WORLD_MAP_KEY)
            && let Some(storage) = engine.resources().get::<Storage>()
            && let Ok(bytes) = storage.mounts().assets.get_bytes(&key)
        {
            return Some(bytes.to_vec());
        }
        // Fallback when launched from the workspace root instead of `examples/map-game/`.
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(WORLD_MAP_KEY);
        for candidate in [std::path::Path::new("examples/map-game/assets/world.map"), manifest_path.as_path()] {
            if let Ok(bytes) = efeengine_platform::fs::native::read(candidate, MAX_MAP_BYTES) {
                return Some(bytes.to_vec());
            }
        }
    }
    let _ = engine;
    None
}

/// Sets up plugins, loads or uses the given map, and wires the game without starting the loop.
pub fn setup_with_map(engine: &mut Engine, map: Arc<MapData>, initial_toast: Option<String>) -> SharedMapView {
    let view = game::setup(engine, map, initial_toast);
    install_renderer(engine, view.clone());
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
            let (map, toast) = load_map(&engine);
            let _view = setup_with_map(&mut engine, map, toast);
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}

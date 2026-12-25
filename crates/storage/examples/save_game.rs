//! The game of the browser test (tests/web/run.mjs): it logs what it loads and saves or deletes
//! when the page sends `{ "Say": "save" }` or `{ "Say": "delete" }`, and the storage info for
//! `{ "Say": "info" }`. At start it loads a script from source and logs the cache statistics.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::engine::messages::Message;
use efeengine_core::mods::LoadInput;
use efeengine_core::prelude::*;
use efeengine_platform::fs::StorageInfo;
use efeengine_storage::{Saves, Storage, StorageEvent, StoragePlugin, StorageStatus};

const SCENE: &str = "scenes/level.ron";

efeengine_storage::web_game_id!("efe-save-test");

fn report(engine: &mut Engine) {
    let scene = engine.load_scene_file(SCENE).map_or_else(|e| e.to_string(), |e| e.len().to_string());
    let slot = engine.resources().get::<Saves>().map(|s| s.get_ron::<u32>("slot"));
    let backend = engine.resources().get::<Storage>().map(|s| s.capabilities());
    let status = engine.resources().get::<StorageStatus>().map(|s| (s.is_ready(), s.load_errors().to_vec()));
    let prefab = engine.load_prefab("Crate").map_or_else(|e| e.to_string(), |p| p.entities.len().to_string());
    global_info(&format!("E2E boot scene={scene} prefab={prefab} slot={slot:?} caps={backend:?} status={status:?}"));
}

fn load_script(engine: &mut Engine) {
    let files = MemSource::new()
        .with("main.efa", "use \"lib.efa\" as l\nexport fn main() -> i64 {\n    reg x\n    i64.add x, x, l.LIMIT\n    ret x\n}\n")
        .with("lib.efa", "pub const LIMIT = 7\n");
    let loaded = engine.load_input(LoadInput::Efa { name: "boot", files: &files, root: "main.efa" });
    let stats = engine.cache().stats();
    global_info(&format!("E2E script ok={} {stats:?}", loaded.is_ok()));
}

#[main]
fn main() {
    let mut engine = Engine::new("save test").expect("engine");
    let plugin = StoragePlugin::new("efe-save-test").expect("storage");
    engine.add_plugin(plugin).expect("storage plugin");
    load_script(&mut engine);
    report(&mut engine);
    engine.add_system(Stage::Update, |ctx| {
        for event in ctx.events::<StorageEvent>() {
            global_info(&format!("E2E event {event:?}"));
        }
        let said: Vec<String> = ctx
            .events::<Message>()
            .iter()
            .filter_map(|m| match m {
                Message::Say(what) => Some(what.clone()),
                _ => None,
            })
            .collect();
        for what in said {
            match what.as_str() {
                "save" => ctx.commands.engine_task(|engine| {
                    let entity = engine.spawn_scene_owned();
                    let _ = engine.world_mut().insert_one(entity, Transform::default());
                    let saved = efeengine_storage::save_scene(engine, SCENE);
                    let slot = engine.resources().get::<Saves>().map(|s| s.set_ron("slot", &7_u32));
                    global_info(&format!("E2E save scene={saved:?} slot={slot:?}"));
                }),
                "delete" => ctx.commands.engine_task(|engine| {
                    let deleted = efeengine_storage::delete_overlay(engine, SCENE);
                    global_info(&format!("E2E delete {deleted:?}"));
                }),
                "info" => global_info(&format!("E2E info {:?}", ctx.resources.get::<StorageInfo>().map(|i| *i))),
                _ => {}
            }
        }
    });
    engine.game_loop();
}

//! coin_dash_buke without a window: the game script and both mods run, the bot collects the
//! coins and a second round starts. Once with the mod folders, once with the mods packed into
//! `.efmod` files by `efescript pack`.
//! Run on its own: `cargo test -p coin_dash_buke`.

use std::path::{Path, PathBuf};

use coin_dash_buke::*;
use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efa::asm::FsSource;
use efeengine_core::efevm::ApiIndex;
use efeengine_core::mods::LoadInput;
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efescript::pack::pack_dir;

const DT: f64 = 1.0 / 60.0;
/// Far more than the bot needs for the first round (5 coins).
const MAX_FRAMES: usize = 3000;

fn mod_dir(id: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("mods").join(id)
}

fn engine() -> (Engine, Game) {
    // never the platform cache directory
    let cfg = EngineConfig {
        fixed_dt: DT,
        script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() },
        ..EngineConfig::headless()
    };
    let mut e = Engine::with_config(cfg).expect("headless engine");
    let game = setup(&mut e);
    game.set_autoplay(true);
    (e, game)
}

fn logged(e: &Engine, level: LogLevel) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == level).map(|l| l.text.clone()).collect()
}

/// Runs until the second round, then checks the score.
fn play(mut e: Engine, game: Game) {
    let mut round2 = false;
    for _ in 0..MAX_FRAMES {
        e.run_frames(1, DT);
        let errors = logged(&e, LogLevel::Error);
        assert!(errors.is_empty(), "{errors:?}");
        if logged(&e, LogLevel::Info).iter().any(|l| l == "[dash_core] round 2") {
            round2 = true;
            break;
        }
    }
    let infos = logged(&e, LogLevel::Info);
    assert!(round2, "no second round, score {}: {infos:?}", game.score());
    assert!(infos.iter().any(|l| l == "[dash_core] round 1"), "{infos:?}");
    // the five coins of round 1; round 2 has not been touched yet
    assert_eq!(game.score(), 5);
    // the second round's coins appear and are collected too
    for _ in 0..MAX_FRAMES {
        if game.score() >= 7 {
            break;
        }
        e.run_frames(1, DT);
    }
    assert!(game.score() >= 7, "score {}", game.score());
    assert!(logged(&e, LogLevel::Error).is_empty(), "{:?}", logged(&e, LogLevel::Error));
}

#[test]
fn plays_with_the_mod_folders() {
    let (mut e, game) = engine();
    load_script(&mut e).unwrap_or_else(|err| panic!("main.buke: {err}"));
    for (id, _, _) in MODS {
        let files = FsSource::new(mod_dir(id));
        e.load_input(LoadInput::Folder { label: id, files: &files, assets: &[] }).unwrap_or_else(|err| panic!("{id}: {err}"));
    }
    play(e, game);
}

#[test]
fn plays_with_packed_mods() {
    // packed against the game's exported index, plus the fragment of every mod packed before
    let index = ApiIndex::from_json(&engine().0.export_api_index()).expect("exported index");
    let mut indices = vec![index];
    let mut packages = Vec::new();
    for (id, _, _) in MODS {
        let refs: Vec<&ApiIndex> = indices.iter().collect();
        let packed = pack_dir(&mod_dir(id), &refs).unwrap_or_else(|err| panic!("pack {id}: {err}"));
        indices.push(packed.api.clone());
        packages.push((id, packed.bytes));
    }

    let (mut e, game) = engine();
    load_script(&mut e).unwrap_or_else(|err| panic!("main.buke: {err}"));
    for (label, bytes) in &packages {
        e.load_input(LoadInput::Package { label, bytes }).unwrap_or_else(|err| panic!("{label}: {err}"));
    }
    play(e, game);
}

#[test]
fn the_embedded_sources_load() {
    let (mut e, _) = engine();
    load_script(&mut e).unwrap_or_else(|err| panic!("main.buke: {err}"));
    assert_eq!(load_mods(&mut e).unwrap_or_else(|err| panic!("{err}")).len(), 2);
    e.run_frames(2, DT);
    assert!(logged(&e, LogLevel::Error).is_empty(), "{:?}", logged(&e, LogLevel::Error));
}

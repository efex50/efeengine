//! coin_dash_buke: a small coin_dash written in Büke, as a game script plus two mods.
//!
//! | source | job |
//! |---|---|
//! | `scripts/main.buke` | the game script: spawns the player; `@script class Player` steers it |
//! | `mods/dash_core` | score and rounds: `@component Coin`, `@event RoundStarted`, `@provide pickup`, `player_x`, `player_y` |
//! | `mods/dash_coins` | spawns coins on `RoundStarted`, picks them up through `dash_core.pickup` |
//!
//! Rust keeps the window, the camera, the `Hero` component the three scripts share and the
//! `game` namespace ([`register_api`]). The sources are embedded in the binary; with
//! `$EFE_SCRIPT_DIR` set (native), `main.buke` is loaded from that directory and watched.
//!
//! WASD / arrows move. `COIN_DASH_AUTOPLAY=1` walks to the nearest coin.

// `#[main]` leaves `main` out of the native lib target, so its callees look unused there.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use efeengine_core::efa::asm::MemSource;
use efeengine_core::efevm::{ApiType, HostFn, HostOk};
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;

pub const GAME: &str = "coin_dash_buke";
/// Module name of the game script (the `[..]` prefix of its log lines).
pub const SCRIPT: &str = "main";

pub const SCRIPT_SOURCE: &str = include_str!("../scripts/main.buke");

/// The mods in load order: `(id, mod.toml, src/main.buke)`.
pub const MODS: [(&str, &str, &str); 2] = [
    ("dash_core", include_str!("../mods/dash_core/mod.toml"), include_str!("../mods/dash_core/src/main.buke")),
    ("dash_coins", include_str!("../mods/dash_coins/mod.toml"), include_str!("../mods/dash_coins/src/main.buke")),
];

/// The player. `dash_coins` writes the nearest coin into `target`; the player script's bot
/// walks there.
#[script_component]
#[derive(Default)]
pub struct Hero {
    pub target: Vec2,
    /// 1 while `target` is a coin.
    pub has_target: u32,
}

/// What the `game.*` functions and the tests share.
#[derive(Clone)]
pub struct Game {
    score: Arc<AtomicI64>,
    autoplay: Arc<AtomicBool>,
}

impl Game {
    pub fn score(&self) -> i64 {
        self.score.load(Ordering::Relaxed)
    }

    pub fn set_autoplay(&self, on: bool) {
        self.autoplay.store(on, Ordering::Relaxed);
    }
}

/// Register the `Hero` component and the `game` namespace.
pub fn register_api(engine: &mut Engine) -> Game {
    engine.set_game_name(GAME);
    engine.register::<Hero>().expect("register Hero");
    engine.define_namespace("game", 1, GAME, "Functions of the coin_dash_buke game.").expect("define namespace game");
    let game = Game {
        score: Arc::default(),
        autoplay: Arc::new(AtomicBool::new(std::env::var_os("COIN_DASH_AUTOPLAY").is_some_and(|v| !v.is_empty()))),
    };
    let s = game.score.clone();
    engine
        .register_host_fn(
            HostFn::new("game", "score_add")
                .doc("Add `points` to the score and return the new total.")
                .param("points", ApiType::I64)
                .result("total", ApiType::I64),
            move |_c, a, r| {
                let points = a.i64(0)?;
                r.set_i64(0, s.fetch_add(points, Ordering::Relaxed) + points)?;
                Ok(HostOk::Continue)
            },
        )
        .expect("register game.score_add");
    let f = game.autoplay.clone();
    engine
        .register_host_fn(
            HostFn::new("game", "autoplay").doc("True when the bot should play.").result("on", ApiType::Bool),
            move |_c, _a, r| {
                r.set_bool(0, f.load(Ordering::Relaxed))?;
                Ok(HostOk::Continue)
            },
        )
        .expect("register game.autoplay");
    game
}

/// Each mod gets what its `mod.toml` asks for, if the game knows the mod.
pub fn mod_policy(r: &ModRequest<'_>) -> Result<Grant, String> {
    let known: &[&str] = match r.manifest.id.as_str() {
        "dash_core" => &["engine.world", "engine.events", "game"],
        "dash_coins" => &["engine.world", "engine.events", "engine.random", "game"],
        other => return Err(format!("unknown mod `{other}`")),
    };
    Ok(Grant { namespaces: known.iter().map(|s| s.to_string()).collect(), ..Grant::default() })
}

/// Everything except the scripts and mods.
pub fn setup(engine: &mut Engine) -> Game {
    let game = register_api(engine);
    engine.set_mod_policy(mod_policy);
    engine.world_mut().spawn((
        Camera { zoom: 1.25, clear_color: [0.02, 0.03, 0.05, 1.0], ..Camera::orthographic_2d() },
        Transform::default(),
    ));
    game
}

/// Compile and load the embedded game script; its `init` spawns the player.
pub fn load_script(engine: &mut Engine) -> Result<ModuleId, LoadError> {
    let files = MemSource::new().with("main.buke", SCRIPT_SOURCE);
    Ok(engine.load_input(LoadInput::Buke { name: SCRIPT, files: &files, root: "main.buke" })?.id())
}

/// Compile and load the embedded mods.
pub fn load_mods(engine: &mut Engine) -> Result<Vec<ModuleId>, LoadError> {
    MODS.iter()
        .map(|(id, toml, main)| {
            let files = MemSource::new().with("mod.toml", toml).with("src/main.buke", main);
            Ok(engine.load_input(LoadInput::Folder { label: id, files: &files, assets: &[] })?.id())
        })
        .collect()
}

/// `main.buke` from `$EFE_SCRIPT_DIR`, watched for edits; `None` if the variable is not set.
#[cfg(not(target_family = "wasm"))]
fn load_watched_script(engine: &mut Engine) -> Option<Result<(), String>> {
    let dir = std::env::var_os("EFE_SCRIPT_DIR").filter(|d| !d.is_empty())?;
    let path = std::path::PathBuf::from(dir).join("main.buke");
    Some(
        engine
            .load(&path)
            .map_err(|e| e.to_string())
            .and_then(|l| engine.watch_source(l.id(), &path).map_err(|e| e.to_string())),
    )
}

fn load_all(engine: &mut Engine) {
    #[cfg(not(target_family = "wasm"))]
    let script = load_watched_script(engine).unwrap_or_else(|| load_script(engine).map(drop).map_err(|e| e.to_string()));
    #[cfg(target_family = "wasm")]
    let script = load_script(engine).map(drop).map_err(|e| e.to_string());
    if let Err(e) = script {
        global_warn(&format!("[{GAME}] cannot load main.buke: {e}"));
    }
    if let Err(e) = load_mods(engine) {
        global_warn(&format!("[{GAME}] cannot load the mods: {e}"));
    }
}

#[main]
fn main() {
    match Engine::new(GAME) {
        Ok(mut engine) => {
            setup(&mut engine);
            load_all(&mut engine);
            engine.set_renderer_2d(SpriteRenderer::new());
            global_info(&format!("[{GAME}] WASD / arrows to move: collect the coins"));
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}

//! The client. Move with WASD or the arrow keys, Esc quits.
//!
//! `net_game_client [--connect 127.0.0.1:7777] [--transport tcp|udp|ws] [--name NAME] [--bot]
//! [--headless [--until-coins N]] [--seconds S]`

use std::process::ExitCode;

use efeengine_core::prelude::*;
use net_game::cli::Args;
use net_game::client::{Options, WINDOW, setup};

fn run() -> Result<bool, String> {
    let mut args = Args::from_env();
    let headless = args.flag("--headless");
    let options = Options {
        transport: args.value("--transport")?.unwrap_or_else(|| "tcp".into()),
        connect: args.value("--connect")?.unwrap_or_else(|| "127.0.0.1:7777".into()),
        name: args.value("--name")?.unwrap_or_default(),
        bot: args.flag("--bot"),
        until_coins: args.value("--until-coins")?.unwrap_or(0),
        seconds: args.value("--seconds")?.unwrap_or(0.0),
    };
    args.finish()?;
    let config = EngineConfig { headless, size: WINDOW, ..EngineConfig::new("net game") };
    let mut engine = Engine::with_config(config).map_err(|e| e.to_string())?;
    let failed = setup(&mut engine, &options, headless)?;
    engine.game_loop();
    Ok(!failed.get())
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("net_game_client: {e}");
            ExitCode::FAILURE
        }
    }
}

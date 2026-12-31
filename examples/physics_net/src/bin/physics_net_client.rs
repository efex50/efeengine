//! Client for `physics_net`. Move with WASD/arrows, turn with Q/E, jump with Space, Esc quits.
//!
//! `physics_net_client [--connect 127.0.0.1:7777] [--transport tcp|udp|ws] [--name NAME] [--bot]
//! [--headless] [--seconds S]`

use std::process::ExitCode;

use efeengine_core::prelude::*;
use physics_net::cli::Args;
use physics_net::client::{Options, WINDOW, setup};

fn run() -> Result<bool, String> {
    let mut args = Args::from_env();
    let headless = args.flag("--headless");
    let options = Options {
        transport: args.value("--transport")?.unwrap_or_else(|| "tcp".into()),
        connect: args.value("--connect")?.unwrap_or_else(|| "127.0.0.1:7777".into()),
        name: args.value("--name")?.unwrap_or_default(),
        bot: args.flag("--bot"),
        seconds: args.value("--seconds")?.unwrap_or(0.0),
    };
    args.finish()?;
    let config = EngineConfig { headless, fixed_dt: physics_net::FIXED_DT, size: WINDOW, ..EngineConfig::new("physics net") };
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
            eprintln!("physics_net_client: {e}");
            ExitCode::FAILURE
        }
    }
}

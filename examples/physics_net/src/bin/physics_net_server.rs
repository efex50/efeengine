//! Dedicated headless server for `physics_net`: no window, no GPU.
//!
//! `physics_net_server [--listen 127.0.0.1:7777] [--transport tcp|udp|ws] [--max-players 8] [--seconds S]`

use std::process::ExitCode;

use efeengine_core::prelude::*;
use physics_net::cli::Args;
use physics_net::server::{Kind, Options, say, setup};

fn run() -> Result<(), String> {
    let mut args = Args::from_env();
    let transport: String = args.value("--transport")?.unwrap_or_else(|| "tcp".into());
    let kind = Kind::parse(&transport)?;
    let listen = args.value("--listen")?.unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], 7777)));
    let options =
        Options { kind, listen, max_players: args.value("--max-players")?.unwrap_or(8), seconds: args.value("--seconds")?.unwrap_or(0.0) };
    args.finish()?;
    let mut engine =
        Engine::with_config(EngineConfig { headless: true, fixed_dt: physics_net::FIXED_DT, ..EngineConfig::new("physics_net server") })
            .map_err(|e| e.to_string())?;
    let addr = setup(&mut engine, &options)?;
    say(&format!("listening {addr} {kind}"));
    engine.game_loop();
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("physics_net_server: {e}");
            ExitCode::FAILURE
        }
    }
}

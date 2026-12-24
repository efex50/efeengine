//! The dedicated server: no window, no GPU.
//!
//! `net_game_server [--listen 127.0.0.1:7777] [--transport tcp|udp|ws[=ADDR],...]
//! [--max-players 8] [--coins N] [--seed N] [--seconds S]`

use std::process::ExitCode;

use efeengine_core::prelude::*;
use net_game::cli::Args;
use net_game::server::{Options, endpoints, say, setup};

fn run() -> Result<(), String> {
    let mut args = Args::from_env();
    let transports: String = args.value("--transport")?.unwrap_or_else(|| "tcp".into());
    let listen = args.value("--listen")?.unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], 7777)));
    let options = Options {
        listen: endpoints(&transports, listen)?,
        max_players: args.value("--max-players")?.unwrap_or(8),
        coins: args.value("--coins")?.unwrap_or(0),
        seed: args.value("--seed")?.unwrap_or(0x2545_F491),
        seconds: args.value("--seconds")?.unwrap_or(0.0),
    };
    args.finish()?;
    let mut engine =
        Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("net_game server") }).map_err(|e| e.to_string())?;
    for endpoint in setup(&mut engine, &options)? {
        say(&format!("listening {} {}", endpoint.addr, endpoint.kind));
    }
    engine.game_loop();
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("net_game_server: {e}");
            ExitCode::FAILURE
        }
    }
}

//! Dedicated headless WebSocket server for Adana 1.6 (no window, no SDL3, no GPU).
//!
//! Usage:
//!   adana_1_6_server [--listen 0.0.0.0:27015] [--map dust2|assault]
//!                    [--mode defuse|deathmatch] [--bots 6] [--max-players 16] [--seconds 0]

#[cfg(not(target_family = "wasm"))]
use std::net::SocketAddr;
#[cfg(not(target_family = "wasm"))]
use std::process::ExitCode;

#[cfg(not(target_family = "wasm"))]
use adana_1_6::protocol::{FIXED_DT, MAP_ASSAULT, MAP_DUST2, MODE_DEATHMATCH, MODE_DEFUSE};
#[cfg(not(target_family = "wasm"))]
use adana_1_6::server::{ServerOptions, say, setup_server};
#[cfg(not(target_family = "wasm"))]
use efeengine_core::prelude::*;

#[cfg(not(target_family = "wasm"))]
fn parse_args() -> Result<ServerOptions, String> {
    let mut opts = ServerOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => {
                let s = args.next().ok_or("--listen needs ADDR:PORT")?;
                opts.listen = s.parse::<SocketAddr>().map_err(|e| format!("bad --listen {s:?}: {e}"))?;
            }
            "--map" => {
                let m = args.next().ok_or("--map needs dust2 or assault")?;
                opts.map_id = if m.to_ascii_lowercase().contains("assault") { MAP_ASSAULT } else { MAP_DUST2 };
            }
            "--mode" => {
                let m = args.next().ok_or("--mode needs defuse or deathmatch")?;
                opts.mode = if m.to_ascii_lowercase().contains("death") || m.eq_ignore_ascii_case("dm") {
                    MODE_DEATHMATCH
                } else {
                    MODE_DEFUSE
                };
            }
            "--bots" => {
                let n = args.next().ok_or("--bots needs a number")?;
                opts.bots = n.parse().map_err(|_| format!("invalid --bots {n:?}"))?;
            }
            "--max-players" => {
                let n = args.next().ok_or("--max-players needs a number")?;
                opts.max_players = n.parse().map_err(|_| format!("invalid --max-players {n:?}"))?;
            }
            "--seed" => {
                let n = args.next().ok_or("--seed needs a u32")?;
                opts.seed = n.parse().map_err(|_| format!("invalid --seed {n:?}"))?;
            }
            "--seconds" => {
                let n = args.next().ok_or("--seconds needs a number")?;
                opts.seconds = n.parse().map_err(|_| format!("invalid --seconds {n:?}"))?;
            }
            "--help" | "-h" => {
                println!(
                    "Adana 1.6 Dedicated WebSocket Server\n\
                     Usage: adana_1_6_server [--listen 0.0.0.0:27015] [--map dust2|assault]\n\
                                             [--mode defuse|deathmatch] [--bots 6] [--max-players 16]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(opts)
}

#[cfg(not(target_family = "wasm"))]
fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("adana_1_6_server: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = EngineConfig {
        headless: true,
        fixed_dt: FIXED_DT,
        max_fps: Some(60.0),
        ..EngineConfig::new("Adana 1.6 Server")
    };
    let mut engine = match Engine::with_config(cfg) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("adana_1_6_server: engine init failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let bound = match setup_server(&mut engine, &opts) {
        Ok(addr) => addr,
        Err(e) => {
            eprintln!("adana_1_6_server: {e}");
            return ExitCode::FAILURE;
        }
    };
    let map_name = if opts.map_id == MAP_ASSAULT { "cs_assault" } else { "de_dust2" };
    let mode_name = if opts.mode == MODE_DEATHMATCH { "deathmatch" } else { "defuse" };
    say(&format!("listening ws://{bound} map={map_name} mode={mode_name} bots={}", opts.bots));
    engine.game_loop();
    ExitCode::SUCCESS
}

// Cargo checks this binary on WASM when the default server feature is enabled.
#[cfg(target_family = "wasm")]
fn main() {}

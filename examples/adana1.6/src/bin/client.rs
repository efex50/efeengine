//! Native desktop client for Adana 1.6.
//!
//! Usage:
//!   adana_1_6 [--offline] [--connect ws://HOST:27015] [--name NAME]
//!             [--map dust2|assault] [--mode defuse|deathmatch] [--bots 6]

use std::process::ExitCode;

use adana_1_6::client::{ClientOptions, DEFAULT_WINDOW, setup_client};
use adana_1_6::protocol::{FIXED_DT, MAP_ASSAULT, MAP_DUST2, MODE_DEATHMATCH, MODE_DEFUSE};
use efeengine_core::prelude::*;

fn parse_args() -> Result<ClientOptions, String> {
    let mut opts = ClientOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--offline" => opts.auto_offline = true,
            "--connect" => opts.connect = Some(args.next().ok_or("--connect needs a ws:// URL")?),
            "--name" => opts.name = args.next().ok_or("--name needs a value")?,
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
            "--help" | "-h" => {
                println!(
                    "Adana 1.6 Client\n\
                     Usage: adana_1_6 [--offline] [--connect ws://HOST:27015] [--name NAME]\n\
                                      [--map dust2|assault] [--mode defuse|deathmatch] [--bots 6]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(opts)
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("adana_1_6: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = EngineConfig {
        size: DEFAULT_WINDOW,
        fixed_dt: FIXED_DT,
        max_fps: Some(144.0),
        ..EngineConfig::new("Adana 1.6")
    };
    let mut engine = match Engine::with_config(cfg) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("adana_1_6: engine init failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = setup_client(&mut engine, &opts) {
        eprintln!("adana_1_6: setup failed: {e}");
        return ExitCode::FAILURE;
    }
    engine.game_loop();
    ExitCode::SUCCESS
}

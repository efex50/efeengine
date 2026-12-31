//! The dedicated server: no window, no GPU.
//!
//! Local play:
//! `net_game_server [--listen 127.0.0.1:7777] [--transport tcp|udp|ws[=ADDR],...]
//! [--max-players 8] [--coins N] [--seed N] [--seconds S]`
//!
//! Public admitted mode (encrypted UDP `renet` + admitted WebSocket on one `TransportMux` and
//! shared admission ledger):
//! `net_game_server --public (--key-env NAME | --key-file PATH)
//! [--renet-listen 127.0.0.1:4000] [--public-udp-addr ADDR]... [--ws-listen 127.0.0.1:7777]
//! [--origin ORIGIN]... [--allow-missing-origin] [--room-id 1] [--protocol-id ID]
//! [--token-ttl 30] [--issuer-listen 127.0.0.1:8788] [--issuer-allow-non-loopback]
//! [--max-players 8] [--coins N] [--seed N] [--seconds S]`

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use efeengine_core::prelude::*;
use efeengine_multiplayer::transport::admission::{DEFAULT_LEDGER_CAPACITY, DEFAULT_TOKEN_TTL_SECS};
use net_game::admission::DEFAULT_ROOM_ID;
use net_game::cli::Args;
use net_game::public::{KeySource, PublicConfig, load_server_key};
use net_game::server::{Options, endpoints, say, setup, setup_public};
use net_game_issuer::{DEFAULT_PROTOCOL_ID, PLACEHOLDER_WARNING};

fn parse_u64_hex_or_dec(raw: &str, flag: &str) -> Result<u64, String> {
    match raw.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{flag}: bad hex value {raw:?}")),
        None => raw.parse::<u64>().map_err(|_| format!("{flag}: bad integer value {raw:?}")),
    }
}

fn take_all<T: std::str::FromStr>(args: &mut Args, flag: &str) -> Result<Vec<T>, String> {
    let mut out = Vec::new();
    while let Some(value) = args.value::<T>(flag)? {
        out.push(value);
    }
    Ok(out)
}

fn run() -> Result<(), String> {
    let mut args = Args::from_env();
    if args.flag("--key") {
        return Err("do not pass server keys via --key; use --key-env NAME or --key-file PATH".into());
    }
    let public = args.flag("--public");
    let max_players = args.value("--max-players")?.unwrap_or(8);
    let coins = args.value("--coins")?.unwrap_or(0);
    let seed = args.value("--seed")?.unwrap_or(0x2545_F491);
    let seconds = args.value("--seconds")?.unwrap_or(0.0);

    if !public {
        let transports: String = args.value("--transport")?.unwrap_or_else(|| "tcp".into());
        let listen = args.value("--listen")?.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 7777)));
        let options = Options { listen: endpoints(&transports, listen)?, max_players, coins, seed, seconds };
        args.finish()?;
        let mut engine =
            Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("net_game server") }).map_err(|e| e.to_string())?;
        for endpoint in setup(&mut engine, &options)? {
            say(&format!("listening {} {}", endpoint.addr, endpoint.kind));
        }
        engine.game_loop();
        return Ok(());
    }

    if args.value::<String>("--transport")?.is_some() {
        return Err("--transport cannot be combined with --public (public mode always runs renet + admitted-ws)".into());
    }
    let key_env: Option<String> = args.value("--key-env")?;
    let key_file: Option<PathBuf> = args.value("--key-file")?;
    let key_source = match (key_env, key_file) {
        (Some(name), None) => KeySource::Env(name),
        (None, Some(path)) => KeySource::File(path),
        (Some(_), Some(_)) => return Err("specify only one of --key-env or --key-file".into()),
        (None, None) => return Err("--public requires --key-env NAME or --key-file PATH (never pass keys as CLI arguments)".into()),
    };
    let renet_bind = args.value("--renet-listen")?.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 4000)));
    let ws_bind = args.value("--ws-listen")?.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 7777)));
    let public_udp_addrs: Vec<SocketAddr> = take_all(&mut args, "--public-udp-addr")?;
    let allowed_origins: Vec<String> = take_all(&mut args, "--origin")?;
    let allow_missing_origin = args.flag("--allow-missing-origin");
    let room_id = args.value("--room-id")?.unwrap_or(DEFAULT_ROOM_ID);
    let protocol_id = match args.value::<String>("--protocol-id")? {
        Some(raw) => parse_u64_hex_or_dec(&raw, "--protocol-id")?,
        None => DEFAULT_PROTOCOL_ID,
    };
    let token_ttl_secs = args.value("--token-ttl")?.unwrap_or(DEFAULT_TOKEN_TTL_SECS);
    let issuer_listen: Option<SocketAddr> = args.value("--issuer-listen")?;
    let issuer_allow_non_loopback = args.flag("--issuer-allow-non-loopback");
    args.finish()?;

    let key = load_server_key(&key_source)?;
    let public_cfg = PublicConfig {
        renet_bind,
        public_udp_addrs,
        ws_bind,
        protocol_id,
        room_id,
        allowed_origins,
        allow_missing_origin,
        key,
        issuer_listen,
        issuer_allow_non_loopback,
        token_ttl_secs,
        timeout_seconds: 10,
        ledger_capacity: DEFAULT_LEDGER_CAPACITY,
    };
    let options = Options { listen: Vec::new(), max_players, coins, seed, seconds };
    if public_cfg.issuer_listen.is_some() {
        eprintln!("{PLACEHOLDER_WARNING}");
    } else {
        eprintln!(
            "NOTE: --issuer-listen is unset; browser WS tickets require an in-process issuer or a private ticket-hash control channel."
        );
    }
    let mut engine =
        Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("net_game server") }).map_err(|e| e.to_string())?;
    let bound = setup_public(&mut engine, &options, &public_cfg)?;
    say(&format!("listening {} renet", bound.renet));
    say(&format!("listening {} admitted-ws", bound.ws));
    if let Some(issuer_addr) = bound.issuer {
        say(&format!("listening {issuer_addr} issuer"));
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

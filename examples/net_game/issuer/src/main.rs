//! Standalone loopback development issuer CLI.
//!
//! Run `net_game_issuer --help` for flags. Secrets are read only from an environment variable
//! (never from CLI arguments or URLs) and never logged.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use efeengine_multiplayer::transport::admission::{DEFAULT_TOKEN_TTL_SECS, SharedTicketStore};
use efeengine_multiplayer::transport::renet::ServerKey;
use efeengine_platform::env;
use net_game_issuer::{DEFAULT_BIND, DevIssuer, DevIssuerConfig, PLACEHOLDER_WARNING};

fn parse_hex_key(raw: &str) -> Result<ServerKey, String> {
    let trimmed = raw.trim();
    if trimmed.len() != ServerKey::LEN * 2 {
        return Err("server key env var must contain 64 hex characters (32 bytes)".into());
    }
    let mut bytes = [0u8; ServerKey::LEN];
    let src = trimmed.as_bytes();
    for (i, slot) in bytes.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&src[i * 2..i * 2 + 2]).map_err(|_| "server key env var must be valid hex")?;
        *slot = u8::from_str_radix(pair, 16).map_err(|_| "server key env var must be valid hex")?;
    }
    Ok(ServerKey::from_bytes(bytes))
}

fn usage() {
    eprintln!(
        "Usage: net_game_issuer [OPTIONS]\n\
         \n\
         Options:\n\
           --bind ADDR              Listen address (default: {DEFAULT_BIND}, loopback only)\n\
           --allow-non-loopback     Allow binding outside loopback (lab use only)\n\
           --udp-addr ADDR          Public game UDP address embedded in tokens (repeatable)\n\
           --origin ORIGIN          Allowed browser Origin header (repeatable)\n\
           --refuse-missing-origin  Reject requests with no Origin header\n\
           --protocol-id ID         Netcode protocol id (default: 0x4546454E47414D45)\n\
           --ttl SECS               Credential lifetime in seconds (default: {DEFAULT_TOKEN_TTL_SECS})\n\
           --key-env NAME           Read 64-hex-char ServerKey from env var NAME (ephemeral if unset)\n\
           --help                   Show this help"
    );
}

fn run() -> Result<(), String> {
    let mut args = env::args_os().into_iter().skip(1).map(|a| a.to_string_lossy().into_owned());
    let mut bind: SocketAddr = DEFAULT_BIND.parse().expect("valid default bind");
    let mut allow_non_loopback = false;
    let mut udp_addrs: Vec<SocketAddr> = Vec::new();
    let mut origins: Vec<String> = Vec::new();
    let mut allow_missing_origin = true;
    let mut protocol_id: u64 = 0x4546_454E_4741_4D45;
    let mut ttl_secs: u64 = DEFAULT_TOKEN_TTL_SECS;
    let mut key_env: Option<String> = None;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => {
                usage();
                return Ok(());
            }
            "--allow-non-loopback" => allow_non_loopback = true,
            "--refuse-missing-origin" => allow_missing_origin = false,
            "--bind" => {
                let value = args.next().ok_or("--bind requires an address")?;
                bind = value.parse().map_err(|_| "invalid --bind address")?;
            }
            "--udp-addr" => {
                let value = args.next().ok_or("--udp-addr requires an address")?;
                udp_addrs.push(value.parse().map_err(|_| "invalid --udp-addr address")?);
            }
            "--origin" => {
                let value = args.next().ok_or("--origin requires an origin")?;
                origins.push(value);
            }
            "--protocol-id" => {
                let value = args.next().ok_or("--protocol-id requires a number")?;
                let parsed = match value.strip_prefix("0x") {
                    Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| "invalid --protocol-id hex value")?,
                    None => value.parse::<u64>().map_err(|_| "invalid --protocol-id value")?,
                };
                protocol_id = parsed;
            }
            "--ttl" => {
                let value = args.next().ok_or("--ttl requires seconds")?;
                ttl_secs = value.parse().map_err(|_| "invalid --ttl value")?;
            }
            "--key-env" => {
                key_env = Some(args.next().ok_or("--key-env requires an env var name")?);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if udp_addrs.is_empty() {
        udp_addrs.push("127.0.0.1:4000".parse().expect("valid default udp addr"));
    }
    let private_key = match key_env {
        Some(name) => {
            let raw = env::var(&name)
                .map_err(|_| format!("failed to read environment variable {name}"))?
                .ok_or_else(|| format!("environment variable {name} is not set"))?;
            parse_hex_key(&raw)?
        }
        None => {
            eprintln!("WARNING: --key-env unset; generating an ephemeral development ServerKey.");
            ServerKey::generate().map_err(|e| e.to_string())?
        }
    };

    eprintln!("{PLACEHOLDER_WARNING}");
    let config = DevIssuerConfig {
        bind,
        allow_non_loopback,
        allowed_origins: origins,
        allow_missing_origin,
        protocol_id,
        game_udp_addresses: udp_addrs,
        timeout_seconds: 10,
        token_ttl_secs: ttl_secs,
        private_key,
        ticket_store: SharedTicketStore::default(),
        requests_per_second: 64,
    };
    let issuer = DevIssuer::start(config)?;
    eprintln!("Listening on http://{} (GET /health, POST /issue)", issuer.local_addr());

    let running = Arc::new(AtomicBool::new(true));
    while running.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

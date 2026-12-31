//! Public-mode server configuration, key loading, and mixed `renet` + admitted WebSocket setup.
//!
//! Server keys are loaded strictly from an environment variable or a file, never from command-line
//! arguments, and are redacted from `Debug` output and error messages.

use std::net::SocketAddr;
use std::path::PathBuf;

use efeengine_multiplayer::transport::admission::ws::{AdmittedWebSocketConfig, AdmittedWebSocketServer};
use efeengine_multiplayer::transport::admission::{
    AdmissionPolicy, DEFAULT_LEDGER_CAPACITY, DEFAULT_TOKEN_TTL_SECS, SharedAdmissionLedger, SharedTicketStore, validate_origin,
};
use efeengine_multiplayer::transport::mux::TransportMux;
use efeengine_multiplayer::transport::renet::{RenetAdmission, RenetLimits, RenetServerConfig, RenetServerTransport, ServerKey};
use efeengine_platform::env;
use net_game_issuer::{DEFAULT_PROTOCOL_ID, DevIssuer, DevIssuerConfig, parse_hex_key};

use crate::admission::DEFAULT_ROOM_ID;

/// Where the server reads its 32-byte `renet_netcode` private key (64 hex chars).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Env(String),
    File(PathBuf),
}

fn zero_string(s: &mut String) {
    // SAFETY: writing zero bytes preserves valid UTF-8.
    let bytes = unsafe { s.as_bytes_mut() };
    for b in bytes {
        // SAFETY: `b` points to uniquely owned, initialized memory inside `s`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

/// Load a 32-byte [`ServerKey`] from an environment variable or file without exposing it in errors.
pub fn load_server_key(source: &KeySource) -> Result<ServerKey, String> {
    let (label, mut raw) = match source {
        KeySource::Env(name) => {
            let value = env::var(name)
                .map_err(|_| format!("failed to read environment variable {name}"))?
                .ok_or_else(|| format!("environment variable {name} is not set"))?;
            (format!("environment variable {name}"), value)
        }
        KeySource::File(path) => {
            let value = std::fs::read_to_string(path).map_err(|e| format!("failed to read key file {}: {e}", path.display()))?;
            (format!("key file {}", path.display()), value)
        }
    };
    let parsed = parse_hex_key(&raw);
    zero_string(&mut raw);
    parsed.map_err(|e| format!("{label}: {e}"))
}

/// Explicit configuration for `net_game_server --public`.
///
/// Always binds encrypted UDP (`renet`) and admitted WebSocket (`admitted-ws`) together through
/// one [`TransportMux`], sharing one [`SharedAdmissionLedger`] and enforcing `require_admission`.
#[derive(Clone)]
pub struct PublicConfig {
    /// Local UDP bind address for encrypted `renet`.
    pub renet_bind: SocketAddr,
    /// Externally reachable UDP addresses embedded in tokens; required when `renet_bind` is
    /// unspecified (`0.0.0.0` or `[::]`).
    pub public_udp_addrs: Vec<SocketAddr>,
    /// Local TCP bind address for admitted plain `ws://` (place behind a `wss://` proxy in production).
    pub ws_bind: SocketAddr,
    /// Stable deployment-specific netcode protocol id.
    pub protocol_id: u64,
    /// Room id enforced on both transports via [`AdmissionPolicy::for_room`]. Must be non-zero.
    pub room_id: u64,
    /// Exact allowed browser `Origin` header values (never `*`).
    pub allowed_origins: Vec<String>,
    /// Permit WebSocket and dev-issuer requests without an `Origin` header (for native clients/tests).
    pub allow_missing_origin: bool,
    /// 32-byte server private key (loaded from env or file; redacted in `Debug`).
    pub key: ServerKey,
    /// Optional loopback address for the in-process development issuer sharing `SharedTicketStore`.
    pub issuer_listen: Option<SocketAddr>,
    /// Allow `issuer_listen` to bind outside loopback (isolated lab/container use only).
    pub issuer_allow_non_loopback: bool,
    /// Lifetime of issued connect tokens and browser tickets in seconds.
    pub token_ttl_secs: u64,
    /// Netcode inactivity timeout in seconds.
    pub timeout_seconds: i32,
    /// Capacity of the shared replay ledger and ticket store.
    pub ledger_capacity: usize,
}

impl std::fmt::Debug for PublicConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicConfig")
            .field("renet_bind", &self.renet_bind)
            .field("public_udp_addrs", &self.public_udp_addrs)
            .field("ws_bind", &self.ws_bind)
            .field("protocol_id", &self.protocol_id)
            .field("room_id", &self.room_id)
            .field("allowed_origins", &self.allowed_origins)
            .field("allow_missing_origin", &self.allow_missing_origin)
            .field("key", &self.key)
            .field("issuer_listen", &self.issuer_listen)
            .field("issuer_allow_non_loopback", &self.issuer_allow_non_loopback)
            .field("token_ttl_secs", &self.token_ttl_secs)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("ledger_capacity", &self.ledger_capacity)
            .finish()
    }
}

impl PublicConfig {
    /// Build a fail-closed loopback default with the given server key and allowed browser origins.
    pub fn new(key: ServerKey, allowed_origins: Vec<String>) -> Self {
        Self {
            renet_bind: "127.0.0.1:4000".parse().expect("valid loopback literal"),
            public_udp_addrs: Vec::new(),
            ws_bind: "127.0.0.1:7777".parse().expect("valid loopback literal"),
            protocol_id: DEFAULT_PROTOCOL_ID,
            room_id: DEFAULT_ROOM_ID,
            allowed_origins,
            allow_missing_origin: false,
            key,
            issuer_listen: None,
            issuer_allow_non_loopback: false,
            token_ttl_secs: DEFAULT_TOKEN_TTL_SECS,
            timeout_seconds: 10,
            ledger_capacity: DEFAULT_LEDGER_CAPACITY,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.room_id == 0 {
            return Err("room_id must be non-zero in public mode".into());
        }
        if self.public_udp_addrs.is_empty() && self.renet_bind.ip().is_unspecified() {
            return Err("--public-udp-addr is required when --renet-listen is unspecified (0.0.0.0 or [::])".into());
        }
        if self.public_udp_addrs.len() > 32 {
            return Err("public_udp_addrs must contain at most 32 entries".into());
        }
        if self.allowed_origins.is_empty() && !self.allow_missing_origin {
            return Err("at least one --origin is required unless --allow-missing-origin is set".into());
        }
        for origin in &self.allowed_origins {
            validate_origin(origin).map_err(|e| format!("invalid origin {origin:?}: {e}"))?;
        }
        if self.token_ttl_secs == 0 {
            return Err("token_ttl_secs must be greater than zero".into());
        }
        if self.timeout_seconds <= 0 {
            return Err("timeout_seconds must be greater than zero".into());
        }
        if self.ledger_capacity == 0 {
            return Err("ledger_capacity must be greater than zero".into());
        }
        if let Some(addr) = self.issuer_listen
            && !addr.ip().is_loopback()
            && !self.issuer_allow_non_loopback
        {
            return Err("refusing non-loopback --issuer-listen without --issuer-allow-non-loopback (placeholder login)".into());
        }
        Ok(())
    }
}

/// Actual bound addresses of the public server listeners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicBound {
    pub renet: SocketAddr,
    pub ws: SocketAddr,
    pub issuer: Option<SocketAddr>,
}

/// Bind `renet` + admitted WebSocket on one shared ledger and ticket store, plus an optional
/// in-process development issuer.
pub(crate) fn build_public_transport(
    config: &PublicConfig,
    max_clients: usize,
) -> Result<(TransportMux, PublicBound, Option<DevIssuer>), String> {
    config.validate()?;
    let ledger = SharedAdmissionLedger::new(config.ledger_capacity);
    let tickets = SharedTicketStore::new(config.ledger_capacity);
    let policy = AdmissionPolicy::for_room(config.room_id);

    let renet_cfg = RenetServerConfig {
        bind: config.renet_bind,
        public_addresses: config.public_udp_addrs.clone(),
        protocol_id: config.protocol_id,
        max_clients: max_clients.max(1),
        private_key: config.key.clone(),
        limits: RenetLimits::default(),
    };
    let renet = RenetServerTransport::bind_with_admission(renet_cfg, RenetAdmission { ledger: ledger.clone(), policy })
        .map_err(|e| format!("cannot listen on {} (renet): {e}", config.renet_bind))?;
    let bound_renet = renet.local_addr();

    let mut ws_cfg = AdmittedWebSocketConfig::new(config.allowed_origins.clone());
    ws_cfg.allow_missing_origin = config.allow_missing_origin;
    ws_cfg.max_admitted = max_clients.max(1);
    ws_cfg.policy = policy;
    let ws = AdmittedWebSocketServer::bind(config.ws_bind, ws_cfg, tickets.clone(), Some(ledger))
        .map_err(|e| format!("cannot listen on {} (admitted-ws): {e}", config.ws_bind))?;
    let bound_ws = ws.local_addr().map_err(|e| format!("cannot read admitted-ws address: {e}"))?;

    let issuer = match config.issuer_listen {
        Some(bind) => {
            let game_udp_addresses = if config.public_udp_addrs.is_empty() { vec![bound_renet] } else { config.public_udp_addrs.clone() };
            let issuer_cfg = DevIssuerConfig {
                bind,
                allow_non_loopback: config.issuer_allow_non_loopback,
                allowed_origins: config.allowed_origins.clone(),
                allow_missing_origin: config.allow_missing_origin,
                protocol_id: config.protocol_id,
                game_udp_addresses,
                timeout_seconds: config.timeout_seconds,
                token_ttl_secs: config.token_ttl_secs,
                private_key: config.key.clone(),
                ticket_store: tickets,
                requests_per_second: 64,
            };
            Some(DevIssuer::start(issuer_cfg).map_err(|e| format!("cannot start embedded issuer on {bind}: {e}"))?)
        }
        None => None,
    };

    let mut mux = TransportMux::new();
    mux.add(Box::new(renet));
    mux.add(Box::new(ws));
    let bound = PublicBound { renet: bound_renet, ws: bound_ws, issuer: issuer.as_ref().map(DevIssuer::local_addr) };
    Ok((mux, bound, issuer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_config_validation_and_redaction() {
        let key = ServerKey::from_bytes([0xCD; ServerKey::LEN]);
        let cfg = PublicConfig::new(key.clone(), vec!["https://game.example".into()]);
        assert!(cfg.validate().is_ok());
        assert!(!format!("{cfg:?}").contains("cdcd"));

        let mut bad = cfg.clone();
        bad.room_id = 0;
        assert!(bad.validate().is_err());

        let mut bad = cfg.clone();
        bad.renet_bind = "0.0.0.0:4000".parse().unwrap();
        assert!(bad.validate().is_err());
        bad.public_udp_addrs.push("198.51.100.1:4000".parse().unwrap());
        assert!(bad.validate().is_ok());

        let mut bad = cfg.clone();
        bad.allowed_origins.clear();
        assert!(bad.validate().is_err());
        bad.allow_missing_origin = true;
        assert!(bad.validate().is_ok());

        let mut bad = cfg.clone();
        bad.allowed_origins = vec!["*".into()];
        assert!(bad.validate().is_err());

        let mut bad = cfg;
        bad.issuer_listen = Some("0.0.0.0:8788".parse().unwrap());
        assert!(bad.validate().is_err());
        bad.issuer_allow_non_loopback = true;
        assert!(bad.validate().is_ok());
    }

    #[test]
    fn load_server_key_from_file_and_redact_errors() {
        let dir = std::env::temp_dir().join(format!("net_game_key_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let good_path = dir.join("good.key");
        let bad_path = dir.join("bad.key");
        let hex = "ab".repeat(ServerKey::LEN);
        std::fs::write(&good_path, format!("{hex}\n")).unwrap();
        let secret_bad = "zz".repeat(ServerKey::LEN);
        std::fs::write(&bad_path, &secret_bad).unwrap();

        let key = load_server_key(&KeySource::File(good_path.clone())).unwrap();
        assert_eq!(key.as_bytes(), &[0xAB; ServerKey::LEN]);

        let err = load_server_key(&KeySource::File(bad_path.clone())).unwrap_err();
        assert!(!err.contains(&secret_bad), "error leaked key contents: {err}");

        let _ = std::fs::remove_file(&good_path);
        let _ = std::fs::remove_file(&bad_path);
        let _ = std::fs::remove_dir(&dir);
    }
}

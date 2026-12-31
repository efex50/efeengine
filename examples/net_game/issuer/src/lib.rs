//! Development credential issuer for `examples/net_game`.
//!
//! **Placeholder login warning:** this server accepts any non-empty ASCII account name and maps it
//! to a deterministic numeric id without verifying a password, session cookie or OAuth token. It
//! binds to loopback only by default and must never be exposed directly to the public Internet.
//!
//! Uses `tiny_http`, `serde_json` and `base64` because all three are already present in the
//! workspace `Cargo.lock` (see `xtask/Cargo.toml`), avoiding new HTTP dependencies.

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use efeengine_multiplayer::transport::admission::issuer::issue_admission;
use efeengine_multiplayer::transport::admission::issuer::issue_browser_ticket_shared;
use efeengine_multiplayer::transport::admission::{DEFAULT_TOKEN_TTL_SECS, SharedTicketStore, current_unix_secs, validate_origin};
use efeengine_multiplayer::transport::renet::{IssuerConfig, ServerKey, issue_connect_token};
use efeengine_platform::thread;
use efeengine_platform::time::{Instant, unix_millis};
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Maximum JSON request body accepted on `POST /issue`.
pub const MAX_BODY_BYTES: usize = 4096;
/// Default loopback bind address for the development issuer CLI.
pub const DEFAULT_BIND: &str = "127.0.0.1:8788";
/// Default deployment-specific netcode protocol id shared between the dev issuer and `net_game_server`.
pub const DEFAULT_PROTOCOL_ID: u64 = 0x4546_454E_4741_4D45;
/// Warning printed at startup so operators cannot miss the placeholder login.
pub const PLACEHOLDER_WARNING: &str =
    "WARNING: DEVELOPMENT ISSUER ONLY - login is a placeholder (accepts any account name without authentication). Do not expose publicly.";

/// Parse a 64-character hexadecimal string into a 32-byte [`ServerKey`].
///
/// Error messages never include the input value.
pub fn parse_hex_key(raw: &str) -> Result<ServerKey, String> {
    let trimmed = raw.trim();
    if trimmed.len() != ServerKey::LEN * 2 {
        return Err("server key must contain 64 hex characters (32 bytes)".into());
    }
    let mut bytes = [0u8; ServerKey::LEN];
    let src = trimmed.as_bytes();
    for (i, slot) in bytes.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&src[i * 2..i * 2 + 2]).map_err(|_| "server key must be valid hex")?;
        *slot = u8::from_str_radix(pair, 16).map_err(|_| "server key must be valid hex")?;
    }
    let key = ServerKey::from_bytes(bytes);
    for b in &mut bytes {
        // SAFETY: `b` points to uniquely owned, initialized memory in `bytes`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    Ok(key)
}

const RECV_TIMEOUT: Duration = Duration::from_millis(50);

/// Configuration for [`DevIssuer`]. `Debug` redacts the server private key.
#[derive(Clone)]
pub struct DevIssuerConfig {
    /// Address to listen on. Non-loopback addresses are rejected unless `allow_non_loopback` is set.
    pub bind: SocketAddr,
    /// Explicit override permitting non-loopback binds (for isolated container/LAN labs only).
    pub allow_non_loopback: bool,
    /// Exact `Origin` allowlist for browser requests and CORS headers (never `*`).
    pub allowed_origins: Vec<String>,
    /// Whether requests without an `Origin` header are accepted (native clients and CLI tests).
    pub allow_missing_origin: bool,
    /// Stable deployment-specific netcode protocol id (separate from EFEN protocol version).
    pub protocol_id: u64,
    /// Externally reachable UDP addresses embedded in issued `renet` connect tokens.
    pub game_udp_addresses: Vec<SocketAddr>,
    /// Netcode inactivity timeout in seconds.
    pub timeout_seconds: i32,
    /// Lifetime of issued tokens and browser tickets in seconds (default: 30).
    pub token_ttl_secs: u64,
    /// Server private key used to sign `renet` connect tokens (never exported).
    pub private_key: ServerKey,
    /// Hashed store where minted browser ticket digests are registered.
    pub ticket_store: SharedTicketStore,
    /// Maximum `POST /issue` requests served per second (burst capped at 1 second).
    pub requests_per_second: u32,
}

impl std::fmt::Debug for DevIssuerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevIssuerConfig")
            .field("bind", &self.bind)
            .field("allow_non_loopback", &self.allow_non_loopback)
            .field("allowed_origins", &self.allowed_origins)
            .field("allow_missing_origin", &self.allow_missing_origin)
            .field("protocol_id", &self.protocol_id)
            .field("game_udp_addresses", &self.game_udp_addresses)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("token_ttl_secs", &self.token_ttl_secs)
            .field("private_key", &self.private_key)
            .field("requests_per_second", &self.requests_per_second)
            .finish_non_exhaustive()
    }
}

impl DevIssuerConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.bind.ip().is_loopback() && !self.allow_non_loopback {
            return Err("refusing non-loopback bind without allow_non_loopback (development issuer uses placeholder login)".into());
        }
        if self.token_ttl_secs == 0 {
            return Err("token_ttl_secs must be greater than zero".into());
        }
        if self.timeout_seconds <= 0 {
            return Err("timeout_seconds must be greater than zero".into());
        }
        if self.requests_per_second == 0 {
            return Err("requests_per_second must be greater than zero".into());
        }
        if self.game_udp_addresses.is_empty() || self.game_udp_addresses.len() > 32 {
            return Err("game_udp_addresses must contain 1..=32 entries".into());
        }
        if self.allowed_origins.is_empty() && !self.allow_missing_origin {
            return Err("allowed_origins must not be empty when missing origin is refused".into());
        }
        for origin in &self.allowed_origins {
            validate_origin(origin).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn loopback_default(private_key: ServerKey, game_udp_addr: SocketAddr, allowed_origins: Vec<String>) -> Self {
        Self {
            bind: DEFAULT_BIND.parse().expect("valid loopback literal"),
            allow_non_loopback: false,
            allowed_origins,
            allow_missing_origin: true,
            protocol_id: DEFAULT_PROTOCOL_ID,
            game_udp_addresses: vec![game_udp_addr],
            timeout_seconds: 10,
            token_ttl_secs: DEFAULT_TOKEN_TTL_SECS,
            private_key,
            ticket_store: SharedTicketStore::default(),
            requests_per_second: 64,
        }
    }
}

/// Running development issuer HTTP server. Shuts down cleanly on [`shutdown`](Self::shutdown) or drop.
pub struct DevIssuer {
    addr: SocketAddr,
    ticket_store: SharedTicketStore,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl DevIssuer {
    /// Validate `config`, bind the HTTP listener and start serving on a dedicated thread.
    pub fn start(config: DevIssuerConfig) -> Result<Self, String> {
        config.validate()?;
        let server = Server::http(config.bind).map_err(|e| format!("cannot bind issuer on {}: {e}", config.bind))?;
        let addr = server.server_addr().to_ip().ok_or_else(|| "issuer did not bind a TCP address".to_owned())?;
        let ticket_store = config.ticket_store.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let issuer_cfg = IssuerConfig {
            protocol_id: config.protocol_id,
            server_addresses: config.game_udp_addresses.clone(),
            timeout_seconds: config.timeout_seconds,
            token_ttl_secs: config.token_ttl_secs,
            private_key: config.private_key.clone(),
        };
        let mut state = ServerState { config, issuer_cfg, tokens: 0.0, refilled: Instant::now() };
        state.tokens = f64::from(state.config.requests_per_second);
        let worker = thread::spawn_named("net-game-dev-issuer", move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match server.recv_timeout(RECV_TIMEOUT) {
                    Ok(Some(req)) => state.handle(req),
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("dev issuer recv error: {e}");
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
        Ok(Self { addr, ticket_store, stop, worker: Some(worker) })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn ticket_store(&self) -> &SharedTicketStore {
        &self.ticket_store
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for DevIssuer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ServerState {
    config: DevIssuerConfig,
    issuer_cfg: IssuerConfig,
    tokens: f64,
    refilled: Instant,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum CredentialKind {
    Renet,
    Ws,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueRequest {
    account: String,
    #[serde(default)]
    room_id: u64,
    kind: CredentialKind,
}

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
}

#[derive(Serialize)]
struct HealthBody {
    status: &'static str,
    mode: &'static str,
}

#[derive(Serialize)]
struct IssueResponse {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_b64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket_b64: Option<String>,
    account_id: u64,
    room_id: u64,
    expires_at: u64,
}

/// Placeholder mapping from account name to a non-zero numeric id (NOT authentication).
fn placeholder_account_id(account: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in account.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash.max(1)
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("validated ASCII header")
}

fn base_headers(allowed_origin: Option<&str>) -> Vec<Header> {
    let mut out = vec![header("Cache-Control", "no-store"), header("Pragma", "no-cache"), header("X-Content-Type-Options", "nosniff")];
    if let Some(origin) = allowed_origin {
        out.push(header("Access-Control-Allow-Origin", origin));
        out.push(header("Vary", "Origin"));
    }
    out
}

fn send_json<T: Serialize>(req: Request, status: u16, body: &T, allowed_origin: Option<&str>) {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{\"error\":\"serialization failed\"}".to_vec());
    let mut resp = Response::from_data(bytes).with_status_code(StatusCode(status));
    resp.add_header(header("Content-Type", "application/json"));
    for h in base_headers(allowed_origin) {
        resp.add_header(h);
    }
    let _ = req.respond(resp);
}

fn send_error(req: Request, status: u16, error: &'static str, allowed_origin: Option<&str>) {
    send_json(req, status, &ErrorBody { error }, allowed_origin);
}

fn is_json_content_type(req: &Request) -> bool {
    let mut found = req.headers().iter().filter(|h| h.field.equiv("Content-Type"));
    let Some(first) = found.next() else { return false };
    if found.next().is_some() {
        return false;
    }
    let value = first.value.as_str();
    let media = value.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("application/json")
}

impl ServerState {
    fn check_origin(&self, req: &Request) -> Result<Option<String>, ()> {
        let mut origins = req.headers().iter().filter(|h| h.field.equiv("Origin"));
        let origin = match (origins.next(), origins.next()) {
            (None, _) => {
                return if self.config.allow_missing_origin { Ok(None) } else { Err(()) };
            }
            (Some(_), Some(_)) => return Err(()),
            (Some(h), None) => h.value.as_str(),
        };
        if self.config.allowed_origins.iter().any(|allowed| allowed == origin) { Ok(Some(origin.to_owned())) } else { Err(()) }
    }

    fn take_rate_token(&mut self) -> bool {
        let rate = f64::from(self.config.requests_per_second);
        let now = Instant::now();
        self.tokens = (self.tokens + now.saturating_duration_since(self.refilled).as_secs_f64() * rate).min(rate);
        self.refilled = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    fn handle(&mut self, mut req: Request) {
        let raw_url = req.url().to_owned();
        let method = req.method().clone();
        if raw_url == "/health" && method == Method::Get {
            return send_json(req, 200, &HealthBody { status: "ok", mode: "dev-placeholder-login" }, None);
        }
        let path = raw_url.split(['?', '#']).next().unwrap_or(&raw_url);
        if path != "/issue" {
            return send_error(req, 404, "not found", None);
        }
        // Reject query strings and fragments so credentials are never accepted in URLs.
        if raw_url.contains('?') || raw_url.contains('#') {
            return send_error(req, 400, "query strings and fragments are not allowed", None);
        }
        let Ok(allowed_origin) = self.check_origin(&req) else {
            return send_error(req, 403, "origin not allowed", None);
        };
        if method == Method::Options {
            let mut resp = Response::empty(StatusCode(204));
            for h in base_headers(allowed_origin.as_deref()) {
                resp.add_header(h);
            }
            resp.add_header(header("Access-Control-Allow-Methods", "POST, OPTIONS"));
            resp.add_header(header("Access-Control-Allow-Headers", "Content-Type"));
            let _ = req.respond(resp);
            return;
        }
        if method != Method::Post {
            return send_error(req, 405, "method not allowed", allowed_origin.as_deref());
        }
        if !self.take_rate_token() {
            return send_error(req, 429, "rate limit exceeded", allowed_origin.as_deref());
        }
        if !is_json_content_type(&req) {
            return send_error(req, 415, "content-type must be application/json", allowed_origin.as_deref());
        }
        let mut buf = Vec::with_capacity(256);
        if req.as_reader().take((MAX_BODY_BYTES + 1) as u64).read_to_end(&mut buf).is_err() {
            return send_error(req, 400, "failed to read request body", allowed_origin.as_deref());
        }
        if buf.len() > MAX_BODY_BYTES {
            return send_error(req, 413, "request body too large", allowed_origin.as_deref());
        }
        let parsed: IssueRequest = match serde_json::from_slice(&buf) {
            Ok(p) => p,
            Err(_) => return send_error(req, 400, "invalid JSON request", allowed_origin.as_deref()),
        };
        if parsed.account.is_empty() || parsed.account.len() > 64 || !parsed.account.bytes().all(|b| b.is_ascii_graphic()) {
            return send_error(req, 400, "account must be 1..=64 printable ASCII characters", allowed_origin.as_deref());
        }
        let account_id = placeholder_account_id(&parsed.account);
        let Ok(now_secs) = current_unix_secs() else {
            return send_error(req, 500, "platform clock unavailable", allowed_origin.as_deref());
        };
        match parsed.kind {
            CredentialKind::Renet => {
                let Ok(admission) = issue_admission(account_id, parsed.room_id, self.config.token_ttl_secs, now_secs) else {
                    return send_error(req, 500, "failed to issue admission", allowed_origin.as_deref());
                };
                let now = unix_millis().map_or(Duration::from_secs(now_secs), Duration::from_millis);
                let Ok(issued) = issue_connect_token(&self.issuer_cfg, &admission, now) else {
                    return send_error(req, 500, "failed to issue connect token", allowed_origin.as_deref());
                };
                let token_b64 = STANDARD.encode(issued.token.as_bytes());
                let body = IssueResponse {
                    kind: "renet",
                    token_b64: Some(token_b64),
                    ticket_b64: None,
                    account_id,
                    room_id: parsed.room_id,
                    expires_at: issued.expires_at,
                };
                send_json(req, 200, &body, allowed_origin.as_deref());
            }
            CredentialKind::Ws => {
                let Ok(issued) = issue_browser_ticket_shared(
                    &self.config.ticket_store,
                    account_id,
                    parsed.room_id,
                    self.config.token_ttl_secs,
                    now_secs,
                ) else {
                    return send_error(req, 500, "failed to issue browser ticket", allowed_origin.as_deref());
                };
                let ticket_b64 = STANDARD.encode(issued.ticket.as_bytes());
                let body = IssueResponse {
                    kind: "ws",
                    token_b64: None,
                    ticket_b64: Some(ticket_b64),
                    account_id,
                    room_id: parsed.room_id,
                    expires_at: issued.expires_at,
                };
                send_json(req, 200, &body, allowed_origin.as_deref());
            }
        }
    }
}

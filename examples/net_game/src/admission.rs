//! Shared admission credential acquisition and transport wrappers for `net_game`.
//!
//! Uses no external HTTP client crate because the workspace has none (`tiny_http` is server-only
//! and `efeengine-platform` offers WebSocket plus [`Request`], not HTTP):
//! - Native clients issue a bounded `http://` `POST /issue` over `std::net::TcpStream` on a worker
//!   thread so the frame loop never blocks.
//! - Browser clients issue `POST /issue` via `window.fetch` (`web-sys` + `wasm-bindgen-futures`).
//!
//! Both paths complete the same [`efeengine_platform::Request<IssuedCredential>`], redact secrets
//! from `Debug` and errors, reject credentials in URLs/queries, and zero temporary buffers.

#[cfg(feature = "client")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "client")]
use std::sync::{Arc, Mutex};
#[cfg(any(feature = "client", not(target_family = "wasm")))]
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use efeengine_multiplayer::transport::admission::{TICKET_LEN, TicketBytes};
#[cfg(not(target_arch = "wasm32"))]
use efeengine_multiplayer::transport::renet::ConnectTokenBytes;
use efeengine_platform::{Error, ErrorKind, Request};
use serde::{Deserialize, Serialize};

/// Default room id enforced in public mode and requested from the issuer.
pub const DEFAULT_ROOM_ID: u64 = 1;
/// Hard cap on issuer HTTP response bytes.
const MAX_RESPONSE_BYTES: usize = 8192;
/// Network timeout for native issuer HTTP requests.
#[cfg(not(target_family = "wasm"))]
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Query/fragment keys forbidden in WebSocket and issuer URLs.
const FORBIDDEN_QUERY_KEYS: &[&str] = &["ticket=", "token=", "key=", "secret=", "auth=", "authorization="];

/// Credential kind requested from the development issuer's `POST /issue` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    Ws,
    #[cfg(not(target_arch = "wasm32"))]
    Renet,
}

impl CredentialKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ws => "ws",
            #[cfg(not(target_arch = "wasm32"))]
            Self::Renet => "renet",
        }
    }
}

/// Credential returned by `POST /issue`. `Debug` output is redacted.
pub enum IssuedCredential {
    Ws(TicketBytes),
    #[cfg(not(target_arch = "wasm32"))]
    Renet(ConnectTokenBytes),
}

impl std::fmt::Debug for IssuedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ws(_) => f.write_str("IssuedCredential::Ws([REDACTED])"),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Renet(_) => f.write_str("IssuedCredential::Renet([REDACTED])"),
        }
    }
}

/// Readable failure from fetching a credential or completing transport admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionFailure {
    pub message: String,
    /// `true` for transient network/timeout errors that may retry automatically after a delay;
    /// `false` for explicit ticket/token/origin refusals that wait for the user to retry.
    pub auto_retry: bool,
}

#[derive(Serialize)]
struct IssueRequest<'a> {
    account: &'a str,
    room_id: u64,
    kind: &'static str,
}

#[derive(Deserialize)]
struct IssueResponse {
    kind: String,
    #[serde(default)]
    token_b64: Option<String>,
    #[serde(default)]
    ticket_b64: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

fn zero_bytes(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: `b` points to uniquely owned, initialized memory inside `bytes`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

fn zero_string(s: &mut String) {
    // SAFETY: writing zero bytes preserves valid UTF-8.
    let bytes = unsafe { s.as_bytes_mut() };
    zero_bytes(bytes);
    s.clear();
}

/// Returns `true` if `query` carries a credential-like parameter key.
pub fn has_query_secret(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    FORBIDDEN_QUERY_KEYS.iter().any(|k| lower.contains(k))
}

/// Keep printable ASCII characters for the issuer's placeholder account field, falling back to
/// `"player"` when the player has not chosen a name.
pub fn sanitize_account(name: &str) -> String {
    let clean: String = name.bytes().filter(|b| b.is_ascii_graphic()).take(64).map(char::from).collect();
    if clean.is_empty() { "player".into() } else { clean }
}

/// Validate and normalize an issuer URL to its `POST /issue` endpoint.
///
/// Rejects userinfo (`@`), query strings (`?`), fragments (`#`), whitespace and control bytes.
pub fn normalize_issue_url(base: &str) -> Result<String, String> {
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return Err("issuer URL must not be empty".into());
    }
    if trimmed.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) {
        return Err("issuer URL must not contain whitespace or control characters".into());
    }
    let (scheme, rest) = if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else {
        return Err("issuer URL must start with http:// or https://".into());
    };
    if rest.contains('?') || rest.contains('#') {
        return Err("issuer URL must not contain query strings or fragments".into());
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("issuer URL must include a host".into());
    }
    if authority.contains('@') {
        return Err("issuer URL must not contain userinfo credentials".into());
    }
    let path = if path.is_empty() || path == "/" { "/issue" } else { path };
    Ok(format!("{scheme}://{authority}{path}"))
}

fn sanitize_error_text(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(120).collect::<String>().trim().to_owned()
}

fn parse_issue_response(status: u16, body: &str, expected: CredentialKind) -> Result<IssuedCredential, (ErrorKind, String)> {
    if status != 200 {
        let detail = serde_json::from_str::<ErrorBody>(body).ok().map(|b| sanitize_error_text(&b.error)).filter(|s| !s.is_empty());
        let message = match detail {
            Some(d) => format!("Ticket server refused request ({status}): {d}"),
            None => format!("Ticket server refused request ({status})"),
        };
        let kind = match status {
            400 | 401 | 403 | 404 | 405 | 413 | 415 | 429 => ErrorKind::PermissionDenied,
            _ => ErrorKind::Io,
        };
        return Err((kind, message));
    }
    let mut parsed: IssueResponse =
        serde_json::from_str(body).map_err(|_| (ErrorKind::InvalidData, "Ticket server returned an invalid response".to_owned()))?;
    if parsed.kind != expected.as_str() {
        if let Some(s) = parsed.token_b64.as_mut() {
            zero_string(s);
        }
        if let Some(s) = parsed.ticket_b64.as_mut() {
            zero_string(s);
        }
        return Err((ErrorKind::InvalidData, "Ticket server returned the wrong credential kind".into()));
    }
    match expected {
        CredentialKind::Ws => {
            let Some(mut b64) = parsed.ticket_b64.take() else {
                return Err((ErrorKind::InvalidData, "Ticket server response is missing ticket_b64".into()));
            };
            let decoded = STANDARD.decode(b64.as_bytes());
            zero_string(&mut b64);
            let mut raw = decoded.map_err(|_| (ErrorKind::InvalidData, "Ticket server returned invalid ticket encoding".into()))?;
            if raw.len() != TICKET_LEN || raw.iter().all(|&b| b == 0) {
                zero_bytes(&mut raw);
                return Err((ErrorKind::InvalidData, "Ticket server returned a malformed ticket".into()));
            }
            let mut bytes = [0u8; TICKET_LEN];
            bytes.copy_from_slice(&raw);
            zero_bytes(&mut raw);
            Ok(IssuedCredential::Ws(TicketBytes::from_bytes(bytes)))
        }
        #[cfg(not(target_arch = "wasm32"))]
        CredentialKind::Renet => {
            let Some(mut b64) = parsed.token_b64.take() else {
                return Err((ErrorKind::InvalidData, "Ticket server response is missing token_b64".into()));
            };
            let decoded = STANDARD.decode(b64.as_bytes());
            zero_string(&mut b64);
            let mut raw = decoded.map_err(|_| (ErrorKind::InvalidData, "Ticket server returned invalid token encoding".into()))?;
            match ConnectTokenBytes::from_bytes(raw.clone()) {
                Ok(token) => {
                    zero_bytes(&mut raw);
                    Ok(IssuedCredential::Renet(token))
                }
                Err(_) => {
                    zero_bytes(&mut raw);
                    Err((ErrorKind::InvalidData, "Ticket server returned a malformed connect token".into()))
                }
            }
        }
    }
}

/// Format an [`efeengine_platform::Error`] returned by [`fetch_credential`] for players.
pub fn fetch_error_failure(err: &Error) -> AdmissionFailure {
    let auto_retry = matches!(err.kind, ErrorKind::Disconnected | ErrorKind::TimedOut | ErrorKind::Io);
    AdmissionFailure { message: err.message.clone(), auto_retry }
}

/// Start an asynchronous HTTP `POST /issue` request for a fresh credential.
///
/// Always fetches a new credential; never caches or logs credential bytes.
pub fn fetch_credential(issuer_url: &str, account: &str, room_id: u64, kind: CredentialKind) -> Request<IssuedCredential> {
    let normalized = match normalize_issue_url(issuer_url) {
        Ok(url) => url,
        Err(msg) => return Request::ready(Err(Error::new(ErrorKind::InvalidData, "issuer", msg))),
    };
    let clean_account = sanitize_account(account);
    let body = match serde_json::to_string(&IssueRequest { account: &clean_account, room_id, kind: kind.as_str() }) {
        Ok(s) => s,
        Err(_) => return Request::ready(Err(Error::new(ErrorKind::InvalidData, "issuer", "failed to encode ticket request"))),
    };
    let (completer, request) = Request::pending();
    start_fetch(normalized, body, kind, completer);
    request
}

#[cfg(not(target_family = "wasm"))]
fn parse_http_authority_and_path(url: &str) -> Result<(String, String, u16, String), Error> {
    if url.starts_with("https://") {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "issuer",
            "HTTPS issuer URLs require a TLS client; the built-in dev HTTP client only supports http://",
        ));
    }
    let rest =
        url.strip_prefix("http://").ok_or_else(|| Error::new(ErrorKind::InvalidData, "issuer", "issuer URL must start with http://"))?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/issue"),
    };
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return Err(Error::new(ErrorKind::InvalidData, "issuer", "invalid IPv6 host in issuer URL"));
        };
        let port = if tail.is_empty() {
            80
        } else if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "invalid port in issuer URL"))?
        } else {
            return Err(Error::new(ErrorKind::InvalidData, "issuer", "invalid authority in issuer URL"));
        };
        (ipv6.to_owned(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "invalid port in issuer URL"))?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), 80)
    };
    if host.is_empty() {
        return Err(Error::new(ErrorKind::InvalidData, "issuer", "issuer URL must include a host"));
    }
    Ok((authority.to_owned(), host, port, path.to_owned()))
}

#[cfg(not(target_family = "wasm"))]
fn parse_http_response(raw: &[u8]) -> Result<(u16, &[u8]), Error> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "issuer", "Ticket server returned a malformed HTTP response"))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "Ticket server returned non-UTF-8 headers"))?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line =
        lines.next().ok_or_else(|| Error::new(ErrorKind::InvalidData, "issuer", "Ticket server returned an empty response"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "issuer", "Ticket server returned an invalid HTTP status line"))?;
    let mut content_length: Option<usize> = None;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else { continue };
        let val = val.trim();
        if name.eq_ignore_ascii_case("Transfer-Encoding") && val.to_ascii_lowercase().contains("chunked") {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "issuer",
                "Ticket server sent chunked transfer encoding, which the dev HTTP client does not support",
            ));
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            let parsed = val
                .parse::<usize>()
                .map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "Ticket server sent an invalid Content-Length"))?;
            content_length = Some(parsed);
        }
    }
    let slice = match content_length {
        Some(len) if body.len() >= len => &body[..len],
        Some(_) => {
            return Err(Error::new(ErrorKind::Disconnected, "issuer", "Ticket server closed the connection before finishing its response"));
        }
        None => body,
    };
    Ok((status, slice))
}

#[cfg(not(target_family = "wasm"))]
fn http_post_issue(url: &str, json_body: &str, kind: CredentialKind) -> Result<IssuedCredential, Error> {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};

    let (authority, host, port, path) = parse_http_authority_and_path(url)?;
    let addrs: Vec<_> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|_| Error::new(ErrorKind::Disconnected, "issuer", format!("Cannot resolve ticket server {authority}")))?
        .collect();
    if addrs.is_empty() {
        return Err(Error::new(ErrorKind::Disconnected, "issuer", format!("Cannot resolve ticket server {authority}")));
    }
    let mut stream = None;
    for addr in addrs {
        if let Ok(s) = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT) {
            stream = Some(s);
            break;
        }
    }
    let Some(mut stream) = stream else {
        return Err(Error::new(ErrorKind::Disconnected, "issuer", format!("Cannot reach ticket server at {url}")));
    };
    let _ = stream.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_TIMEOUT));
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
        json_body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|_| Error::new(ErrorKind::Disconnected, "issuer", format!("Cannot send request to ticket server at {url}")))?;
    let mut raw = Vec::with_capacity(512);
    stream.take((MAX_RESPONSE_BYTES + 1) as u64).read_to_end(&mut raw).map_err(|e| Error::io("issuer", e))?;
    if raw.len() > MAX_RESPONSE_BYTES {
        zero_bytes(&mut raw);
        return Err(Error::new(ErrorKind::TooLarge, "issuer", "Ticket server response exceeded size limit"));
    }
    let result = match parse_http_response(&raw) {
        Ok((status, body_bytes)) => {
            if (300..400).contains(&status) {
                Err(Error::new(ErrorKind::PermissionDenied, "issuer", "Ticket server redirected the request, which is not allowed"))
            } else {
                match std::str::from_utf8(body_bytes) {
                    Ok(body_str) => parse_issue_response(status, body_str, kind).map_err(|(k, m)| Error::new(k, "issuer", m)),
                    Err(_) => Err(Error::new(ErrorKind::InvalidData, "issuer", "Ticket server returned non-UTF-8 body")),
                }
            }
        }
        Err(e) => Err(e),
    };
    zero_bytes(&mut raw);
    result
}

#[cfg(not(target_family = "wasm"))]
fn start_fetch(url: String, body: String, kind: CredentialKind, completer: efeengine_platform::Completer<IssuedCredential>) {
    let spawned = efeengine_platform::thread::spawn_named("net-game-issuer-fetch", move || {
        let result = http_post_issue(&url, &body, kind);
        completer.complete(result);
    });
    if let Err(e) = spawned {
        efeengine_core::prelude::global_warn(&format!("net_game: failed to start ticket fetch thread: {e}"));
    }
}

#[cfg(target_family = "wasm")]
fn start_fetch(url: String, body: String, kind: CredentialKind, completer: efeengine_platform::Completer<IssuedCredential>) {
    use efeengine_core::prelude::wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::{JsFuture, spawn_local};

    spawn_local(async move {
        let result = fetch_wasm(&url, &body, kind).await;
        completer.complete(result);
    });

    async fn fetch_wasm(url: &str, body: &str, kind: CredentialKind) -> Result<IssuedCredential, Error> {
        let window = web_sys::window().ok_or_else(|| Error::new(ErrorKind::Unsupported, "issuer", "Browser window is unavailable"))?;
        let headers = web_sys::Headers::new().map_err(|_| Error::new(ErrorKind::Io, "issuer", "Cannot build HTTP request headers"))?;
        headers
            .set("Content-Type", "application/json")
            .map_err(|_| Error::new(ErrorKind::Io, "issuer", "Cannot set Content-Type header"))?;
        let init = web_sys::RequestInit::new();
        init.set_method("POST");
        init.set_headers(&headers);
        init.set_mode(web_sys::RequestMode::Cors);
        init.set_cache(web_sys::RequestCache::NoStore);
        init.set_body(&JsValue::from_str(body));
        let request = web_sys::Request::new_with_str_and_init(url, &init)
            .map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "Invalid ticket server request"))?;
        let resp_val = JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|_| Error::new(ErrorKind::Disconnected, "issuer", format!("Cannot reach ticket server at {url}")))?;
        let response: web_sys::Response =
            resp_val.dyn_into().map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "Unexpected ticket server response object"))?;
        let status = response.status();
        let text_promise =
            response.text().map_err(|_| Error::new(ErrorKind::InvalidData, "issuer", "Cannot read ticket server response"))?;
        let text_val = JsFuture::from(text_promise)
            .await
            .map_err(|_| Error::new(ErrorKind::Disconnected, "issuer", "Ticket server response was interrupted"))?;
        let mut text = text_val.as_string().unwrap_or_default();
        if text.len() > MAX_RESPONSE_BYTES {
            zero_string(&mut text);
            return Err(Error::new(ErrorKind::TooLarge, "issuer", "Ticket server response exceeded size limit"));
        }
        let parsed = parse_issue_response(status, &text, kind).map_err(|(k, m)| Error::new(k, "issuer", m));
        zero_string(&mut text);
        parsed
    }
}

#[cfg(feature = "client")]
mod client_wrappers {
    use super::*;
    use efeengine_multiplayer::transport::admission::ws::AdmittedWebSocketClient;
    use efeengine_multiplayer::transport::admission::{PeerIdentity, WsAdmissionReason};
    #[cfg(not(target_arch = "wasm32"))]
    use efeengine_multiplayer::transport::renet::{RenetClientTransport, RenetDisconnectReason};
    use efeengine_multiplayer::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};

    /// Placeholder transport held by `ClientSession` while fetching a fresh credential over HTTP.
    pub(crate) struct WaitingTransport {
        failed: Arc<AtomicBool>,
        notified: bool,
    }

    impl WaitingTransport {
        pub(crate) fn new(failed: Arc<AtomicBool>) -> Self {
            Self { failed, notified: false }
        }
    }

    impl Transport for WaitingTransport {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            if !self.notified && self.failed.load(Ordering::Relaxed) {
                self.notified = true;
                return Ok(Some(TransportEvent::Disconnected(PeerId(0))));
            }
            Ok(None)
        }

        fn send(&mut self, _peer: PeerId, _channel: Channel, _data: Arc<[u8]>) -> Result<(), TransportError> {
            Err(TransportError::NotConnected)
        }

        fn disconnect(&mut self, _peer: PeerId) -> Result<(), TransportError> {
            self.notified = true;
            Ok(())
        }

        fn flush(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
    }

    /// Extracts a readable admission refusal reason from an admitted client transport.
    pub(crate) trait FailureSource {
        fn admission_failure(&self) -> Option<AdmissionFailure>;
    }

    impl FailureSource for AdmittedWebSocketClient {
        fn admission_failure(&self) -> Option<AdmissionFailure> {
            let reason = self.rejection_reason()?;
            let auto_retry = matches!(reason, WsAdmissionReason::ServerBusy | WsAdmissionReason::TimedOut);
            Some(AdmissionFailure { message: format!("Admission refused: {reason}"), auto_retry })
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    impl FailureSource for RenetClientTransport {
        fn admission_failure(&self) -> Option<AdmissionFailure> {
            match self.disconnect_reason()? {
                RenetDisconnectReason::TokenExpired => {
                    Some(AdmissionFailure { message: "Connect token expired".into(), auto_retry: false })
                }
                RenetDisconnectReason::Denied => {
                    Some(AdmissionFailure { message: "The server refused the connection token".into(), auto_retry: false })
                }
                RenetDisconnectReason::HandshakeTimedOut | RenetDisconnectReason::TimedOut | RenetDisconnectReason::RemoteClose => None,
                RenetDisconnectReason::LocalClose => None,
                RenetDisconnectReason::ChannelMemoryExhausted => {
                    Some(AdmissionFailure { message: "Connection buffer exhausted".into(), auto_retry: true })
                }
                RenetDisconnectReason::MessageTooLarge => Some(AdmissionFailure { message: "Message too large".into(), auto_retry: false }),
                RenetDisconnectReason::ProtocolError => Some(AdmissionFailure { message: "Protocol error".into(), auto_retry: false }),
                RenetDisconnectReason::Transport => None,
            }
        }
    }

    /// Forwards every [`Transport`] call while capturing admission refusal details on disconnect.
    pub(crate) struct ObservedTransport<T> {
        inner: T,
        slot: Arc<Mutex<Option<AdmissionFailure>>>,
    }

    impl<T> ObservedTransport<T> {
        pub(crate) fn new(inner: T, slot: Arc<Mutex<Option<AdmissionFailure>>>) -> Self {
            Self { inner, slot }
        }

        fn capture(&self)
        where
            T: FailureSource,
        {
            if let Some(failure) = self.inner.admission_failure() {
                *self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
            }
        }
    }

    impl<T: Transport + FailureSource> Transport for ObservedTransport<T> {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            let result = self.inner.poll();
            if matches!(result, Ok(Some(TransportEvent::Disconnected(_))) | Err(_)) {
                self.capture();
            }
            result
        }

        fn send(&mut self, peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
            self.inner.send(peer, channel, data)
        }

        fn disconnect(&mut self, peer: PeerId) -> Result<(), TransportError> {
            self.inner.disconnect(peer)
        }

        fn flush(&mut self) -> Result<(), TransportError> {
            self.inner.flush()
        }

        fn max_packet_len(&self) -> usize {
            self.inner.max_packet_len()
        }

        fn framing(&self, peer: PeerId) -> Framing {
            self.inner.framing(peer)
        }

        fn begin_tick(&mut self, elapsed: Duration) -> Result<(), TransportError> {
            self.inner.begin_tick(elapsed)
        }

        fn peer_identity(&self, peer: PeerId) -> Option<PeerIdentity> {
            self.inner.peer_identity(peer)
        }
    }
}

#[cfg(feature = "client")]
pub(crate) use client_wrappers::{ObservedTransport, WaitingTransport};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_issue_url_accepts_clean_http_and_rejects_secrets() {
        assert_eq!(normalize_issue_url("http://127.0.0.1:8788").unwrap(), "http://127.0.0.1:8788/issue");
        assert_eq!(normalize_issue_url("http://127.0.0.1:8788/").unwrap(), "http://127.0.0.1:8788/issue");
        assert_eq!(normalize_issue_url("https://auth.example/api/issue").unwrap(), "https://auth.example/api/issue");
        assert_eq!(normalize_issue_url("http://[::1]:8788").unwrap(), "http://[::1]:8788/issue");
        for bad in [
            "",
            "ws://127.0.0.1:8788",
            "http://user:pass@127.0.0.1:8788",
            "http://127.0.0.1:8788/issue?ticket=abc",
            "http://127.0.0.1:8788/issue#frag",
            "http://127.0.0.1:8788/\nissue",
            "http:///issue",
        ] {
            assert!(normalize_issue_url(bad).is_err(), "expected {bad:?} to fail");
        }
        assert!(has_query_secret("?server=ws://x&ticket=123"));
        assert!(has_query_secret("?TOKEN=abc"));
        assert!(!has_query_secret("?server=ws://x&issuer=http://y&room=1&name=alice"));
    }

    #[test]
    fn sanitize_account_keeps_printable_ascii_and_falls_back() {
        assert_eq!(sanitize_account("alice"), "alice");
        assert_eq!(sanitize_account("a b\tc!"), "abc!");
        assert_eq!(sanitize_account(""), "player");
        assert_eq!(sanitize_account("   \n\t"), "player");
        assert_eq!(sanitize_account(&"x".repeat(80)).len(), 64);
    }

    #[test]
    fn parse_issue_response_handles_success_refusal_and_redacts_debug() {
        let ticket_b64 = STANDARD.encode([0x42u8; TICKET_LEN]);
        let body = format!(r#"{{"kind":"ws","ticket_b64":"{ticket_b64}","account_id":1,"room_id":1,"expires_at":999}}"#);
        let cred = parse_issue_response(200, &body, CredentialKind::Ws).unwrap();
        assert!(!format!("{cred:?}").contains("4242"));
        assert!(!format!("{cred:?}").contains(&ticket_b64));

        // Wrong kind or all-zero ticket rejected.
        let zero_b64 = STANDARD.encode([0u8; TICKET_LEN]);
        let zero_body = format!(r#"{{"kind":"ws","ticket_b64":"{zero_b64}"}}"#);
        assert!(parse_issue_response(200, &zero_body, CredentialKind::Ws).is_err());
        assert!(parse_issue_response(200, &body, CredentialKind::Renet).is_err());

        // Refusals are PermissionDenied (no tight auto-retry loop).
        let (kind, msg) = parse_issue_response(403, r#"{"error":"origin not allowed"}"#, CredentialKind::Ws).unwrap_err();
        assert_eq!(kind, ErrorKind::PermissionDenied);
        assert_eq!(msg, "Ticket server refused request (403): origin not allowed");
        assert!(!fetch_error_failure(&Error::new(kind, "issuer", msg)).auto_retry);

        // Server errors allow delayed auto-retry.
        let (kind, _) = parse_issue_response(503, r#"{"error":"busy"}"#, CredentialKind::Ws).unwrap_err();
        assert_eq!(kind, ErrorKind::Io);
        assert!(fetch_error_failure(&Error::new(kind, "issuer", "busy")).auto_retry);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn native_http_parser_and_https_refusal() {
        let err = parse_http_authority_and_path("https://auth.example/issue").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        let (auth, host, port, path) = parse_http_authority_and_path("http://[::1]:8788/issue").unwrap();
        assert_eq!((auth.as_str(), host.as_str(), port, path.as_str()), ("[::1]:8788", "::1", 8788, "/issue"));
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}extra";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!((status, body), (200, b"{}".as_slice()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(chunked).unwrap_err().kind, ErrorKind::Unsupported);
        let truncated = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}";
        assert_eq!(parse_http_response(truncated).unwrap_err().kind, ErrorKind::Disconnected);
    }
}

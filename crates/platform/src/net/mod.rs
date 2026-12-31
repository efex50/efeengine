//! Nonblocking sockets. An operation that cannot proceed returns
//! [`WouldBlock`](crate::ErrorKind::WouldBlock); connecting returns a [`Request`].
//! The browser only has the WebSocket client; the rest is `Unsupported` there.

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(target_family = "wasm")]
mod web;
#[cfg(all(feature = "websocket", not(target_family = "wasm")))]
mod websocket;

use std::{net::SocketAddr, time::Duration};

#[cfg(not(target_family = "wasm"))]
pub use native::{bind_owned_udp, tcp_connect, tcp_listen, udp_bind};
#[cfg(target_family = "wasm")]
pub use web::{tcp_connect, tcp_listen, udp_bind};
#[cfg(all(feature = "websocket", not(target_family = "wasm")))]
pub use websocket::{WsListener, ws_listen};

use crate::{Bytes, Request, Result};

pub trait Datagram: Send + Sync {
    fn local_addr(&self) -> Result<SocketAddr>;
    fn send_to(&self, data: &[u8], peer: SocketAddr) -> Result<usize>;
    /// A datagram longer than `buf` is truncated.
    fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr)>;
}

/// A TCP connection. `Read`/`Write` report `std::io::ErrorKind::WouldBlock`; a read of 0 is the end.
pub trait Stream: std::io::Read + std::io::Write + Send {
    fn peer_addr(&self) -> Result<SocketAddr>;
    fn close(&mut self) -> Result<()>;
}

pub trait Listener: Send {
    fn accept(&mut self) -> Result<Box<dyn Stream>>;
    fn local_addr(&self) -> Result<SocketAddr>;
}

/// A message connection. Messages are binary; received text frames arrive as their UTF-8 bytes
/// unless [`WsConfig::binary_only`] is set.
/// Keep calling [`recv`](WebSocket::recv): natively it also answers pings and pushes out queued data.
pub trait WebSocket: Send {
    /// Queues a message. `WouldBlock` when too much is already waiting to be sent.
    fn send(&mut self, data: Bytes) -> Result<()>;
    /// The next message, `WouldBlock` if there is none yet, `Disconnected` after the end.
    fn recv(&mut self) -> Result<Bytes>;
    /// Payload bytes accepted by `send` that have not left yet (approximate).
    fn buffered_bytes(&self) -> usize;
    fn close(&mut self) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct WsConfig {
    /// Largest message accepted from the peer.
    pub max_message: usize,
    /// `send` returns `WouldBlock` beyond this many queued bytes.
    pub max_buffered: usize,
    /// Limit for connecting and for the handshake (native).
    pub timeout: Duration,
    /// Server only: accepted `Origin` headers; `None` accepts any.
    pub allowed_origins: Option<Vec<String>>,
    /// Server only: accept requests that carry no `Origin` header (non-browser clients).
    /// Defaults to `true` so existing non-browser callers keep working; browser admission endpoints
    /// should set this to `false`.
    pub allow_missing_origin: bool,
    /// A received text frame is `InvalidData` and ends the connection.
    pub binary_only: bool,
    /// Extra root CA certificates (DER or PEM encoded) trusted in addition to Mozilla's roots
    /// (`webpki-roots`) for native `wss://` connections. Ignored on `ws://` and in the browser.
    /// Certificate and host name verification always stay enabled.
    pub extra_root_certs: Vec<Vec<u8>>,
}

impl Default for WsConfig {
    fn default() -> Self {
        Self {
            max_message: 16 << 20,
            max_buffered: 8 << 20,
            timeout: Duration::from_secs(10),
            allowed_origins: None,
            allow_missing_origin: true,
            binary_only: false,
            extra_root_certs: Vec::new(),
        }
    }
}

/// Connects to a `ws://` or `wss://` URL. Natively needs the `websocket` feature (and
/// `websocket-tls` for `wss://`). In the browser both schemes are always available.
pub fn ws_connect(url: &str) -> Result<Request<Box<dyn WebSocket>>> {
    ws_connect_with(url, WsConfig::default())
}

pub fn ws_connect_with(url: &str, config: WsConfig) -> Result<Request<Box<dyn WebSocket>>> {
    #[cfg(all(feature = "websocket", not(target_family = "wasm")))]
    return websocket::connect(url, config);
    #[cfg(target_family = "wasm")]
    return web::connect(url, config);
    #[cfg(not(any(feature = "websocket", target_family = "wasm")))]
    {
        let _ = (url, config);
        Err(crate::Error::new(crate::ErrorKind::Unsupported, "net.ws_connect", "built without the `websocket` feature"))
    }
}

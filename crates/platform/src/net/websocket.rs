//! Native WebSocket over `tungstenite` (`ws://` client and server; `wss://` client with `websocket-tls`).

#[cfg(feature = "websocket-tls")]
mod tls;

use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};

use tungstenite::{
    Error as WsError, HandshakeError, Message, ServerHandshake,
    handshake::{
        MidHandshake,
        server::{Callback, ErrorResponse, Request as HttpRequest, Response},
    },
    protocol::WebSocketConfig,
};

use super::{WebSocket, WsConfig};
use crate::{Bytes, Error, ErrorKind, Request, Result, thread, time::Instant};

/// Handshakes a server keeps in flight; further connections are dropped.
const MAX_PENDING: usize = 64;

fn protocol_config(config: &WsConfig) -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(config.max_message))
        .max_frame_size(Some(config.max_message))
        // Write out at once; `max_buffered` is enforced here.
        .write_buffer_size(0)
}

/// Plain TCP stream (counting bytes accepted by the kernel because tungstenite does not report
/// partial flushes) or a TLS client stream (`websocket-tls`).
enum Conn {
    Plain {
        stream: TcpStream,
        written: u64,
    },
    #[cfg(feature = "websocket-tls")]
    Tls(Box<tls::TlsStream>),
}

impl Conn {
    fn plain(stream: TcpStream) -> Self {
        Self::Plain { stream, written: 0 }
    }

    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain { stream, .. } => stream,
            #[cfg(feature = "websocket-tls")]
            Self::Tls(tls) => tls.tcp(),
        }
    }
}

impl io::Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain { stream, .. } => stream.read(buf),
            #[cfg(feature = "websocket-tls")]
            Self::Tls(tls) => tls.read(buf),
        }
    }
}

impl io::Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain { stream, written } => {
                let n = stream.write(buf)?;
                *written += n as u64;
                Ok(n)
            }
            #[cfg(feature = "websocket-tls")]
            Self::Tls(tls) => tls.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain { stream, .. } => stream.flush(),
            #[cfg(feature = "websocket-tls")]
            Self::Tls(tls) => tls.flush(),
        }
    }
}

/// The frame header of a message of `len` bytes, plus the mask a client adds.
fn overhead(len: usize, client: bool) -> usize {
    let header = match len {
        0..126 => 2,
        126..=0xffff => 4,
        _ => 10,
    };
    header + if client { 4 } else { 0 }
}

struct Socket {
    ws: tungstenite::WebSocket<Conn>,
    client: bool,
    max_buffered: usize,
    /// Plain: frame bytes queued and not yet written when `Conn::Plain::written` was `counted`.
    /// TLS: cached ciphertext bytes waiting in `TlsStream`.
    pending: usize,
    counted: u64,
    closed: bool,
    binary_only: bool,
}

fn would_block(e: &WsError) -> bool {
    matches!(e, WsError::Io(e) if e.kind() == io::ErrorKind::WouldBlock)
}

fn failed(operation: &'static str, e: WsError) -> Error {
    let kind = match &e {
        e if would_block(e) => ErrorKind::WouldBlock,
        WsError::Io(e) if e.kind() == io::ErrorKind::TimedOut => ErrorKind::TimedOut,
        WsError::Io(e) if e.kind() == io::ErrorKind::InvalidData => ErrorKind::InvalidData,
        WsError::Capacity(_) => ErrorKind::TooLarge,
        WsError::Protocol(_) | WsError::Utf8(_) => ErrorKind::InvalidData,
        _ => ErrorKind::Disconnected,
    };
    Error::new(kind, operation, e.to_string())
}

fn handshake_failed(operation: &'static str, e: WsError) -> Error {
    match &e {
        WsError::Io(io_err) if matches!(io_err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
            Error::new(ErrorKind::TimedOut, operation, "handshake timed out")
        }
        _ => failed(operation, e),
    }
}

impl Socket {
    fn boxed(ws: tungstenite::WebSocket<Conn>, client: bool, config: &WsConfig) -> Box<dyn WebSocket> {
        let counted = match ws.get_ref() {
            Conn::Plain { written, .. } => *written,
            #[cfg(feature = "websocket-tls")]
            Conn::Tls(_) => 0,
        };
        let WsConfig { max_buffered, binary_only, .. } = *config;
        Box::new(Socket { ws, client, max_buffered, pending: 0, counted, closed: false, binary_only })
    }

    /// Takes what has been written since off the queue. Control frames the library adds are counted
    /// as written too on plain sockets, which underestimates the queue by a few bytes.
    fn settle(&mut self) {
        self.pending = self.queued();
        match self.ws.get_ref() {
            Conn::Plain { written, .. } => self.counted = *written,
            #[cfg(feature = "websocket-tls")]
            Conn::Tls(_) => {}
        }
    }

    fn queued(&self) -> usize {
        match self.ws.get_ref() {
            Conn::Plain { written, .. } => {
                let delta = written - self.counted;
                self.pending.saturating_sub(usize::try_from(delta).unwrap_or(usize::MAX))
            }
            #[cfg(feature = "websocket-tls")]
            Conn::Tls(tls) => tls.buffered_bytes(),
        }
    }

    fn flush(&mut self) -> Result<()> {
        match self.ws.flush() {
            Ok(()) => self.pending = 0,
            Err(e) if would_block(&e) => {}
            Err(e) => return Err(failed("net.ws_send", e)),
        }
        self.settle();
        Ok(())
    }
}

impl WebSocket for Socket {
    fn send(&mut self, data: Bytes) -> Result<()> {
        const OP: &str = "net.ws_send";
        if self.closed {
            return Err(Error::new(ErrorKind::Disconnected, OP, "closed"));
        }
        // An empty queue takes any message, so one larger than the limit can still be sent.
        self.settle();
        if self.pending > 0 && self.pending + data.len() > self.max_buffered {
            self.flush()?;
            if self.pending > 0 {
                return Err(Error::new(ErrorKind::WouldBlock, OP, "send buffer is full"));
            }
        }
        // Before the write, which already writes out what it can on plain sockets.
        if matches!(self.ws.get_ref(), Conn::Plain { .. }) {
            self.pending += data.len() + overhead(data.len(), self.client);
        }
        match self.ws.write(Message::Binary(data.to_vec().into())) {
            Ok(()) => {}
            // The message is queued, only writing it out has to wait.
            Err(e) if would_block(&e) => {}
            Err(e) => return Err(failed(OP, e)),
        }
        self.flush()
    }

    fn recv(&mut self) -> Result<Bytes> {
        const OP: &str = "net.ws_recv";
        if !self.closed {
            // Errors show up in `read` below.
            let _ = self.flush();
        }
        loop {
            match self.ws.read() {
                Ok(Message::Binary(data)) => return Ok(data.as_ref().into()),
                Ok(Message::Text(_)) if self.binary_only => {
                    self.closed = true;
                    return Err(Error::new(ErrorKind::InvalidData, OP, "text message"));
                }
                Ok(Message::Text(text)) => return Ok(text.as_bytes().into()),
                // Pings are answered by the library; a close frame is followed by ConnectionClosed.
                Ok(_) => {}
                Err(e) => {
                    let e = failed(OP, e);
                    if e.kind != ErrorKind::WouldBlock {
                        self.closed = true;
                    }
                    return Err(e);
                }
            }
        }
    }

    fn buffered_bytes(&self) -> usize {
        self.queued()
    }

    fn close(&mut self) -> Result<()> {
        if !self.closed {
            self.closed = true;
            match self.ws.close(None).and_then(|()| self.ws.flush()) {
                Ok(()) | Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => {}
                Err(e) if would_block(&e) => {}
                Err(e) => return Err(failed("net.ws_close", e)),
            }
            #[cfg(feature = "websocket-tls")]
            if let Conn::Tls(tls) = self.ws.get_mut() {
                tls.send_close_notify();
            }
        }
        Ok(())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = WebSocket::close(self);
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.checked_duration_since(Instant::now())?;
    (!left.is_zero()).then_some(left)
}

fn set_timeouts(stream: &TcpStream, timeout: Option<Duration>) -> Result<()> {
    let io_err = |e| Error::io("net.ws_connect", e);
    stream.set_read_timeout(timeout).map_err(io_err)?;
    stream.set_write_timeout(timeout).map_err(io_err)
}

fn parse_url(url: &str) -> Result<(bool, String, u16)> {
    const OP: &str = "net.ws_connect";
    let invalid = |message: String| Error::new(ErrorKind::InvalidData, OP, message);
    let uri: tungstenite::http::Uri = url.parse().map_err(|e| invalid(format!("{url}: {e}")))?;
    let use_tls = match uri.scheme_str() {
        Some(s) if s.eq_ignore_ascii_case("ws") => false,
        Some(s) if s.eq_ignore_ascii_case("wss") => true,
        Some(other) => {
            return Err(Error::new(ErrorKind::Unsupported, OP, format!("{url}: unsupported scheme {other:?}; expected ws:// or wss://")));
        }
        None => return Err(invalid(format!("{url}: missing URL scheme"))),
    };
    if use_tls && !cfg!(feature = "websocket-tls") {
        return Err(Error::new(ErrorKind::Unsupported, OP, format!("{url}: wss:// requires building with the `websocket-tls` feature")));
    }
    let host = uri.host().ok_or_else(|| invalid(format!("{url}: no host")))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(invalid(format!("{url}: empty host")));
    }
    let port = uri.port_u16().unwrap_or(if use_tls { 443 } else { 80 });
    Ok((use_tls, host.to_owned(), port))
}

fn connect_blocking(url: &str, use_tls: bool, host: &str, port: u16, config: &WsConfig) -> Result<Box<dyn WebSocket>> {
    const OP: &str = "net.ws_connect";
    if config.timeout.is_zero() {
        return Err(Error::new(ErrorKind::TimedOut, OP, "connection timed out"));
    }
    let deadline = Instant::now() + config.timeout;
    let addresses = (host, port).to_socket_addrs().map_err(|e| Error::io(OP, e))?;

    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    let stream = addresses.into_iter().find_map(|a| {
        let Some(left) = remaining(deadline) else {
            last = io::Error::new(io::ErrorKind::TimedOut, "connection timed out");
            return None;
        };
        TcpStream::connect_timeout(&a, left).map_err(|e| last = e).ok()
    });
    let stream = stream.ok_or_else(|| Error::io(OP, last))?;
    let io_err = |e| Error::io(OP, e);
    stream.set_nodelay(true).map_err(io_err)?;
    let left = remaining(deadline).ok_or_else(|| Error::new(ErrorKind::TimedOut, OP, "handshake timed out"))?;
    set_timeouts(&stream, Some(left))?;

    let conn = if use_tls {
        #[cfg(feature = "websocket-tls")]
        {
            let mut tls_stream = tls::TlsStream::new(stream, host, &config.extra_root_certs, url)?;
            tls_stream.handshake(deadline)?;
            Conn::Tls(Box::new(tls_stream))
        }
        #[cfg(not(feature = "websocket-tls"))]
        {
            let _ = stream;
            return Err(Error::new(
                ErrorKind::Unsupported,
                OP,
                format!("{url}: wss:// requires building with the `websocket-tls` feature"),
            ));
        }
    } else {
        Conn::plain(stream)
    };

    let left = remaining(deadline).ok_or_else(|| Error::new(ErrorKind::TimedOut, OP, "handshake timed out"))?;
    set_timeouts(conn.tcp(), Some(left))?;
    let (ws, _) = tungstenite::client::client_with_config(url, conn, Some(protocol_config(config))).map_err(|e| match e {
        HandshakeError::Failure(e) => handshake_failed(OP, e),
        HandshakeError::Interrupted(_) => Error::new(ErrorKind::TimedOut, OP, "handshake timed out"),
    })?;
    let tcp = ws.get_ref().tcp();
    tcp.set_nonblocking(true).map_err(io_err)?;
    let _ = set_timeouts(tcp, None);
    Ok(Socket::boxed(ws, true, config))
}

pub(super) fn connect(url: &str, config: WsConfig) -> Result<Request<Box<dyn WebSocket>>> {
    let (use_tls, host, port) = parse_url(url)?;
    let url = url.to_owned();
    let (done, request) = Request::pending();
    thread::spawn_named("efe-ws-connect", move || done.complete(connect_blocking(&url, use_tls, &host, port, &config)))?;
    Ok(request)
}

#[derive(Clone)]
struct CheckOrigin {
    allowed: Option<Arc<[String]>>,
    allow_missing: bool,
}

impl CheckOrigin {
    fn forbidden() -> ErrorResponse {
        let mut refused = ErrorResponse::new(Some("origin not allowed".into()));
        *refused.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
        refused
    }
}

impl Callback for CheckOrigin {
    fn on_request(self, request: &HttpRequest, response: Response) -> std::result::Result<Response, ErrorResponse> {
        let mut origins = request.headers().get_all("Origin").iter();
        let origin = match (origins.next(), origins.next()) {
            (None, _) => {
                return if self.allow_missing { Ok(response) } else { Err(Self::forbidden()) };
            }
            (Some(_), Some(_)) => return Err(Self::forbidden()),
            (Some(origin), None) => origin,
        };
        let Some(allowed) = &self.allowed else { return Ok(response) };
        if origin.to_str().is_ok_and(|o| allowed.iter().any(|a| a == o)) {
            return Ok(response);
        }
        Err(Self::forbidden())
    }
}

type Handshake = MidHandshake<ServerHandshake<Conn, CheckOrigin>>;

/// A native WebSocket server (plain `ws://`).
pub struct WsListener {
    listener: TcpListener,
    config: WsConfig,
    origins: CheckOrigin,
    pending: Vec<(Instant, Handshake)>,
}

pub fn ws_listen(addr: SocketAddr, config: WsConfig) -> Result<WsListener> {
    let err = |e| Error::io("net.ws_listen", e);
    let listener = TcpListener::bind(addr).map_err(err)?;
    listener.set_nonblocking(true).map_err(err)?;
    let origins = CheckOrigin { allowed: config.allowed_origins.clone().map(Into::into), allow_missing: config.allow_missing_origin };
    Ok(WsListener { listener, config, origins, pending: Vec::new() })
}

impl WsListener {
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.listener.local_addr().map_err(|e| Error::io("net.local_addr", e))
    }

    /// The next client that completed its handshake, or `WouldBlock`. Call it regularly: handshakes
    /// advance here.
    pub fn accept(&mut self) -> Result<Box<dyn WebSocket>> {
        const OP: &str = "net.ws_accept";
        let mut ready = None;
        while ready.is_none() {
            let stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(Error::io(OP, e)),
            };
            if self.pending.len() >= MAX_PENDING || stream.set_nonblocking(true).and_then(|()| stream.set_nodelay(true)).is_err() {
                continue;
            }
            let started =
                tungstenite::accept_hdr_with_config(Conn::plain(stream), self.origins.clone(), Some(protocol_config(&self.config)));
            ready = self.settle(Instant::now(), started);
        }
        if ready.is_none() {
            let mut waiting = std::mem::take(&mut self.pending).into_iter();
            for (since, handshake) in waiting.by_ref() {
                if since.elapsed() <= self.config.timeout.max(Duration::from_millis(1)) {
                    ready = self.settle(since, handshake.handshake());
                }
                if ready.is_some() {
                    break;
                }
            }
            self.pending.extend(waiting);
        }
        ready.ok_or_else(|| Error::new(ErrorKind::WouldBlock, OP, "no client yet"))
    }

    fn settle(
        &mut self,
        since: Instant,
        result: std::result::Result<tungstenite::WebSocket<Conn>, HandshakeError<ServerHandshake<Conn, CheckOrigin>>>,
    ) -> Option<Box<dyn WebSocket>> {
        match result {
            Ok(ws) => return Some(Socket::boxed(ws, false, &self.config)),
            Err(HandshakeError::Interrupted(handshake)) => self.pending.push((since, handshake)),
            Err(HandshakeError::Failure(e)) => log::debug!("websocket handshake refused: {e}"),
        }
        None
    }
}

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "websocket-tls"))]
mod tls_tests;

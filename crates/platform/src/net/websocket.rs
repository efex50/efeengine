//! Native WebSocket (no TLS) over `tungstenite`.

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

/// Counts the bytes the kernel took: tungstenite does not tell how much of its queue a flush that
/// would block has written.
struct Counted {
    stream: TcpStream,
    written: u64,
}

impl io::Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl io::Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.stream.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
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
    ws: tungstenite::WebSocket<Counted>,
    client: bool,
    max_buffered: usize,
    /// Frame bytes queued and not yet written when `Counted::written` was `counted`.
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
        WsError::Capacity(_) => ErrorKind::TooLarge,
        WsError::Protocol(_) | WsError::Utf8(_) => ErrorKind::InvalidData,
        _ => ErrorKind::Disconnected,
    };
    Error::new(kind, operation, e.to_string())
}

impl Socket {
    fn boxed(ws: tungstenite::WebSocket<Counted>, client: bool, config: &WsConfig) -> Box<dyn WebSocket> {
        let counted = ws.get_ref().written;
        let WsConfig { max_buffered, binary_only, .. } = *config;
        Box::new(Socket { ws, client, max_buffered, pending: 0, counted, closed: false, binary_only })
    }

    /// Takes what has been written since off the queue. Control frames the library adds are counted
    /// as written too, which underestimates the queue by a few bytes.
    fn settle(&mut self) {
        self.pending = self.queued();
        self.counted = self.ws.get_ref().written;
    }

    fn queued(&self) -> usize {
        let written = self.ws.get_ref().written - self.counted;
        self.pending.saturating_sub(usize::try_from(written).unwrap_or(usize::MAX))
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
        // Before the write, which already writes out what it can.
        self.pending += data.len() + overhead(data.len(), self.client);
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
        }
        Ok(())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = WebSocket::close(self);
    }
}

fn connect_blocking(url: &str, config: &WsConfig) -> Result<Box<dyn WebSocket>> {
    const OP: &str = "net.ws_connect";
    let invalid = |message: String| Error::new(ErrorKind::InvalidData, OP, message);
    let uri: tungstenite::http::Uri = url.parse().map_err(|e| invalid(format!("{url}: {e}")))?;
    let host = uri.host().ok_or_else(|| invalid(format!("{url}: no host")))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addresses = (host, uri.port_u16().unwrap_or(80)).to_socket_addrs().map_err(|e| Error::io(OP, e))?;

    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    let stream = addresses.into_iter().find_map(|a| TcpStream::connect_timeout(&a, config.timeout).map_err(|e| last = e).ok());
    let stream = stream.ok_or_else(|| Error::io(OP, last))?;
    let io = |e| Error::io(OP, e);
    stream.set_nodelay(true).map_err(io)?;
    stream.set_read_timeout(Some(config.timeout)).map_err(io)?;
    stream.set_write_timeout(Some(config.timeout)).map_err(io)?;
    let stream = Counted { stream, written: 0 };
    let (ws, _) = tungstenite::client::client_with_config(url, stream, Some(protocol_config(config))).map_err(|e| match e {
        HandshakeError::Failure(e) => failed(OP, e),
        HandshakeError::Interrupted(_) => Error::new(ErrorKind::TimedOut, OP, "handshake timed out"),
    })?;
    ws.get_ref().stream.set_nonblocking(true).map_err(io)?;
    Ok(Socket::boxed(ws, true, config))
}

pub(super) fn connect(url: &str, config: WsConfig) -> Result<Request<Box<dyn WebSocket>>> {
    if !url.starts_with("ws://") {
        return Err(Error::new(ErrorKind::Unsupported, "net.ws_connect", format!("{url}: only ws:// is supported natively")));
    }
    let url = url.to_owned();
    let (done, request) = Request::pending();
    thread::spawn_named("efe-ws-connect", move || done.complete(connect_blocking(&url, &config)))?;
    Ok(request)
}

#[derive(Clone)]
struct CheckOrigin(Option<Arc<[String]>>);

impl Callback for CheckOrigin {
    fn on_request(self, request: &HttpRequest, response: Response) -> std::result::Result<Response, ErrorResponse> {
        let (Some(allowed), Some(origin)) = (&self.0, request.headers().get("Origin")) else { return Ok(response) };
        if origin.to_str().is_ok_and(|o| allowed.iter().any(|a| a == o)) {
            return Ok(response);
        }
        let mut refused = ErrorResponse::new(Some("origin not allowed".into()));
        *refused.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
        Err(refused)
    }
}

type Handshake = MidHandshake<ServerHandshake<Counted, CheckOrigin>>;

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
    let origins = CheckOrigin(config.allowed_origins.clone().map(Into::into));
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
            let started = tungstenite::accept_hdr_with_config(
                Counted { stream, written: 0 },
                self.origins.clone(),
                Some(protocol_config(&self.config)),
            );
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
        result: std::result::Result<tungstenite::WebSocket<Counted>, HandshakeError<ServerHandshake<Counted, CheckOrigin>>>,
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

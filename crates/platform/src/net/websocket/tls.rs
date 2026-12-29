//! Native `wss://` client stream over `rustls` (`ring` provider) and `webpki-roots`.

use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::{Arc, OnceLock},
    time::Duration,
};

use rustls::{ClientConfig, ClientConnection, RootCertStore};
use rustls_pki_types::{CertificateDer, ServerName, pem::PemObject};

use crate::{Error, ErrorKind, Result, time::Instant};

const OP: &str = "net.ws_connect";

static DEFAULT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();

pub(super) fn build_client_config(extra_root_certs: &[Vec<u8>]) -> Result<Arc<ClientConfig>> {
    if extra_root_certs.is_empty()
        && let Some(cached) = DEFAULT_CONFIG.get()
    {
        return Ok(Arc::clone(cached));
    }
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for (idx, bytes) in extra_root_certs.iter().enumerate() {
        add_extra_cert(&mut roots, bytes, idx)?;
    }
    // Pass `ring` explicitly so we never rely on (or panic over) a process-global default provider.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::new(ErrorKind::InvalidData, OP, format!("TLS configuration failed: {e}")))?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    if extra_root_certs.is_empty() {
        let _ = DEFAULT_CONFIG.set(Arc::clone(&config));
    }
    Ok(config)
}

fn add_extra_cert(roots: &mut RootCertStore, bytes: &[u8], idx: usize) -> Result<()> {
    let invalid = |msg: String| Error::new(ErrorKind::InvalidData, OP, msg);
    let trimmed = bytes.trim_ascii_start();
    if trimmed.starts_with(b"-----BEGIN ") {
        let mut count = 0usize;
        for item in CertificateDer::pem_slice_iter(trimmed) {
            let cert = item.map_err(|e| invalid(format!("extra root cert #{idx}: invalid PEM: {e}")))?;
            roots.add(cert).map_err(|e| invalid(format!("extra root cert #{idx}: invalid certificate: {e}")))?;
            count += 1;
        }
        if count == 0 {
            return Err(invalid(format!("extra root cert #{idx}: no CERTIFICATE block found in PEM")));
        }
        Ok(())
    } else {
        roots
            .add(CertificateDer::from(bytes.to_vec()))
            .map_err(|e| invalid(format!("extra root cert #{idx}: invalid DER certificate: {e}")))
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.checked_duration_since(Instant::now())?;
    (!left.is_zero()).then_some(left)
}

fn set_timeouts(stream: &TcpStream, timeout: Option<Duration>) -> Result<()> {
    let io_err = |e| Error::io(OP, e);
    stream.set_read_timeout(timeout).map_err(io_err)?;
    stream.set_write_timeout(timeout).map_err(io_err)
}

fn handshake_io_error(error: io::Error) -> Error {
    if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
        Error::new(ErrorKind::TimedOut, OP, "TLS handshake timed out")
    } else {
        Error::io(OP, error)
    }
}

/// Client TLS stream with an explicit outbound ciphertext buffer.
///
/// Keeping unsent ciphertext in `out` gives `buffered_bytes()` the exact number of bytes queued
/// between `tungstenite` and the kernel, preserves strict TLS record ordering across `WouldBlock`,
/// and keeps reads from stalling behind a full send buffer.
pub(super) struct TlsStream {
    conn: ClientConnection,
    stream: TcpStream,
    out: Vec<u8>,
    out_pos: usize,
}

impl TlsStream {
    pub(super) fn new(stream: TcpStream, host: &str, extra_root_certs: &[Vec<u8>], url: &str) -> Result<Self> {
        let config = build_client_config(extra_root_certs)?;
        // `host` already has IPv6 brackets stripped, so DNS names enable SNI and IP literals verify
        // against IP SANs.
        let server_name = ServerName::try_from(host)
            .map_err(|_| Error::new(ErrorKind::InvalidData, OP, format!("{url}: invalid TLS server name {host:?}")))?
            .to_owned();
        let conn = ClientConnection::new(config, server_name)
            .map_err(|e| Error::new(ErrorKind::InvalidData, OP, format!("{url}: TLS setup failed: {e}")))?;
        Ok(Self { conn, stream, out: Vec::new(), out_pos: 0 })
    }

    pub(super) fn handshake(&mut self, deadline: Instant) -> Result<()> {
        while self.conn.is_handshaking() {
            let left = remaining(deadline).ok_or_else(|| Error::new(ErrorKind::TimedOut, OP, "TLS handshake timed out"))?;
            set_timeouts(&self.stream, Some(left))?;
            self.drain_tls();
            self.flush_out().map_err(handshake_io_error)?;
            if !self.conn.is_handshaking() {
                break;
            }
            match self.conn.read_tls(&mut self.stream) {
                Ok(0) => return Err(Error::new(ErrorKind::Disconnected, OP, "TLS handshake closed by peer")),
                Ok(_) => {
                    self.process_packets().map_err(|e| Error::new(ErrorKind::InvalidData, OP, format!("TLS handshake failed: {e}")))?;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(handshake_io_error(e)),
            }
        }
        // Flush any final handshake flight (such as TLS 1.3 client Finished).
        self.drain_tls();
        if self.out_pos < self.out.len() {
            let left = remaining(deadline).ok_or_else(|| Error::new(ErrorKind::TimedOut, OP, "TLS handshake timed out"))?;
            set_timeouts(&self.stream, Some(left))?;
            self.flush_out().map_err(handshake_io_error)?;
        }
        Ok(())
    }

    pub(super) fn tcp(&self) -> &TcpStream {
        &self.stream
    }

    pub(super) fn buffered_bytes(&self) -> usize {
        self.out.len().saturating_sub(self.out_pos)
    }

    pub(super) fn send_close_notify(&mut self) {
        self.conn.send_close_notify();
        self.drain_tls();
        let _ = self.flush_out();
    }

    fn drain_tls(&mut self) {
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut self.out).unwrap_or(0) == 0 {
                break;
            }
        }
    }

    fn flush_out(&mut self) -> io::Result<()> {
        while self.out_pos < self.out.len() {
            match self.stream.write(&self.out[self.out_pos..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(n) => self.out_pos += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if self.out_pos > 0 {
            self.out.clear();
            self.out_pos = 0;
        }
        Ok(())
    }

    fn process_packets(&mut self) -> io::Result<()> {
        match self.conn.process_new_packets() {
            Ok(_) => Ok(()),
            Err(e) => {
                // Best-effort alert flush without masking the primary TLS error.
                self.drain_tls();
                let _ = self.flush_out();
                Err(io::Error::new(io::ErrorKind::InvalidData, e))
            }
        }
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            // Return buffered plaintext before touching the socket so a blocked write cannot hide it.
            match self.conn.reader().read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            self.drain_tls();
            if let Err(e) = self.flush_out()
                && !matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
            {
                return Err(e);
            }
            match self.conn.read_tls(&mut self.stream) {
                Ok(0) => {
                    self.process_packets()?;
                    return self.conn.reader().read(buf);
                }
                Ok(_) => self.process_packets()?,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.drain_tls();
        let n = self.conn.writer().write(buf)?;
        self.drain_tls();
        // Ciphertext stays queued in `self.out` on WouldBlock; permanent errors surface on `flush`/`read`.
        let _ = self.flush_out();
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.drain_tls();
        self.flush_out()?;
        self.stream.flush()?;
        self.conn.writer().flush()
    }
}

//! Configuration, redacted secrets, validation and local connect-token generation for `renet`.

use std::io::Cursor;
use std::net::SocketAddr;
use std::time::Duration;

use efeengine_platform::{random_bytes, time::unix_millis};
use renet_netcode::{ConnectToken, NETCODE_KEY_BYTES, NETCODE_USER_DATA_BYTES};

use crate::transport::Channel;

use super::channels::{SLICE_SIZE, min_channel_memory};

/// Maximum serialized byte length accepted for a netcode connect token (netcode 1.02 packet size).
pub const MAX_CONNECT_TOKEN_BYTES: usize = 2048;

/// Upstream `renetcode::NETCODE_MAX_CLIENTS` (kept private in `renetcode` 2.0.0).
const MAX_CLIENTS: usize = 1024;
const MAX_SERVER_ADDRESSES: usize = 32;

/// Errors returned while configuring or constructing a renet transport or local token.
///
/// Messages never include private key bytes or serialized connect tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenetError {
    InvalidConfig(&'static str),
    InvalidToken(&'static str),
    Platform(String),
    Io(String),
}

impl std::fmt::Display for RenetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid renet config: {msg}"),
            Self::InvalidToken(msg) => write!(f, "invalid connect token: {msg}"),
            Self::Platform(msg) => write!(f, "platform error: {msg}"),
            Self::Io(msg) => write!(f, "io error: {msg}"),
        }
    }
}

impl std::error::Error for RenetError {}

/// Why a renet connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenetDisconnectReason {
    LocalClose,
    RemoteClose,
    TimedOut,
    TokenExpired,
    HandshakeTimedOut,
    Denied,
    ChannelMemoryExhausted,
    MessageTooLarge,
    ProtocolError,
    /// Closed by the underlying transport without a more specific reason (upstream
    /// `renet_netcode` server events do not distinguish remote close from timeout).
    Transport,
}

/// 32-byte netcode server private key. Its [`Debug`](std::fmt::Debug) output is redacted and its
/// memory is zeroed on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerKey([u8; NETCODE_KEY_BYTES]);

impl ServerKey {
    pub const LEN: usize = NETCODE_KEY_BYTES;

    /// Wrap an existing 32-byte private key.
    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    /// Generate a fresh random server key using the platform CSPRNG.
    pub fn generate() -> Result<Self, RenetError> {
        let mut bytes = [0u8; Self::LEN];
        random_bytes(&mut bytes).map_err(|e| RenetError::Platform(e.to_string()))?;
        Ok(Self(bytes))
    }

    /// Borrow the raw key bytes (for passing to a trusted token issuer).
    pub fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }
}

impl Drop for ServerKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` points to uniquely owned, initialized memory inside `self`.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

impl std::fmt::Debug for ServerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServerKey([REDACTED])")
    }
}

/// Bounded serialized netcode connect token. Treated as a secret credential: its
/// [`Debug`](std::fmt::Debug) output is redacted and its buffer is zeroed on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectTokenBytes(Vec<u8>);

impl ConnectTokenBytes {
    /// Validate bounds and wrap raw serialized connect-token bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, RenetError> {
        if bytes.is_empty() || bytes.len() > MAX_CONNECT_TOKEN_BYTES {
            return Err(RenetError::InvalidToken("length out of bounds"));
        }
        Ok(Self(bytes))
    }

    /// Borrow the serialized token bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn decode(&self) -> Result<ConnectToken, RenetError> {
        let mut cursor = Cursor::new(self.0.as_slice());
        let token = ConnectToken::read(&mut cursor).map_err(|_| RenetError::InvalidToken("malformed token"))?;
        if (cursor.position() as usize) != self.0.len() {
            return Err(RenetError::InvalidToken("trailing bytes"));
        }
        // Guard against upstream `ConnectToken::read` accepting an empty server list (which later
        // panics in `NetcodeClient::new`) and inverted timestamps (which underflow in `update`).
        if token.server_addresses[0].is_none() {
            return Err(RenetError::InvalidToken("missing server address"));
        }
        if token.expire_timestamp < token.create_timestamp {
            return Err(RenetError::InvalidToken("invalid timestamps"));
        }
        Ok(token)
    }
}

impl Drop for ConnectTokenBytes {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` points to uniquely owned, initialized memory inside `self`.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

impl std::fmt::Debug for ConnectTokenBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConnectTokenBytes([REDACTED])")
    }
}

/// Size, pacing and timeout limits for a renet transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenetLimits {
    /// Largest complete message accepted on [`Channel::Control`](crate::transport::Channel::Control).
    pub max_message: usize,
    /// Largest complete message accepted on [`Channel::Input`](crate::transport::Channel::Input)
    /// (and reported by [`Transport::max_packet_len`](crate::transport::Transport::max_packet_len)).
    /// [`Channel::State`](crate::transport::Channel::State) stays unreliable up to
    /// `min(max_message, available_bytes_per_tick)` and is sliced by `renet` into
    /// [`SLICE_SIZE`]-byte datagrams instead of being promoted to `Control`.
    pub max_unreliable: usize,
    /// Per-channel send/receive memory cap passed to `renet`.
    pub channel_memory: usize,
    /// Maximum inbound payload bytes buffered in this adapter before waiting for `poll`.
    pub event_queue_bytes: usize,
    /// Outbound byte budget per tick passed to `renet`.
    ///
    /// Upstream `renet` drains channels strictly in priority order (`Control` -> `Input` ->
    /// `State`) against this single budget; if `Control` consumes the whole budget in a tick,
    /// `SendChannelUnreliable` drops unreliable messages queued for that tick.
    pub available_bytes_per_tick: u64,
    /// Retransmission interval for [`Channel::Control`](crate::transport::Channel::Control).
    ///
    /// Upstream `renet` 2.0.1 uses a fixed, non-RTT-adaptive timer shared by every peer on a
    /// server (so it cannot be derived per connection from handshake RTT). The default (300 ms,
    /// matching `renet::DefaultChannel`) avoids spurious resends up to ~250 ms RTT plus frame
    /// wait and allows 4 attempts inside the 1 s `close_timeout`. Lower it for LAN deployments.
    pub control_resend: Duration,
    /// Maximum time a locally closed connection stays open to flush queued `Control` messages.
    pub close_timeout: Duration,
}

impl Default for RenetLimits {
    fn default() -> Self {
        Self {
            max_message: 2 * 1024 * 1024,
            max_unreliable: SLICE_SIZE,
            channel_memory: 5 * 1024 * 1024,
            event_queue_bytes: 4 * 1024 * 1024,
            available_bytes_per_tick: 60_000,
            control_resend: Duration::from_millis(300),
            close_timeout: Duration::from_secs(1),
        }
    }
}

impl RenetLimits {
    /// Largest unreliable [`Channel::State`] message accepted by `renet`. Capped at
    /// `available_bytes_per_tick` because upstream `SendChannelUnreliable` drops any single
    /// message larger than that tick budget.
    pub(crate) fn max_state_bytes(&self) -> usize {
        let tick_budget = usize::try_from(self.available_bytes_per_tick).unwrap_or(usize::MAX);
        self.max_message.min(tick_budget)
    }

    pub(crate) fn max_len_for(&self, channel: Channel) -> usize {
        match channel {
            Channel::Control => self.max_message,
            Channel::State => self.max_state_bytes(),
            Channel::Input => self.max_unreliable,
        }
    }

    pub fn validate(&self) -> Result<(), RenetError> {
        if self.max_message == 0 {
            return Err(RenetError::InvalidConfig("max_message must be greater than zero"));
        }
        if self.max_unreliable == 0 || self.max_unreliable > self.max_message {
            return Err(RenetError::InvalidConfig("max_unreliable must be in 1..=max_message"));
        }
        if self.channel_memory < min_channel_memory(self.max_message) {
            return Err(RenetError::InvalidConfig("channel_memory must cover max_message rounded up to renet slices"));
        }
        if self.event_queue_bytes < self.max_message {
            return Err(RenetError::InvalidConfig("event_queue_bytes must be at least max_message"));
        }
        // `SendChannelReliable` skips slices below `SLICE_SIZE`, and `SendChannelUnreliable` drops
        // any message larger than `available_bytes_per_tick`.
        let min_tick_bytes = SLICE_SIZE.max(self.max_unreliable) as u64;
        if self.available_bytes_per_tick < min_tick_bytes {
            return Err(RenetError::InvalidConfig("available_bytes_per_tick must cover slice size and max_unreliable"));
        }
        if self.control_resend.is_zero() {
            return Err(RenetError::InvalidConfig("control_resend must be greater than zero"));
        }
        if self.close_timeout.is_zero() {
            return Err(RenetError::InvalidConfig("close_timeout must be greater than zero"));
        }
        Ok(())
    }
}

/// Configuration for [`RenetServerTransport`](super::RenetServerTransport).
#[derive(Clone)]
pub struct RenetServerConfig {
    pub bind: SocketAddr,
    /// Externally reachable addresses matched against client connect tokens. Empty means the bound
    /// address, which only works for a concrete one: `0.0.0.0` or `[::]` needs this list, because no
    /// token could ever match it.
    pub public_addresses: Vec<SocketAddr>,
    pub protocol_id: u64,
    pub max_clients: usize,
    pub private_key: ServerKey,
    pub limits: RenetLimits,
}

impl std::fmt::Debug for RenetServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenetServerConfig")
            .field("bind", &self.bind)
            .field("public_addresses", &self.public_addresses)
            .field("protocol_id", &self.protocol_id)
            .field("max_clients", &self.max_clients)
            .field("private_key", &self.private_key)
            .field("limits", &self.limits)
            .finish()
    }
}

impl RenetServerConfig {
    pub fn validate(&self) -> Result<(), RenetError> {
        self.limits.validate()?;
        if self.max_clients == 0 || self.max_clients > MAX_CLIENTS {
            return Err(RenetError::InvalidConfig("max_clients must be in 1..=1024"));
        }
        if self.public_addresses.is_empty() && self.bind.ip().is_unspecified() {
            return Err(RenetError::InvalidConfig("public_addresses is required when binding to an unspecified address"));
        }
        if self.public_addresses.len() > MAX_SERVER_ADDRESSES {
            return Err(RenetError::InvalidConfig("public_addresses must contain at most 32 entries"));
        }
        Ok(())
    }
}

/// Configuration for [`RenetClientTransport`](super::RenetClientTransport).
#[derive(Clone, Debug)]
pub struct RenetClientConfig {
    pub bind: SocketAddr,
    pub token: ConnectTokenBytes,
    pub limits: RenetLimits,
}

impl RenetClientConfig {
    pub fn validate(&self) -> Result<(), RenetError> {
        self.limits.validate()
    }
}

/// Parameters for generating a connect token locally with a [`ServerKey`] (tests and trusted LAN).
///
/// Public Internet deployments must issue tokens on a separate trusted backend so clients never
/// possess the server's private key.
#[derive(Clone)]
pub struct LocalTokenConfig {
    pub protocol_id: u64,
    pub client_id: u64,
    /// Seconds until the token stops being accepted for new connections (must be > 0).
    pub expire_seconds: u64,
    /// Inactivity timeout in seconds negotiated for the connection (must be > 0).
    pub timeout_seconds: i32,
    /// Server addresses the client may contact (1..=32 entries).
    pub server_addresses: Vec<SocketAddr>,
    /// Optional 256-byte encrypted user data payload.
    pub user_data: Option<[u8; NETCODE_USER_DATA_BYTES]>,
    /// Token creation time as Unix epoch duration. `None` uses `efeengine_platform::time::unix_millis`.
    pub current_time: Option<Duration>,
}

impl std::fmt::Debug for LocalTokenConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalTokenConfig")
            .field("protocol_id", &self.protocol_id)
            .field("client_id", &self.client_id)
            .field("expire_seconds", &self.expire_seconds)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("server_addresses", &self.server_addresses)
            .field("has_user_data", &self.user_data.is_some())
            .field("current_time", &self.current_time)
            .finish()
    }
}

/// Generate a serialized [`ConnectTokenBytes`] signed with `private_key` for tests or LAN.
pub fn local_connect_token(private_key: &ServerKey, config: LocalTokenConfig) -> Result<ConnectTokenBytes, RenetError> {
    if config.expire_seconds == 0 {
        return Err(RenetError::InvalidConfig("expire_seconds must be greater than zero"));
    }
    if config.timeout_seconds <= 0 {
        return Err(RenetError::InvalidConfig("timeout_seconds must be greater than zero"));
    }
    if config.server_addresses.is_empty() || config.server_addresses.len() > MAX_SERVER_ADDRESSES {
        return Err(RenetError::InvalidConfig("server_addresses must contain 1..=32 entries"));
    }
    let now = match config.current_time {
        Some(t) => t,
        None => current_unix_time()?,
    };
    let token = ConnectToken::generate(
        now,
        config.protocol_id,
        config.expire_seconds,
        config.client_id,
        config.timeout_seconds,
        config.server_addresses,
        config.user_data.as_ref(),
        private_key.as_bytes(),
    )
    .map_err(|_| RenetError::InvalidToken("failed to generate token"))?;
    let mut bytes = Vec::with_capacity(MAX_CONNECT_TOKEN_BYTES);
    token.write(&mut bytes).map_err(|_| RenetError::InvalidToken("failed to encode token"))?;
    ConnectTokenBytes::from_bytes(bytes)
}

/// Current Unix epoch time through the platform clock.
pub(crate) fn current_unix_time() -> Result<Duration, RenetError> {
    unix_millis().map(Duration::from_millis).map_err(|e| RenetError::Platform(e.to_string()))
}

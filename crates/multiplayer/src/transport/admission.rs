//! Transport-neutral peer admission: the `EFAD` user-data format, the `EFTK`/`EFAR` browser
//! admission messages, a bounded single-use [`AdmissionLedger`], and verified [`PeerIdentity`].
//!
//! No HTTP stack lives here. Native `renet` servers verify `EFAD` inside netcode's encrypted
//! `user_data`; browser WebSocket servers verify one-use `EFTK` tickets against hashed entries in
//! [`TicketStore`]. Both produce the same [`PeerIdentity`] before `Connected` reaches session or
//! room code.

#[cfg(not(target_arch = "wasm32"))]
pub mod issuer;
#[cfg(not(target_arch = "wasm32"))]
pub mod store;
#[cfg(feature = "websocket")]
pub mod ws;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_platform::{random_bytes, time::unix_millis};

use super::PeerId;

/// Magic header for the 256-byte `EFAD` netcode user-data record.
pub const EFAD_MAGIC: [u8; 4] = *b"EFAD";
/// Current `EFAD` layout version.
pub const EFAD_VERSION: u16 = 1;
/// Exact byte length of an encoded `EFAD` record (matches netcode's 256-byte user data).
pub const EFAD_LEN: usize = 256;

/// Magic header for the first binary WebSocket message sent by a browser client.
pub const EFTK_MAGIC: [u8; 4] = *b"EFTK";
/// Current `EFTK` message version.
pub const EFTK_VERSION: u8 = 1;
/// Exact byte length of an `EFTK` message: `"EFTK" | version:u8 | ticket:[u8; 32]`.
pub const EFTK_LEN: usize = 37;

/// Magic header for the server's admission response before EFEN framing starts.
pub const EFAR_MAGIC: [u8; 4] = *b"EFAR";
/// Current `EFAR` response version.
pub const EFAR_VERSION: u8 = 1;
/// Exact byte length of an `EFAR` response: `"EFAR" | version:u8 | status:u8 | reason:u8`.
pub const EFAR_LEN: usize = 7;

/// Byte length of the random admission identifier carried in `EFAD`.
pub const ADMISSION_ID_LEN: usize = 16;
/// Byte length of a one-use browser WebSocket ticket.
pub const TICKET_LEN: usize = 32;
/// Recommended short credential lifetime in seconds.
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 30;
/// Default cap on tracked entries in [`AdmissionLedger`] and [`TicketStore`].
pub const DEFAULT_LEDGER_CAPACITY: usize = 16_384;

const EFAD_RESERVED_OFFSET: usize = 48;

#[cfg(not(target_arch = "wasm32"))]
pub use store::{SharedTicketStore, TicketHash, TicketStore};

/// Overwrite a secret buffer with zeroes so it is not left in freed memory.
pub(crate) fn zero_slice(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` points to uniquely owned, initialized memory inside `bytes`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

/// Errors produced while decoding, validating, or redeeming admission credentials.
///
/// Messages never contain server private keys, raw connect tokens, or raw tickets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    BadMagic,
    UnsupportedVersion,
    UnsupportedFlags,
    NonZeroReserved,
    InvalidLength,
    ZeroAdmissionId,
    ZeroExpiry,
    InvalidTicket,
    Expired,
    Replayed,
    ConcurrentUse,
    WrongRoom,
    LedgerFull,
    InvalidConfig(&'static str),
    Platform(String),
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadMagic => f.write_str("bad admission magic"),
            Self::UnsupportedVersion => f.write_str("unsupported admission version"),
            Self::UnsupportedFlags => f.write_str("unsupported admission flags"),
            Self::NonZeroReserved => f.write_str("non-zero reserved bytes in admission payload"),
            Self::InvalidLength => f.write_str("invalid admission message length"),
            Self::ZeroAdmissionId => f.write_str("admission id must not be zero"),
            Self::ZeroExpiry => f.write_str("admission expiration must not be zero"),
            Self::InvalidTicket => f.write_str("invalid admission ticket"),
            Self::Expired => f.write_str("admission credential has expired"),
            Self::Replayed => f.write_str("admission credential was already used"),
            Self::ConcurrentUse => f.write_str("admission credential is already active"),
            Self::WrongRoom => f.write_str("admission credential is not valid for this room"),
            Self::LedgerFull => f.write_str("admission ledger is full"),
            Self::InvalidConfig(msg) => write!(f, "invalid admission config: {msg}"),
            Self::Platform(msg) => write!(f, "platform error: {msg}"),
        }
    }
}

impl std::error::Error for AdmissionError {}

/// An issued admission pairing a netcode `connection_id` with its [`EfadClaims`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    pub connection_id: u64,
    pub admission_id: [u8; ADMISSION_ID_LEN],
    pub account_id: u64,
    /// Authorized room id; `0` means no single-room restriction.
    pub room_id: u64,
    /// Expiration timestamp in Unix epoch seconds.
    pub expires_at: u64,
}

impl Admission {
    /// Extract the claims encoded inside the 256-byte `EFAD` record.
    pub const fn claims(&self) -> EfadClaims {
        EfadClaims { admission_id: self.admission_id, account_id: self.account_id, room_id: self.room_id, expires_at: self.expires_at }
    }

    /// Encode this admission's `EFAD` user-data payload.
    pub fn encode_efad(&self) -> Result<[u8; EFAD_LEN], AdmissionError> {
        self.claims().encode()
    }
}

/// Decoded contents of the fixed 256-byte `EFAD` user-data layout.
///
/// ```text
/// offset   size   field
/// 0        4      "EFAD"
/// 4        2      version (u16 LE, currently 1)
/// 6        2      flags (u16 LE, must be 0)
/// 8        16     admission_id (non-zero random identifier)
/// 24       8      account_id (u64 LE)
/// 32       8      room_id (u64 LE, 0 = unrestricted)
/// 40       8      expires_at (u64 LE, Unix epoch seconds, non-zero)
/// 48       208    reserved (must all be 0)
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EfadClaims {
    pub admission_id: [u8; ADMISSION_ID_LEN],
    pub account_id: u64,
    /// Authorized room id; `0` means unrestricted.
    pub room_id: u64,
    /// Expiration timestamp in Unix epoch seconds.
    pub expires_at: u64,
}

impl EfadClaims {
    /// Encode these claims into a zero-padded 256-byte `EFAD` payload.
    pub fn encode(&self) -> Result<[u8; EFAD_LEN], AdmissionError> {
        if self.admission_id == [0u8; ADMISSION_ID_LEN] {
            return Err(AdmissionError::ZeroAdmissionId);
        }
        if self.expires_at == 0 {
            return Err(AdmissionError::ZeroExpiry);
        }
        let mut out = [0u8; EFAD_LEN];
        out[0..4].copy_from_slice(&EFAD_MAGIC);
        out[4..6].copy_from_slice(&EFAD_VERSION.to_le_bytes());
        out[6..8].copy_from_slice(&0u16.to_le_bytes());
        out[8..24].copy_from_slice(&self.admission_id);
        out[24..32].copy_from_slice(&self.account_id.to_le_bytes());
        out[32..40].copy_from_slice(&self.room_id.to_le_bytes());
        out[40..48].copy_from_slice(&self.expires_at.to_le_bytes());
        Ok(out)
    }

    /// Strictly decode a 256-byte `EFAD` payload. Rejects wrong length, bad magic, unsupported
    /// version or flags, zero admission id or expiry, and any non-zero reserved byte.
    pub fn decode(bytes: &[u8]) -> Result<Self, AdmissionError> {
        if bytes.len() != EFAD_LEN {
            return Err(AdmissionError::InvalidLength);
        }
        if bytes[0..4] != EFAD_MAGIC {
            return Err(AdmissionError::BadMagic);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != EFAD_VERSION {
            return Err(AdmissionError::UnsupportedVersion);
        }
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        if flags != 0 {
            return Err(AdmissionError::UnsupportedFlags);
        }
        if bytes[EFAD_RESERVED_OFFSET..EFAD_LEN].iter().any(|&b| b != 0) {
            return Err(AdmissionError::NonZeroReserved);
        }
        let mut admission_id = [0u8; ADMISSION_ID_LEN];
        admission_id.copy_from_slice(&bytes[8..24]);
        if admission_id == [0u8; ADMISSION_ID_LEN] {
            return Err(AdmissionError::ZeroAdmissionId);
        }
        let account_id = u64::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31]]);
        let room_id = u64::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35], bytes[36], bytes[37], bytes[38], bytes[39]]);
        let expires_at = u64::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43], bytes[44], bytes[45], bytes[46], bytes[47]]);
        if expires_at == 0 {
            return Err(AdmissionError::ZeroExpiry);
        }
        Ok(Self { admission_id, account_id, room_id, expires_at })
    }

    /// Convert decoded claims into the verified [`PeerIdentity`] exposed to sessions and rooms.
    pub const fn to_identity(&self) -> PeerIdentity {
        PeerIdentity {
            account_id: self.account_id,
            admission_id: self.admission_id,
            authorized_room: if self.room_id == 0 { None } else { Some(self.room_id) },
        }
    }
}

/// Verified identity attached to an admitted peer before `Connected` reaches session code.
///
/// The same type is used for native `renet` and browser WebSocket peers, including through
/// [`TransportMux`](super::mux::TransportMux) and [`RoomServer`](crate::rooms::RoomServer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerIdentity {
    pub account_id: u64,
    pub admission_id: [u8; ADMISSION_ID_LEN],
    pub authorized_room: Option<u64>,
}

impl PeerIdentity {
    /// Whether this identity allows joining `room_id`.
    pub const fn permits_room(&self, room_id: u64) -> bool {
        match self.authorized_room {
            Some(allowed) => allowed == room_id,
            None => true,
        }
    }
}

/// Lookup interface for verified peer identities.
pub trait PeerAuthenticator {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity>;
}

/// Server ECS resource holding verified identities for connected peers.
///
/// Populated by [`ServerSession`](crate::ServerSession) when `TransportEvent::Connected` arrives
/// and cleared on disconnect, so `on_join` callbacks and server systems see the verified account
/// and room authorization. Remains empty for unauthenticated LAN transports.
#[derive(Debug, Clone, Default)]
pub struct PeerIdentities(BTreeMap<PeerId, PeerIdentity>);

impl PeerIdentities {
    pub(crate) fn insert(&mut self, peer: PeerId, identity: PeerIdentity) {
        self.0.insert(peer, identity);
    }

    pub(crate) fn remove(&mut self, peer: PeerId) {
        self.0.remove(&peer);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl PeerAuthenticator for PeerIdentities {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity> {
        self.0.get(&peer)
    }
}

/// Policy checked before an admission credential is accepted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdmissionPolicy {
    /// When `Some(id)`, only credentials authorizing exactly room `id` are accepted.
    /// Leave `None` on multi-room servers where [`RoomServer`](crate::rooms::RoomServer) enforces
    /// each peer's `authorized_room`.
    pub expected_room: Option<u64>,
}

impl AdmissionPolicy {
    pub const fn for_room(room_id: u64) -> Self {
        Self { expected_room: Some(room_id) }
    }

    /// Check whether `identity` satisfies this policy's room restriction.
    pub const fn check_room(&self, identity: &PeerIdentity) -> Result<(), AdmissionError> {
        match self.expected_room {
            Some(expected) => match identity.authorized_room {
                Some(actual) if actual == expected => Ok(()),
                _ => Err(AdmissionError::WrongRoom),
            },
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerState {
    Active,
    Disconnected,
}

#[derive(Debug, Clone, Copy)]
struct LedgerEntry {
    expires_at: u64,
    state: LedgerState,
}

/// Bounded single-use admission ledger.
///
/// Redeeming an `admission_id` marks it `Active` until disconnect, after which it stays
/// `Disconnected` until `expires_at` passes. Both concurrent reuse and replay after disconnect
/// are rejected, and expired entries are pruned in expiry order before capacity checks.
pub struct AdmissionLedger {
    entries: BTreeMap<[u8; ADMISSION_ID_LEN], LedgerEntry>,
    by_expiry: BTreeMap<u64, Vec<[u8; ADMISSION_ID_LEN]>>,
    max_entries: usize,
}

impl std::fmt::Debug for AdmissionLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdmissionLedger")
            .field("entries", &self.entries.len())
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

impl Default for AdmissionLedger {
    fn default() -> Self {
        Self::new(DEFAULT_LEDGER_CAPACITY)
    }
}

impl AdmissionLedger {
    pub fn new(max_entries: usize) -> Self {
        Self { entries: BTreeMap::new(), by_expiry: BTreeMap::new(), max_entries }
    }

    pub fn capacity(&self) -> usize {
        self.max_entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drop entries whose `expires_at <= now_secs`.
    pub fn prune(&mut self, now_secs: u64) {
        let expired_keys: Vec<u64> = self.by_expiry.range(..=now_secs).map(|(&ts, _)| ts).collect();
        for ts in expired_keys {
            if let Some(ids) = self.by_expiry.remove(&ts) {
                for id in ids {
                    if self.entries.get(&id).is_some_and(|e| e.expires_at == ts) {
                        self.entries.remove(&id);
                    }
                }
            }
        }
    }

    /// Validate and redeem `claims` once. Never consumes an id that fails room policy.
    pub fn redeem(&mut self, claims: &EfadClaims, policy: &AdmissionPolicy, now_secs: u64) -> Result<PeerIdentity, AdmissionError> {
        self.prune(now_secs);
        if claims.admission_id == [0u8; ADMISSION_ID_LEN] {
            return Err(AdmissionError::ZeroAdmissionId);
        }
        if claims.expires_at == 0 {
            return Err(AdmissionError::ZeroExpiry);
        }
        if now_secs >= claims.expires_at {
            return Err(AdmissionError::Expired);
        }
        if let Some(existing) = self.entries.get(&claims.admission_id) {
            return Err(match existing.state {
                LedgerState::Active => AdmissionError::ConcurrentUse,
                LedgerState::Disconnected => AdmissionError::Replayed,
            });
        }
        let identity = claims.to_identity();
        policy.check_room(&identity)?;
        if self.entries.len() >= self.max_entries {
            return Err(AdmissionError::LedgerFull);
        }
        self.entries.insert(claims.admission_id, LedgerEntry { expires_at: claims.expires_at, state: LedgerState::Active });
        self.by_expiry.entry(claims.expires_at).or_default().push(claims.admission_id);
        Ok(identity)
    }

    /// Mark an active admission as disconnected. It remains blocked until expiry so it cannot be
    /// replayed after disconnect.
    pub fn mark_disconnected(&mut self, admission_id: [u8; ADMISSION_ID_LEN], now_secs: u64) {
        self.prune(now_secs);
        if let Some(entry) = self.entries.get_mut(&admission_id) {
            entry.state = LedgerState::Disconnected;
        }
    }
}

/// Thread-safe handle to an [`AdmissionLedger`], shareable across `renet` and WebSocket
/// listeners on the same server so an admission cannot be replayed across transports.
///
/// Lock order invariant: whenever both a ticket store and a ledger are locked, lock
/// `SharedTicketStore` first and `SharedAdmissionLedger` second.
#[derive(Clone, Debug)]
pub struct SharedAdmissionLedger(Arc<Mutex<AdmissionLedger>>);

impl SharedAdmissionLedger {
    pub fn new(max_entries: usize) -> Self {
        Self(Arc::new(Mutex::new(AdmissionLedger::new(max_entries))))
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, AdmissionLedger> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn redeem(&self, claims: &EfadClaims, policy: &AdmissionPolicy, now_secs: u64) -> Result<PeerIdentity, AdmissionError> {
        self.lock().redeem(claims, policy, now_secs)
    }

    pub fn mark_disconnected(&self, admission_id: [u8; ADMISSION_ID_LEN], now_secs: u64) {
        self.lock().mark_disconnected(admission_id, now_secs);
    }

    pub fn prune(&self, now_secs: u64) {
        self.lock().prune(now_secs);
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.lock().capacity()
    }
}

impl Default for SharedAdmissionLedger {
    fn default() -> Self {
        Self::new(DEFAULT_LEDGER_CAPACITY)
    }
}

/// 32-byte one-use browser WebSocket ticket. Its `Debug` output is redacted and its memory is
/// zeroed on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct TicketBytes([u8; TICKET_LEN]);

impl TicketBytes {
    pub const LEN: usize = TICKET_LEN;

    /// Wrap an existing 32-byte ticket.
    pub const fn from_bytes(bytes: [u8; TICKET_LEN]) -> Self {
        Self(bytes)
    }

    /// Generate a fresh random ticket using the platform CSPRNG.
    pub fn generate() -> Result<Self, AdmissionError> {
        let mut bytes = [0u8; TICKET_LEN];
        for _ in 0..4 {
            random_bytes(&mut bytes).map_err(|e| AdmissionError::Platform(e.to_string()))?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(AdmissionError::Platform("CSPRNG produced an all-zero ticket".into()))
    }

    /// Borrow the raw ticket bytes. Never log or place in a URL.
    pub const fn as_bytes(&self) -> &[u8; TICKET_LEN] {
        &self.0
    }

    /// Encode the first binary WebSocket message: `"EFTK" | version:u8 | ticket:[u8; 32]`.
    pub fn encode_eftk(&self) -> [u8; EFTK_LEN] {
        let mut out = [0u8; EFTK_LEN];
        out[0..4].copy_from_slice(&EFTK_MAGIC);
        out[4] = EFTK_VERSION;
        out[5..EFTK_LEN].copy_from_slice(&self.0);
        out
    }

    /// Strictly decode an `EFTK` first binary WebSocket message.
    pub fn decode_eftk(bytes: &[u8]) -> Result<Self, AdmissionError> {
        if bytes.len() != EFTK_LEN {
            return Err(AdmissionError::InvalidLength);
        }
        if bytes[0..4] != EFTK_MAGIC {
            return Err(AdmissionError::BadMagic);
        }
        if bytes[4] != EFTK_VERSION {
            return Err(AdmissionError::UnsupportedVersion);
        }
        let mut raw = [0u8; TICKET_LEN];
        raw.copy_from_slice(&bytes[5..EFTK_LEN]);
        if raw.iter().all(|&b| b == 0) {
            return Err(AdmissionError::InvalidTicket);
        }
        Ok(Self(raw))
    }
}

impl Drop for TicketBytes {
    fn drop(&mut self) {
        zero_slice(&mut self.0);
    }
}

impl std::fmt::Debug for TicketBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TicketBytes([REDACTED])")
    }
}

/// Reason returned by a WebSocket admission server in its `EFAR` reply before EFEN starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WsAdmissionReason {
    Ok = 0,
    Malformed = 1,
    UnsupportedVersion = 2,
    InvalidTicket = 3,
    Expired = 4,
    Replayed = 5,
    ConcurrentUse = 6,
    WrongRoom = 7,
    LedgerFull = 8,
    RateLimited = 9,
    ServerBusy = 10,
    TimedOut = 11,
    TooLarge = 12,
}

impl WsAdmissionReason {
    pub const fn from_error(err: &AdmissionError) -> Self {
        match err {
            AdmissionError::BadMagic | AdmissionError::InvalidLength => Self::Malformed,
            AdmissionError::UnsupportedVersion => Self::UnsupportedVersion,
            AdmissionError::Expired => Self::Expired,
            AdmissionError::Replayed => Self::Replayed,
            AdmissionError::ConcurrentUse => Self::ConcurrentUse,
            AdmissionError::WrongRoom => Self::WrongRoom,
            AdmissionError::LedgerFull => Self::LedgerFull,
            AdmissionError::UnsupportedFlags
            | AdmissionError::NonZeroReserved
            | AdmissionError::ZeroAdmissionId
            | AdmissionError::ZeroExpiry
            | AdmissionError::InvalidTicket
            | AdmissionError::InvalidConfig(_)
            | AdmissionError::Platform(_) => Self::InvalidTicket,
        }
    }

    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Ok),
            1 => Some(Self::Malformed),
            2 => Some(Self::UnsupportedVersion),
            3 => Some(Self::InvalidTicket),
            4 => Some(Self::Expired),
            5 => Some(Self::Replayed),
            6 => Some(Self::ConcurrentUse),
            7 => Some(Self::WrongRoom),
            8 => Some(Self::LedgerFull),
            9 => Some(Self::RateLimited),
            10 => Some(Self::ServerBusy),
            11 => Some(Self::TimedOut),
            12 => Some(Self::TooLarge),
            _ => None,
        }
    }
}

impl std::fmt::Display for WsAdmissionReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ok => f.write_str("accepted"),
            Self::Malformed => f.write_str("malformed admission message"),
            Self::UnsupportedVersion => f.write_str("unsupported admission version"),
            Self::InvalidTicket => f.write_str("invalid ticket"),
            Self::Expired => f.write_str("ticket expired"),
            Self::Replayed => f.write_str("ticket already used"),
            Self::ConcurrentUse => f.write_str("ticket already active"),
            Self::WrongRoom => f.write_str("ticket not valid for this room"),
            Self::LedgerFull => f.write_str("server admission ledger is full"),
            Self::RateLimited => f.write_str("too many admission attempts"),
            Self::ServerBusy => f.write_str("server busy"),
            Self::TimedOut => f.write_str("admission timed out"),
            Self::TooLarge => f.write_str("admission message too large"),
        }
    }
}

/// Encode an `EFAR` server admission reply: `"EFAR" | version:u8 | status:u8 | reason:u8`.
pub const fn encode_efar(reason: WsAdmissionReason) -> [u8; EFAR_LEN] {
    let status = if matches!(reason, WsAdmissionReason::Ok) { 0 } else { 1 };
    [EFAR_MAGIC[0], EFAR_MAGIC[1], EFAR_MAGIC[2], EFAR_MAGIC[3], EFAR_VERSION, status, reason as u8]
}

/// Strictly decode an `EFAR` server admission reply.
pub fn decode_efar(bytes: &[u8]) -> Result<WsAdmissionReason, AdmissionError> {
    if bytes.len() != EFAR_LEN {
        return Err(AdmissionError::InvalidLength);
    }
    if bytes[0..4] != EFAR_MAGIC {
        return Err(AdmissionError::BadMagic);
    }
    if bytes[4] != EFAR_VERSION {
        return Err(AdmissionError::UnsupportedVersion);
    }
    let reason = WsAdmissionReason::from_byte(bytes[6]).ok_or(AdmissionError::InvalidLength)?;
    match (bytes[5], reason) {
        (0, WsAdmissionReason::Ok) => Ok(WsAdmissionReason::Ok),
        (1, r) if !matches!(r, WsAdmissionReason::Ok) => Ok(r),
        _ => Err(AdmissionError::UnsupportedFlags),
    }
}

/// Current Unix epoch time in whole seconds through the platform wall clock.
pub fn current_unix_secs() -> Result<u64, AdmissionError> {
    unix_millis().map(|ms| ms / 1000).map_err(|e| AdmissionError::Platform(e.to_string()))
}

/// Validate an exact browser origin string (such as `https://game.example`).
/// Rejects empty values, non-ASCII, wildcards, whitespace, credentials, paths, queries and fragments.
pub fn validate_origin(origin: &str) -> Result<(), AdmissionError> {
    if origin.is_empty() || !origin.is_ascii() {
        return Err(AdmissionError::InvalidConfig("origin must be non-empty ASCII"));
    }
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or(AdmissionError::InvalidConfig("origin must start with http:// or https://"))?;
    if rest.is_empty() {
        return Err(AdmissionError::InvalidConfig("origin must include a host"));
    }
    if rest.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'*' | b'/' | b'?' | b'#' | b'@')) {
        return Err(AdmissionError::InvalidConfig(
            "origin must not contain wildcards, paths, queries, fragments, credentials or whitespace",
        ));
    }
    Ok(())
}

/// Return `url` without any query string or fragment so errors and logs never expose parameters.
#[cfg(any(feature = "websocket", test))]
pub(crate) fn strip_url_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// Reject URLs carrying credentials in userinfo or secret-bearing query/fragment keys.
#[cfg(any(feature = "websocket", test))]
pub(crate) fn check_ws_url_no_secrets(url: &str) -> Result<(), &'static str> {
    let without_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or(without_scheme);
    if authority.contains('@') {
        return Err("WebSocket URL must not contain userinfo credentials");
    }
    if let Some((_, tail)) = url.split_once(['?', '#']) {
        let lower = tail.to_ascii_lowercase();
        for forbidden in ["ticket=", "token=", "key=", "secret=", "auth=", "authorization="] {
            if lower.contains(forbidden) {
                return Err("WebSocket URL must not carry credentials in query or fragment");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_claims(room_id: u64, expires_at: u64) -> EfadClaims {
        EfadClaims { admission_id: [0x11; ADMISSION_ID_LEN], account_id: 42, room_id, expires_at }
    }

    #[test]
    fn efad_round_trips_and_rejects_malformed_inputs() {
        let claims = sample_claims(7, 2_000_000_000);
        let bytes = claims.encode().unwrap();
        assert_eq!(bytes.len(), EFAD_LEN);
        assert_eq!(EfadClaims::decode(&bytes).unwrap(), claims);
        assert_eq!(claims.to_identity().authorized_room, Some(7));

        let unrestricted = sample_claims(0, 2_000_000_000);
        assert_eq!(unrestricted.to_identity().authorized_room, None);

        assert_eq!(EfadClaims::decode(&bytes[..EFAD_LEN - 1]), Err(AdmissionError::InvalidLength));

        let mut bad = bytes;
        bad[0] = b'X';
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::BadMagic));

        let mut bad = bytes;
        bad[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::UnsupportedVersion));

        let mut bad = bytes;
        bad[6..8].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::UnsupportedFlags));

        let mut bad = bytes;
        bad[8..24].fill(0);
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::ZeroAdmissionId));

        let mut bad = bytes;
        bad[40..48].fill(0);
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::ZeroExpiry));

        let mut bad = bytes;
        bad[EFAD_LEN - 1] = 1;
        assert_eq!(EfadClaims::decode(&bad), Err(AdmissionError::NonZeroReserved));
    }

    #[test]
    fn ledger_enforces_one_use_expiry_room_and_capacity() {
        let mut ledger = AdmissionLedger::new(2);
        let c1 = EfadClaims { admission_id: [1; ADMISSION_ID_LEN], account_id: 10, room_id: 5, expires_at: 100 };
        let c2 = EfadClaims { admission_id: [2; ADMISSION_ID_LEN], account_id: 20, room_id: 5, expires_at: 100 };
        let c3 = EfadClaims { admission_id: [3; ADMISSION_ID_LEN], account_id: 30, room_id: 5, expires_at: 120 };
        let policy = AdmissionPolicy::for_room(5);

        assert_eq!(ledger.redeem(&c1, &AdmissionPolicy::for_room(9), 50), Err(AdmissionError::WrongRoom));
        assert!(ledger.is_empty());

        let id1 = ledger.redeem(&c1, &policy, 50).unwrap();
        assert_eq!(id1.account_id, 10);
        assert_eq!(ledger.redeem(&c1, &policy, 51), Err(AdmissionError::ConcurrentUse));

        ledger.mark_disconnected(c1.admission_id, 52);
        assert_eq!(ledger.redeem(&c1, &policy, 53), Err(AdmissionError::Replayed));

        ledger.redeem(&c2, &policy, 55).unwrap();
        assert_eq!(ledger.redeem(&c3, &policy, 60), Err(AdmissionError::LedgerFull));

        // Expiry frees slots and rejects the expired credential.
        assert_eq!(ledger.redeem(&c1, &policy, 100), Err(AdmissionError::Expired));
        assert!(ledger.redeem(&c3, &policy, 100).is_ok());
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn ticket_and_efar_redaction_and_url_checks() {
        let ticket = TicketBytes::from_bytes([0xAB; TICKET_LEN]);
        let dumped = format!("{ticket:?}");
        assert!(!dumped.to_ascii_lowercase().contains("abab"), "{dumped}");

        let encoded = ticket.encode_eftk();
        assert_eq!(encoded.len(), EFTK_LEN);
        assert_eq!(&encoded[..4], b"EFTK");
        assert_eq!(TicketBytes::decode_eftk(&encoded).unwrap(), ticket);
        assert_eq!(TicketBytes::decode_eftk(&encoded[..10]), Err(AdmissionError::InvalidLength));

        let mut bad = encoded;
        bad[4] = 9;
        assert_eq!(TicketBytes::decode_eftk(&bad), Err(AdmissionError::UnsupportedVersion));

        let ok = encode_efar(WsAdmissionReason::Ok);
        assert_eq!(decode_efar(&ok), Ok(WsAdmissionReason::Ok));
        let err = encode_efar(WsAdmissionReason::Replayed);
        assert_eq!(decode_efar(&err), Ok(WsAdmissionReason::Replayed));

        let mut inconsistent = ok;
        inconsistent[5] = 1;
        assert_eq!(decode_efar(&inconsistent), Err(AdmissionError::UnsupportedFlags));

        assert!(validate_origin("https://game.example").is_ok());
        assert!(validate_origin("http://127.0.0.1:8080").is_ok());
        assert!(validate_origin("http://[::1]:8080").is_ok());
        assert!(validate_origin("*").is_err());
        assert!(validate_origin("https://*.example").is_err());
        assert!(validate_origin("https://game.example/path").is_err());
        assert!(validate_origin("https://user@game.example").is_err());

        assert!(check_ws_url_no_secrets("wss://game.example/ws").is_ok());
        assert!(check_ws_url_no_secrets("wss://game.example/ws?ticket=abc").is_err());
        assert!(check_ws_url_no_secrets("wss://game.example/ws#token=abc").is_err());
        assert!(check_ws_url_no_secrets("wss://user:pass@game.example/ws").is_err());
        assert_eq!(strip_url_query("wss://game.example/ws?ticket=secret"), "wss://game.example/ws");
    }
}

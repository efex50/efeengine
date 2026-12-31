//! Transport-neutral credential issuance helpers (native only).
//!
//! `renet` connect-token issuance lives in `transport::renet::issuer` so `admission` does not
//! depend on `renet`.

use efeengine_platform::random_bytes;

use super::store::{SharedTicketStore, TicketHash, TicketStore};
use super::{ADMISSION_ID_LEN, Admission, AdmissionError, EfadClaims, TicketBytes};

/// Errors returned when issuing an admission, browser ticket, or connect token.
///
/// Messages never include private key bytes, raw connect tokens, or raw tickets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueError {
    InvalidConfig(&'static str),
    InvalidAdmission(&'static str),
    Admission(AdmissionError),
    Platform(String),
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid issuer config: {msg}"),
            Self::InvalidAdmission(msg) => write!(f, "invalid admission: {msg}"),
            Self::Admission(err) => write!(f, "{err}"),
            Self::Platform(msg) => write!(f, "platform error: {msg}"),
        }
    }
}

impl std::error::Error for IssueError {}

impl From<AdmissionError> for IssueError {
    fn from(err: AdmissionError) -> Self {
        Self::Admission(err)
    }
}

/// Newly issued one-use browser WebSocket ticket plus its hashed registry entry.
///
/// Its `Debug` output redacts both the raw ticket and its hash.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedTicket {
    pub ticket: TicketBytes,
    pub ticket_hash: TicketHash,
    pub admission_id: [u8; ADMISSION_ID_LEN],
    pub account_id: u64,
    pub room_id: u64,
    pub expires_at: u64,
}

impl IssuedTicket {
    pub const fn claims(&self) -> EfadClaims {
        EfadClaims { admission_id: self.admission_id, account_id: self.account_id, room_id: self.room_id, expires_at: self.expires_at }
    }
}

impl std::fmt::Debug for IssuedTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedTicket")
            .field("ticket", &self.ticket)
            .field("ticket_hash", &self.ticket_hash)
            .field("account_id", &self.account_id)
            .field("room_id", &self.room_id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

fn random_admission_id() -> Result<[u8; ADMISSION_ID_LEN], IssueError> {
    let mut id = [0u8; ADMISSION_ID_LEN];
    for _ in 0..4 {
        random_bytes(&mut id).map_err(|e| IssueError::Platform(e.to_string()))?;
        if id.iter().any(|&b| b != 0) {
            return Ok(id);
        }
    }
    Err(IssueError::Platform("CSPRNG produced an all-zero admission id".into()))
}

fn random_connection_id() -> Result<u64, IssueError> {
    let mut bytes = [0u8; 8];
    for _ in 0..4 {
        random_bytes(&mut bytes).map_err(|e| IssueError::Platform(e.to_string()))?;
        let id = u64::from_le_bytes(bytes);
        if id != 0 {
            return Ok(id);
        }
    }
    Err(IssueError::Platform("CSPRNG produced a zero connection id".into()))
}

/// Generate a fresh [`Admission`] using the platform CSPRNG for `connection_id` and `admission_id`.
pub fn issue_admission(account_id: u64, room_id: u64, ttl_secs: u64, now_secs: u64) -> Result<Admission, IssueError> {
    if ttl_secs == 0 {
        return Err(IssueError::InvalidConfig("ttl_secs must be greater than zero"));
    }
    let expires_at = now_secs.checked_add(ttl_secs).ok_or(IssueError::InvalidAdmission("expires_at overflow"))?;
    Ok(Admission { connection_id: random_connection_id()?, admission_id: random_admission_id()?, account_id, room_id, expires_at })
}

/// Mint a fresh random browser ticket and its hashed digest for an authorized account and room.
pub fn issue_browser_ticket(account_id: u64, room_id: u64, ttl_secs: u64, now_secs: u64) -> Result<IssuedTicket, IssueError> {
    if ttl_secs == 0 {
        return Err(IssueError::InvalidConfig("ttl_secs must be greater than zero"));
    }
    let expires_at = now_secs.checked_add(ttl_secs).ok_or(IssueError::InvalidAdmission("expires_at overflow"))?;
    let ticket = TicketBytes::generate()?;
    let ticket_hash = TicketHash::of(&ticket);
    Ok(IssuedTicket { ticket, ticket_hash, admission_id: random_admission_id()?, account_id, room_id, expires_at })
}

/// Mint a browser ticket and register only its hash in `store`.
pub fn issue_browser_ticket_into(
    store: &mut TicketStore,
    account_id: u64,
    room_id: u64,
    ttl_secs: u64,
    now_secs: u64,
) -> Result<IssuedTicket, IssueError> {
    let issued = issue_browser_ticket(account_id, room_id, ttl_secs, now_secs)?;
    store.register_hash(issued.ticket_hash, issued.claims(), now_secs)?;
    Ok(issued)
}

/// Mint a browser ticket and register only its hash in a [`SharedTicketStore`].
pub fn issue_browser_ticket_shared(
    store: &SharedTicketStore,
    account_id: u64,
    room_id: u64,
    ttl_secs: u64,
    now_secs: u64,
) -> Result<IssuedTicket, IssueError> {
    let issued = issue_browser_ticket(account_id, room_id, ttl_secs, now_secs)?;
    store.register_hash(issued.ticket_hash, issued.claims(), now_secs)?;
    Ok(issued)
}

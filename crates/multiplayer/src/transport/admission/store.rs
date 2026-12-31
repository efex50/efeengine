//! Hashed, bounded, single-use store for browser WebSocket tickets (native server only).
//!
//! Raw ticket bytes are never stored: entries are indexed by a domain-separated `blake3` digest
//! whose equality comparison uses `constant_time_eq`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use super::{
    ADMISSION_ID_LEN, AdmissionError, AdmissionLedger, AdmissionPolicy, DEFAULT_LEDGER_CAPACITY, EfadClaims, PeerIdentity,
    SharedAdmissionLedger, TicketBytes,
};

const TICKET_HASH_DOMAIN: &[u8] = b"efeengine/ws-ticket/v1\0";

/// Domain-separated `blake3` digest of a 32-byte browser ticket.
///
/// Equality runs in constant time via `blake3::Hash::eq` (`constant_time_eq`), and `Debug` is
/// redacted so even ticket digests are not leaked into logs.
#[derive(Clone, Copy, Eq)]
pub struct TicketHash([u8; 32]);

impl TicketHash {
    /// Hash a raw ticket without retaining the raw bytes.
    pub fn of(ticket: &TicketBytes) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(TICKET_HASH_DOMAIN);
        hasher.update(ticket.as_bytes());
        Self(*hasher.finalize().as_bytes())
    }

    /// Wrap a precomputed digest received from a separate trusted issuer backend.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Borrow the 32-byte digest bytes (for server-to-issuer control channels, not client URLs).
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for TicketHash {
    fn eq(&self, other: &Self) -> bool {
        blake3::Hash::from_bytes(self.0) == blake3::Hash::from_bytes(other.0)
    }
}

impl std::hash::Hash for TicketHash {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        blake3::Hash::from_bytes(self.0).hash(state);
    }
}

impl std::fmt::Debug for TicketHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TicketHash([REDACTED])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TicketState {
    Issued,
    Active,
    Disconnected,
}

#[derive(Debug, Clone, Copy)]
struct TicketEntry {
    claims: EfadClaims,
    state: TicketState,
}

/// Bounded store of issued browser tickets kept strictly in hashed form.
pub struct TicketStore {
    entries: HashMap<TicketHash, TicketEntry>,
    by_expiry: BTreeMap<u64, Vec<TicketHash>>,
    max_entries: usize,
}

impl std::fmt::Debug for TicketStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TicketStore").field("entries", &self.entries.len()).field("max_entries", &self.max_entries).finish_non_exhaustive()
    }
}

impl Default for TicketStore {
    fn default() -> Self {
        Self::new(DEFAULT_LEDGER_CAPACITY)
    }
}

impl TicketStore {
    pub fn new(max_entries: usize) -> Self {
        Self { entries: HashMap::new(), by_expiry: BTreeMap::new(), max_entries }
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

    /// Remove entries whose `expires_at <= now_secs`.
    pub fn prune(&mut self, now_secs: u64) {
        let expired_keys: Vec<u64> = self.by_expiry.range(..=now_secs).map(|(&ts, _)| ts).collect();
        for ts in expired_keys {
            if let Some(hashes) = self.by_expiry.remove(&ts) {
                for hash in hashes {
                    if self.entries.get(&hash).is_some_and(|e| e.claims.expires_at == ts) {
                        self.entries.remove(&hash);
                    }
                }
            }
        }
    }

    /// Hash `ticket` and store only its digest along with `claims`.
    pub fn register(&mut self, ticket: &TicketBytes, claims: EfadClaims, now_secs: u64) -> Result<TicketHash, AdmissionError> {
        let hash = TicketHash::of(ticket);
        self.register_hash(hash, claims, now_secs)?;
        Ok(hash)
    }

    /// Register a pre-hashed ticket digest received from a trusted issuer.
    pub fn register_hash(&mut self, hash: TicketHash, claims: EfadClaims, now_secs: u64) -> Result<(), AdmissionError> {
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
        if self.entries.contains_key(&hash) {
            return Err(AdmissionError::Replayed);
        }
        if self.entries.len() >= self.max_entries {
            return Err(AdmissionError::LedgerFull);
        }
        self.entries.insert(hash, TicketEntry { claims, state: TicketState::Issued });
        self.by_expiry.entry(claims.expires_at).or_default().push(hash);
        Ok(())
    }

    /// Validate and redeem a ticket once. If `ledger` is supplied, the ticket's `admission_id` is
    /// also redeemed there so concurrent use or replay across `renet` and WebSocket is rejected.
    pub fn redeem(
        &mut self,
        ticket: &TicketBytes,
        policy: &AdmissionPolicy,
        ledger: Option<&mut AdmissionLedger>,
        now_secs: u64,
    ) -> Result<(PeerIdentity, TicketHash), AdmissionError> {
        self.prune(now_secs);
        let hash = TicketHash::of(ticket);
        let Some(entry) = self.entries.get_mut(&hash) else {
            return Err(AdmissionError::InvalidTicket);
        };
        match entry.state {
            TicketState::Active => return Err(AdmissionError::ConcurrentUse),
            TicketState::Disconnected => return Err(AdmissionError::Replayed),
            TicketState::Issued => {}
        }
        let identity = entry.claims.to_identity();
        policy.check_room(&identity)?;
        if let Some(ledger) = ledger {
            ledger.redeem(&entry.claims, policy, now_secs)?;
        }
        entry.state = TicketState::Active;
        Ok((identity, hash))
    }

    /// Mark an active ticket as disconnected; it remains blocked until expiry.
    pub fn mark_disconnected(&mut self, hash: &TicketHash, now_secs: u64) {
        self.prune(now_secs);
        if let Some(entry) = self.entries.get_mut(hash) {
            entry.state = TicketState::Disconnected;
        }
    }
}

/// Thread-safe handle to a [`TicketStore`].
///
/// Lock order invariant: always lock `SharedTicketStore` before [`SharedAdmissionLedger`].
#[derive(Clone, Debug)]
pub struct SharedTicketStore(Arc<Mutex<TicketStore>>);

impl SharedTicketStore {
    pub fn new(max_entries: usize) -> Self {
        Self(Arc::new(Mutex::new(TicketStore::new(max_entries))))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TicketStore> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn register(&self, ticket: &TicketBytes, claims: EfadClaims, now_secs: u64) -> Result<TicketHash, AdmissionError> {
        self.lock().register(ticket, claims, now_secs)
    }

    pub fn register_hash(&self, hash: TicketHash, claims: EfadClaims, now_secs: u64) -> Result<(), AdmissionError> {
        self.lock().register_hash(hash, claims, now_secs)
    }

    pub fn redeem_with_ledger(
        &self,
        ticket: &TicketBytes,
        policy: &AdmissionPolicy,
        ledger: Option<&SharedAdmissionLedger>,
        now_secs: u64,
    ) -> Result<(PeerIdentity, TicketHash), AdmissionError> {
        let mut store = self.lock();
        match ledger {
            Some(shared_ledger) => {
                let mut ledger_guard = shared_ledger.lock();
                store.redeem(ticket, policy, Some(&mut ledger_guard), now_secs)
            }
            None => store.redeem(ticket, policy, None, now_secs),
        }
    }

    pub fn mark_disconnected(&self, hash: &TicketHash, now_secs: u64) {
        self.lock().mark_disconnected(hash, now_secs);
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

impl Default for SharedTicketStore {
    fn default() -> Self {
        Self::new(DEFAULT_LEDGER_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(id: u8, room_id: u64, expires_at: u64) -> EfadClaims {
        EfadClaims { admission_id: [id; ADMISSION_ID_LEN], account_id: u64::from(id) + 100, room_id, expires_at }
    }

    #[test]
    fn hashed_store_redacts_and_blocks_replay_concurrent_wrong_room_and_full() {
        let mut store = TicketStore::new(2);
        let mut ledger = AdmissionLedger::new(4);
        let t1 = TicketBytes::from_bytes([0x21; 32]);
        let t2 = TicketBytes::from_bytes([0x22; 32]);
        let t3 = TicketBytes::from_bytes([0x23; 32]);
        let forged = TicketBytes::from_bytes([0x99; 32]);

        let h1 = store.register(&t1, claims(1, 3, 100), 50).unwrap();
        assert!(!format!("{h1:?}").contains("21"));
        store.register(&t2, claims(2, 3, 100), 50).unwrap();
        assert_eq!(store.register(&t3, claims(3, 3, 100), 50), Err(AdmissionError::LedgerFull));

        assert_eq!(store.redeem(&forged, &AdmissionPolicy::for_room(3), Some(&mut ledger), 51), Err(AdmissionError::InvalidTicket));
        assert_eq!(store.redeem(&t1, &AdmissionPolicy::for_room(9), Some(&mut ledger), 51), Err(AdmissionError::WrongRoom));

        let (id1, got_hash) = store.redeem(&t1, &AdmissionPolicy::for_room(3), Some(&mut ledger), 52).unwrap();
        assert_eq!(got_hash, h1);
        assert_eq!(id1.authorized_room, Some(3));
        assert_eq!(store.redeem(&t1, &AdmissionPolicy::for_room(3), Some(&mut ledger), 53), Err(AdmissionError::ConcurrentUse));

        store.mark_disconnected(&h1, 54);
        ledger.mark_disconnected(id1.admission_id, 54);
        assert_eq!(store.redeem(&t1, &AdmissionPolicy::for_room(3), Some(&mut ledger), 55), Err(AdmissionError::Replayed));

        // After expiry, capacity opens up and old ticket is rejected.
        assert_eq!(store.redeem(&t1, &AdmissionPolicy::for_room(3), Some(&mut ledger), 100), Err(AdmissionError::InvalidTicket));
        store.register(&t3, claims(3, 3, 150), 100).unwrap();
        assert_eq!(store.len(), 1);
    }
}

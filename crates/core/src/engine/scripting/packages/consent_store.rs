//! Host-owned approval history and storage for consent requests.

use std::collections::{BTreeMap, BTreeSet};

use efeengine_platform::fs::{Key, UserStorage};
use efeengine_platform::{Bytes, ErrorKind, Request};
use efemod::ModInspection;
use serde::{Deserialize, Serialize};

use super::consent_request::{
    self, ConsentAnswer, ConsentContext, ConsentLibrary, ConsentLimits, ConsentRequest, History, consent_plain_text,
};
use super::{ApprovalPolicy, BoundConsent, ConsentError, Grant, MAX_CONSENT_BYTES, ModPolicy, ModRequest, NativeMode};
use crate::engine::Engine;
use crate::mods::LoadInput;
use crate::scripting::{ModuleId, ScriptError};

/// The maximum size of an encoded store, in bytes.
pub const MAX_APPROVAL_STORE_BYTES: usize = 4 * 1024 * 1024;

/// Message to show when removing a native approval.
pub const REVOCATION_WARNING: &str = "Native code that already ran cannot be undone. You may need to restart the game.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    version: String,
    permission_ids: Vec<String>,
    libraries: Vec<ConsentLibrary>,
    dependency_requirements: BTreeMap<String, String>,
    limits: Option<ConsentLimits>,
    approval: Option<String>,
    denied_hash: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    checksum: String,
    payload: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    game_id: String,
    records: Vec<Record>,
}

/// Why a consent store could not be loaded or saved. Treat all errors as requiring review.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The store could not be read or written.
    #[error(transparent)]
    Io(#[from] efeengine_platform::Error),
    /// The store is larger than the codec allows.
    #[error("approval store exceeds the size limit")]
    TooLarge,
    /// The store uses a format this game cannot read.
    #[error("unknown approval store version {0}")]
    UnknownVersion(u32),
    /// The store is malformed, has an invalid integrity checksum, or contains inconsistent records.
    #[error("damaged approval store")]
    Damaged,
    /// The store is for a different game id.
    #[error("approval store belongs to another game")]
    WrongGame,
    /// More than one record was found for a mod id.
    #[error("duplicate mod id in approval store")]
    Duplicate,
    /// The supplied decision could not be saved.
    #[error(transparent)]
    Consent(#[from] ConsentError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    record: Record,
    approval: Option<BoundConsent>,
}

/// Game-owned decision history. Use a trusted, per-game config location outside the mods folder.
/// Persistent mutation methods merge the latest on-disk snapshot. Serialize writers across
/// processes and await or finish each write before starting another one.
#[derive(Clone, Debug)]
pub struct ConsentStore {
    game_id: String,
    entries: BTreeMap<String, Entry>,
    revision: u64,
}

impl ConsentStore {
    /// Starts with no hosted decisions for this game.
    pub fn new(game_id: impl Into<String>) -> Self {
        Self { game_id: game_id.into(), entries: BTreeMap::new(), revision: 0 }
    }

    /// Opens a versioned snapshot. On error use a new, empty store for displaying requests.
    pub fn open(game_id: impl Into<String>, bytes: &[u8]) -> Result<Self, StoreError> {
        let mut store = Self::new(game_id);
        store.refresh(bytes)?;
        Ok(store)
    }

    /// Applies a freshly read snapshot. A rejected snapshot clears visible decisions.
    pub fn refresh(&mut self, bytes: &[u8]) -> Result<bool, StoreError> {
        match decode(&self.game_id, bytes) {
            Ok(entries) => Ok(self.replace_entries(entries)),
            Err(error) => {
                self.replace_entries(BTreeMap::new());
                Err(error)
            }
        }
    }

    fn replace_entries(&mut self, entries: BTreeMap<String, Entry>) -> bool {
        if self.entries == entries {
            return false;
        }
        self.entries = entries;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Revision of decisions visible to this instance. Poll after mutating or refreshing.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Saved approvals, sorted by mod id. These may be stale for current content.
    pub fn list(&self) -> impl Iterator<Item = &BoundConsent> {
        self.entries.values().filter(|e| e.record.denied_hash.is_none()).filter_map(|e| e.approval.as_ref())
    }

    /// Looks up a saved approval. Use a fresh request to check whether it still applies.
    pub fn get(&self, id: &str) -> Option<&BoundConsent> {
        let entry = self.entries.get(id)?;
        entry.record.denied_hash.is_none().then_some(entry.approval.as_ref()).flatten()
    }

    /// Looks up the approval for this exact package digest. The loader still verifies the request,
    /// dependencies and selected library.
    pub fn get_for_content(&self, id: &str, digest: &[u8; 32]) -> Option<&BoundConsent> {
        self.get(id).filter(|approval| &approval.package_hash == digest)
    }

    /// Prepares a request from pure inspection and this game's decision history.
    pub fn request(&self, inspection: &ModInspection, context: ConsentContext<'_>) -> Result<ConsentRequest, ConsentError> {
        if self.game_id != context.game_id {
            return Err(ConsentError::GameMismatch {
                mod_id: consent_plain_text(&inspection.manifest.id),
                expected: self.game_id.clone(),
                found: context.game_id.to_owned(),
            });
        }
        let history = self.entries.get(&inspection.manifest.id).map(|entry| History {
            approval: entry.approval.as_ref(),
            version: &entry.record.version,
            denied_hash: entry.record.denied_hash,
            permission_ids: &entry.record.permission_ids,
            libraries: &entry.record.libraries,
            dependency_requirements: &entry.record.dependency_requirements,
            limits: entry.record.limits.as_ref(),
        });
        Ok(consent_request::build(inspection, context, history))
    }

    /// Saves a validated answer to the in-memory history. Use [Self::save_at] for persistent game storage.
    pub fn save(&mut self, answer: ConsentAnswer) -> Result<(), ConsentError> {
        if self.game_id != answer.game_id {
            return Err(ConsentError::GameMismatch { mod_id: answer.id, expected: self.game_id.clone(), found: answer.game_id });
        }
        let id = answer.id;
        let entry = if let Some(approval) = answer.approval {
            let encoded = approval.encode()?;
            Entry {
                record: Record {
                    id: id.clone(),
                    version: answer.version,
                    permission_ids: answer.permissions.into_iter().map(|p| p.id).collect(),
                    libraries: answer.libraries,
                    dependency_requirements: answer.dependency_requirements,
                    limits: Some(answer.limits),
                    approval: Some(encoded),
                    denied_hash: None,
                },
                approval: Some(approval),
            }
        } else {
            let mut entry = self.entries.get(&id).cloned().unwrap_or_else(|| Entry {
                record: Record {
                    id: id.clone(),
                    version: "—".into(),
                    permission_ids: vec![],
                    libraries: vec![],
                    dependency_requirements: BTreeMap::new(),
                    limits: None,
                    approval: None,
                    denied_hash: None,
                },
                approval: None,
            });
            entry.record.denied_hash = Some(answer.package_hash);
            entry
        };
        if self.entries.get(&id) != Some(&entry) {
            self.entries.insert(id, entry);
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(())
    }

    /// Forgets this mod's approval and denial history. Persist the resulting snapshot.
    pub fn revoke(&mut self, id: &str) -> bool {
        if self.entries.remove(id).is_none() {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Encodes version 1 as UTF-8 JSON. Approval strings contain standalone versioned
    /// [BoundConsent] records.
    pub fn encode(&self) -> Result<Vec<u8>, StoreError> {
        let payload = serde_json::to_string(&Payload {
            game_id: self.game_id.clone(),
            records: self.entries.values().map(|e| e.record.clone()).collect(),
        })
        .map_err(|_| StoreError::Damaged)?;
        encode_snapshot(payload)
    }

    /// Re-reads the store from a trusted game storage key. Missing means a fresh store.
    pub async fn load_at(&mut self, storage: &dyn UserStorage, key: &Key) -> Result<bool, StoreError> {
        self.apply_read(storage.read(key)?.await)
    }

    /// Saves an answer (including denials) after merging the latest store from game storage.
    pub async fn save_at(&mut self, storage: &dyn UserStorage, key: &Key, answer: ConsentAnswer) -> Result<(), StoreError> {
        self.load_at(storage, key).await?;
        let mut next = self.clone();
        next.save(answer)?;
        storage.write(key, next.encode()?.into())?.await?;
        self.replace_entries(next.entries);
        Ok(())
    }

    /// Revokes the decision in game storage, incorporating other completed writes.
    pub async fn revoke_at(&mut self, storage: &dyn UserStorage, key: &Key, id: &str) -> Result<bool, StoreError> {
        self.load_at(storage, key).await?;
        let mut next = self.clone();
        if !next.revoke(id) {
            return Ok(false);
        }
        storage.write(key, next.encode()?.into())?.await?;
        Ok(self.replace_entries(next.entries))
    }

    fn apply_read(&mut self, read: efeengine_platform::Result<Bytes>) -> Result<bool, StoreError> {
        match read {
            Ok(bytes) => self.refresh(&bytes),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(self.replace_entries(BTreeMap::new())),
            Err(e) => {
                self.replace_entries(BTreeMap::new());
                Err(if e.kind == ErrorKind::TooLarge { StoreError::TooLarge } else { StoreError::Io(e) })
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl ConsentStore {
    /// Re-reads the versioned store from an explicit file in the player's config directory.
    pub fn load_file(&mut self, path: &std::path::Path) -> Result<bool, StoreError> {
        self.apply_read(efeengine_platform::fs::native::read(path, MAX_APPROVAL_STORE_BYTES as u64))
    }

    /// Archives an invalid snapshot beside the original path, appending
    /// the supplied suffix. Call only as part of the host's explicit store recovery flow.
    pub fn archive_invalid_file(&mut self, path: &std::path::Path, suffix: &str) -> Result<std::path::PathBuf, StoreError> {
        use efeengine_platform::Error;
        use efeengine_platform::fs::native;
        const OP: &str = "consent.archive";
        match self.load_file(path) {
            Ok(_) => return Err(Error::new(ErrorKind::InvalidData, OP, "snapshot is readable").into()),
            Err(StoreError::Io(error)) => return Err(error.into()),
            Err(_) => {}
        }
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')) {
            return Err(Error::new(ErrorKind::InvalidPath, OP, "invalid archive suffix").into());
        }
        let Some(name) = path.file_name() else {
            return Err(Error::new(ErrorKind::InvalidPath, OP, "expected a store filename").into());
        };
        let mut backup = name.to_owned();
        backup.push(suffix);
        let backup = path.with_file_name(backup);
        match native::metadata(&backup) {
            Err(error) if error.kind == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(Error::new(ErrorKind::InvalidPath, OP, "archive already exists").into()),
        }
        let damaged = native::read(path, MAX_APPROVAL_STORE_BYTES as u64)?;
        native::write_atomic(&backup, &damaged)?;
        native::remove_file(path)?;
        Ok(backup)
    }

    /// Atomically saves an answer in a file, merging completed writes by another program.
    pub fn save_file(&mut self, path: &std::path::Path, answer: ConsentAnswer) -> Result<(), StoreError> {
        self.load_file(path)?;
        let mut next = self.clone();
        next.save(answer)?;
        efeengine_platform::fs::native::write_atomic(path, &next.encode()?)?;
        self.replace_entries(next.entries);
        Ok(())
    }

    /// Atomically revokes an approval in a file, merging completed writes by another program.
    pub fn revoke_file(&mut self, path: &std::path::Path, id: &str) -> Result<bool, StoreError> {
        self.load_file(path)?;
        let mut next = self.clone();
        if !next.revoke(id) {
            return Ok(false);
        }
        efeengine_platform::fs::native::write_atomic(path, &next.encode()?)?;
        Ok(self.replace_entries(next.entries))
    }
}

fn encode_snapshot(payload: String) -> Result<Vec<u8>, StoreError> {
    let checksum = blake3::hash(payload.as_bytes()).to_hex().to_string();
    let bytes = serde_json::to_vec(&Snapshot { version: 1, checksum, payload }).map_err(|_| StoreError::Damaged)?;
    if bytes.len() > MAX_APPROVAL_STORE_BYTES {
        return Err(StoreError::TooLarge);
    }
    Ok(bytes)
}

fn decode(game_id: &str, bytes: &[u8]) -> Result<BTreeMap<String, Entry>, StoreError> {
    if bytes.len() > MAX_APPROVAL_STORE_BYTES {
        return Err(StoreError::TooLarge);
    }
    let snapshot: Snapshot = serde_json::from_slice(bytes).map_err(|_| StoreError::Damaged)?;
    if snapshot.version != 1 {
        return Err(StoreError::UnknownVersion(snapshot.version));
    }
    // Canonical encoding catches damage to the envelope as well as to the checksummed payload.
    if snapshot.checksum != blake3::hash(snapshot.payload.as_bytes()).to_hex().as_str()
        || serde_json::to_vec(&snapshot).map_err(|_| StoreError::Damaged)? != bytes
    {
        return Err(StoreError::Damaged);
    }
    let payload: Payload = serde_json::from_str(&snapshot.payload).map_err(|_| StoreError::Damaged)?;
    if serde_json::to_string(&payload).map_err(|_| StoreError::Damaged)? != snapshot.payload {
        return Err(StoreError::Damaged);
    }
    if payload.game_id != game_id {
        return Err(StoreError::WrongGame);
    }
    let mut entries = BTreeMap::new();
    for record in payload.records {
        let id = &record.id;
        if id.is_empty()
            || id.len() > 64
            || !id.as_bytes()[0].is_ascii_lowercase()
            || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || record.version != consent_plain_text(&record.version)
            || record.permission_ids.iter().any(|id| *id != consent_plain_text(id))
            || record
                .libraries
                .iter()
                .any(|lib| [&lib.target, &lib.digest, &lib.full_digest].into_iter().any(|text| *text != consent_plain_text(text)))
        {
            return Err(StoreError::Damaged);
        }
        let approval = match record.approval.as_deref() {
            Some(encoded) => {
                if encoded.len() > MAX_CONSENT_BYTES {
                    return Err(StoreError::Damaged);
                }
                let approval = BoundConsent::decode(encoded.as_bytes()).map_err(|_| StoreError::Damaged)?;
                if approval.game_id != game_id || approval.mod_id != *id {
                    return Err(StoreError::Damaged);
                }
                Some(approval)
            }
            None if record.denied_hash.is_some() => None,
            None => return Err(StoreError::Damaged),
        };
        if entries.insert(id.clone(), Entry { record, approval }).is_some() {
            return Err(StoreError::Duplicate);
        }
    }
    Ok(entries)
}

/// Denies a package for which the store has no usable approval.
pub struct ReviewRequired {
    last_denied: BTreeSet<String>,
}

impl ModPolicy for ReviewRequired {
    fn grant(&mut self, request: &ModRequest<'_>) -> Result<Grant, String> {
        let reason = if self.last_denied.contains(&request.manifest.id) {
            "consent required (the last reviewed content was denied)"
        } else {
            "consent required (no approval)"
        };
        Err(reason.into())
    }
}

impl ConsentStore {
    /// Creates a fail-closed policy snapshot for the normal loader. Install a new snapshot after
    /// refreshing the store. Loading still validates package, dependency and native library bytes.
    pub fn approval_policy(&self) -> ApprovalPolicy<ReviewRequired> {
        let last_denied =
            self.entries.values().filter(|entry| entry.record.denied_hash.is_some()).map(|entry| entry.record.id.clone()).collect();
        let mut policy = ApprovalPolicy::new(ReviewRequired { last_denied });
        for approval in self.list() {
            policy.approve(approval.clone());
        }
        policy
    }
}

/// Runtime result of removing a saved decision.
#[derive(Debug)]
pub enum Revocation {
    /// The target and its dependants were unloaded in this order.
    Unloaded(Vec<ModuleId>),
    /// The target was reloaded with a separately approved portable fallback.
    Fallback,
}

impl Revocation {
    /// Warning for the player after revocation.
    pub fn warning(&self) -> &'static str {
        REVOCATION_WARNING
    }
}

/// Revokes the remembered decision and stops the module and its dependants at a safe host call
/// boundary. For a persistent store first call [ConsentStore::revoke_at] or, on native,
/// [ConsentStore::revoke_file]. Replaces the engine policy with the current store snapshot.
pub fn revoke_loaded_consent(engine: &mut Engine, store: &mut ConsentStore, id: &str) -> Result<Revocation, ScriptError> {
    revoke_or_reload(engine, store, id, None)
}

/// Revokes the remembered decision and tries an independently approved fallback for the
/// provided package. If the fallback cannot replace the running module, unloads the module and
/// its dependants. The fallback authorization only applies to this reload.
pub fn revoke_to_fallback(
    engine: &mut Engine,
    store: &mut ConsentStore,
    id: &str,
    package: &[u8],
    fallback: &BoundConsent,
) -> Result<Revocation, ScriptError> {
    let fallback = (fallback.mod_id == id
        && fallback.native_mode == NativeMode::WasmOnly
        && fallback.package_hash == *blake3::hash(package).as_bytes())
    .then_some((package, fallback));
    revoke_or_reload(engine, store, id, fallback)
}

fn revoke_or_reload(
    engine: &mut Engine,
    store: &mut ConsentStore,
    id: &str,
    fallback: Option<(&[u8], &BoundConsent)>,
) -> Result<Revocation, ScriptError> {
    store.revoke(id);
    let module = engine.scripting().module_id(id);
    let reloaded = if let (Some(_), Some((bytes, approval))) = (module, fallback) {
        engine.set_mod_policy(store.approval_policy().with_approval(approval.clone()));
        engine.reload_mod_input(LoadInput::Package { label: id, bytes }).is_ok()
    } else {
        false
    };
    engine.set_mod_policy(store.approval_policy());
    if reloaded {
        return Ok(Revocation::Fallback);
    }
    let removed = match module {
        Some(module) => engine.unload_module_and_dependents(module)?,
        None => Vec::new(),
    };
    Ok(Revocation::Unloaded(removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_checksum_cannot_hide_duplicate_mod_ids_or_oversized_stores() {
        let record = Record {
            id: "repeated".into(),
            version: "—".into(),
            permission_ids: Vec::new(),
            libraries: Vec::new(),
            dependency_requirements: BTreeMap::new(),
            limits: None,
            approval: None,
            denied_hash: Some([4; 32]),
        };
        let payload = serde_json::to_string(&Payload { game_id: "test".into(), records: vec![record.clone(), record] }).unwrap();
        let encoded = encode_snapshot(payload).unwrap();
        assert!(matches!(ConsentStore::open("test", &encoded), Err(StoreError::Duplicate)));
        assert!(matches!(ConsentStore::open("test", &vec![b'x'; MAX_APPROVAL_STORE_BYTES + 1]), Err(StoreError::TooLarge)));
    }
}

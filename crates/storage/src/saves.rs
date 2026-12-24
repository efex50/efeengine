//! [`Saves`]: named slots of a game's own data.

use std::sync::Arc;

use efeengine_platform::{Bytes, Error, ErrorKind, Result};
use serde::{Serialize, de::DeserializeOwned};

use crate::state::{Shared, slot_key};

/// Resource: small named values in the player's storage. `set` and `delete` are queued; `get`
/// returns the new value once it is stored ([`StorageEvent::Saved`](crate::StorageEvent)), and the
/// old one if the write fails.
#[derive(Clone)]
pub struct Saves(pub(crate) Arc<Shared>);

impl Saves {
    /// `Ok(None)` for an empty slot; [`NotReady`](ErrorKind::NotReady) while the slots load.
    pub fn get(&self, name: &str) -> Result<Option<Bytes>> {
        self.0.entry(&slot_key(name)?)
    }

    pub fn get_ron<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let invalid = |e: String| Error::new(ErrorKind::InvalidData, "storage.saves", format!("slot {name}: {e}"));
        let Some(data) = self.get(name)? else { return Ok(None) };
        let text = std::str::from_utf8(&data).map_err(|e| invalid(e.to_string()))?;
        ron::from_str(text).map(Some).map_err(|e| invalid(e.to_string()))
    }

    pub fn set(&self, name: &str, data: impl Into<Bytes>) -> Result<()> {
        self.0.submit(slot_key(name)?, Some(data.into())).map(drop)
    }

    pub fn set_ron<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        let text = ron::to_string(value).map_err(|e| Error::new(ErrorKind::InvalidData, "storage.saves", e.to_string()))?;
        self.set(name, text.into_bytes())
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        self.0.submit(slot_key(name)?, None).map(drop)
    }

    /// The slots that hold a value, sorted.
    pub fn names(&self) -> Result<Vec<String>> {
        self.0.slot_names()
    }
}

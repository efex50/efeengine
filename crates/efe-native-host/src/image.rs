//! Process-wide pinned image table and configurable reload limits (S9, S14).
//!
//! Once an approved native library image is opened, its OS handle is stored permanently here so
//! `dlclose` / `FreeLibrary` is never called during logical unload or engine drop. The same
//! `(target, blake3_hash)` is never mapped twice.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use efe_native_abi::NativeDescriptor;
use efeengine_core::mods::ProviderError;

use crate::ffi::AbiFns;
use crate::platform::OpenedLibrary;

/// Content identity of one mapped native library image.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ImageKey {
    pub target: String,
    pub hash: [u8; 32],
}

/// Metadata and resolved ABI entry points of a validated, pinned native library image.
pub(crate) struct MappedImage {
    pub key: ImageKey,
    pub descriptor: Arc<NativeDescriptor>,
    pub fns: AbiFns,
}

/// Snapshot of process-wide mapped native images and configured reload limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappedImageStats {
    /// Total number of images currently mapped and pinned until process exit (including images
    /// rejected after opening, because their code cannot be safely unloaded).
    pub count: usize,
    /// Total byte size of all mapped and pinned images.
    pub total_bytes: u64,
    /// Configured maximum number of mapped images allowed by this host.
    pub max_images: usize,
    /// Configured maximum total byte size of mapped images allowed by this host.
    pub max_bytes: u64,
    /// `true` once this host refused a new mapping because a limit was reached (restart required).
    pub restart_required: bool,
}

impl MappedImageStats {
    /// Returns `true` when the mapped image count or total byte size has reached the limit.
    pub fn at_limit(&self) -> bool {
        self.count >= self.max_images || self.total_bytes >= self.max_bytes
    }
}

pub(crate) enum MappedOutcome {
    Ready(Arc<MappedImage>),
    /// The library was opened (so constructors may already have run) and then failed symbol or
    /// descriptor validation. The OS handle stays pinned and future loads return this error
    /// without reopening it.
    Rejected(ProviderError),
}

pub(crate) struct ImagePool {
    entries: BTreeMap<ImageKey, MappedOutcome>,
    /// OS handles pinned until process exit so `dlclose` / `FreeLibrary` is never called.
    pinned: Vec<OpenedLibrary>,
    total_bytes: u64,
}

impl ImagePool {
    pub(crate) fn new() -> Self {
        Self { entries: BTreeMap::new(), pinned: Vec::new(), total_bytes: 0 }
    }

    pub(crate) fn count(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub(crate) fn get(&self, key: &ImageKey) -> Option<&MappedOutcome> {
        self.entries.get(key)
    }

    pub(crate) fn contains(&self, key: &ImageKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Checks whether mapping one additional image of `add_bytes` stays within the configured limits.
    pub(crate) fn check_limit(&self, add_bytes: u64, max_images: usize, max_bytes: u64) -> Result<(), ProviderError> {
        let next_count = self.entries.len().saturating_add(1);
        let next_bytes = self.total_bytes.saturating_add(add_bytes);
        if next_count > max_images || next_bytes > max_bytes {
            return Err(ProviderError::BudgetExceeded(format!(
                "native image limit reached (currently {}/{max_images} images, {}/{max_bytes} bytes; adding {add_bytes} bytes); restart the game to load new native mod versions",
                self.entries.len(),
                self.total_bytes
            )));
        }
        Ok(())
    }

    /// Pins `lib` permanently and charges `size` bytes before any post-open validation runs.
    pub(crate) fn pin_opened(&mut self, lib: OpenedLibrary, size: u64) {
        self.pinned.push(lib);
        self.total_bytes = self.total_bytes.saturating_add(size);
    }

    pub(crate) fn pinned_last(&self) -> Option<&OpenedLibrary> {
        self.pinned.last()
    }

    pub(crate) fn record_ready(&mut self, image: Arc<MappedImage>) {
        self.entries.insert(image.key.clone(), MappedOutcome::Ready(image));
    }

    pub(crate) fn record_rejected(&mut self, key: ImageKey, err: ProviderError) {
        self.entries.insert(key, MappedOutcome::Rejected(err));
    }
}

/// Returns the process-global table of pinned native library images.
pub(crate) fn global_registry() -> &'static Mutex<ImagePool> {
    static REGISTRY: OnceLock<Mutex<ImagePool>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ImagePool::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_pool_limit_checks_count_and_bytes() {
        let pool = ImagePool::new();
        assert!(pool.check_limit(100, 1, 100).is_ok());
        assert!(pool.check_limit(101, 1, 100).unwrap_err().to_string().contains("restart the game"));
        assert!(pool.check_limit(1, 0, 100).unwrap_err().to_string().contains("restart the game"));
    }
}

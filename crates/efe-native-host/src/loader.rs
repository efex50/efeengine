//! `NativeHost`: the `ExternalProviderFactory` implementation that validates, stages, pins,
//! and instantiates approved native mods.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use efe_native_abi::{ABI_VERSION, EXPORT_CALL_V1, EXPORT_CREATE_V1, EXPORT_DESCRIBE_V1, EXPORT_DESTROY_V1, HashAlgorithm};
use efeengine_core::mods::{ApprovedLibrarySource, ApprovedProviderRequest, ExternalProvider, ExternalProviderFactory, ProviderError};
use efemod::native::{MAX_NATIVE_LIB_BYTES, blake3_hex};

use crate::ffi::{NativeProvider, compare_runtime_descriptor, create_instance, describe_and_validate, resolve_abi_fns};
use crate::image::{ImageKey, MappedImage, MappedImageStats, MappedOutcome, global_registry};
use crate::platform;
use crate::target;

/// Default maximum number of distinct native library images mapped during one process lifetime.
pub const DEFAULT_MAX_MAPPED_IMAGES: usize = 64;
/// Default maximum cumulative size of distinct native library images mapped during one process lifetime.
pub const DEFAULT_MAX_MAPPED_BYTES: u64 = 256 * 1024 * 1024;

/// How the host stages a verified library image before opening it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StagingMode {
    /// On Linux, use a sealed `memfd` (`F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL`)
    /// opened via `/proc/self/fd/<fd>`, falling back to the private owner-only directory only if
    /// `memfd_create` itself is refused. On macOS and Windows, use the private directory.
    #[default]
    Auto,
    /// Always write a content-addressed copy into the private owner-only staging directory.
    PrivateDir,
}

/// Configuration for [`NativeHost`] and [`crate::NativeHostPlugin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeHostConfig {
    /// Optional explicit directory for content-addressed staged images. When `None`, the host
    /// lazily creates a new unpredictable owner-only directory (only when disk staging is needed).
    pub staging_dir: Option<PathBuf>,
    /// Maximum number of distinct mapped images allowed before a restart is required.
    pub max_mapped_images: usize,
    /// Maximum cumulative byte size of mapped images allowed before a restart is required.
    pub max_mapped_bytes: u64,
    /// Staging strategy (`Auto` or `PrivateDir`).
    pub staging_mode: StagingMode,
}

impl Default for NativeHostConfig {
    fn default() -> Self {
        Self {
            staging_dir: None,
            max_mapped_images: DEFAULT_MAX_MAPPED_IMAGES,
            max_mapped_bytes: DEFAULT_MAX_MAPPED_BYTES,
            staging_mode: StagingMode::Auto,
        }
    }
}

struct HostInner {
    config: NativeHostConfig,
    limit_hit: AtomicBool,
    cached_private_dir: Mutex<Option<PathBuf>>,
}

/// Opt-in host loader implementing [`ExternalProviderFactory`] for approved format 3 native mods.
#[derive(Clone)]
pub struct NativeHost {
    inner: Arc<HostInner>,
}

impl NativeHost {
    /// Creates a new host loader with `config`.
    pub fn new(config: NativeHostConfig) -> Self {
        Self { inner: Arc::new(HostInner { config, limit_hit: AtomicBool::new(false), cached_private_dir: Mutex::new(None) }) }
    }

    /// Returns the host's configuration.
    pub fn config(&self) -> &NativeHostConfig {
        &self.inner.config
    }

    /// Returns process-wide mapped-image counts, bytes, configured limits, and restart status.
    pub fn stats(&self) -> MappedImageStats {
        let (count, total_bytes) = match global_registry().lock() {
            Ok(pool) => (pool.count(), pool.total_bytes()),
            Err(poisoned) => {
                let pool = poisoned.into_inner();
                (pool.count(), pool.total_bytes())
            }
        };
        MappedImageStats {
            count,
            total_bytes,
            max_images: self.inner.config.max_mapped_images,
            max_bytes: self.inner.config.max_mapped_bytes,
            restart_required: self.inner.limit_hit.load(Ordering::Relaxed),
        }
    }

    /// Returns whether the image identified by `(target, library_hash)` is already pinned.
    pub fn is_image_mapped(&self, target: &str, library_hash: [u8; 32]) -> bool {
        let key = ImageKey { target: target.to_string(), hash: library_hash };
        match global_registry().lock() {
            Ok(pool) => pool.contains(&key),
            Err(poisoned) => poisoned.into_inner().contains(&key),
        }
    }

    fn verify_request_metadata(request: &ApprovedProviderRequest<'_>) -> Result<(&'static str, String), ProviderError> {
        let host_target = target::check_target(request.target, &request.platform.target)?;
        if request.descriptor.abi != ABI_VERSION {
            return Err(ProviderError::InvalidRequest(format!(
                "unsupported descriptor ABI version {} (expected {ABI_VERSION})",
                request.descriptor.abi
            )));
        }
        if request.platform.hash_algorithm != HashAlgorithm::Blake3 {
            return Err(ProviderError::InvalidRequest(format!(
                "unsupported hash algorithm `{}` (expected `blake3`)",
                request.platform.hash_algorithm.as_str()
            )));
        }
        if request.platform.size == 0 || request.platform.size > MAX_NATIVE_LIB_BYTES {
            return Err(ProviderError::InvalidRequest(format!(
                "native library size {} is outside 1..={MAX_NATIVE_LIB_BYTES}",
                request.platform.size
            )));
        }
        let expected_hex = blake3::Hash::from_bytes(request.approved_library_hash).to_hex().to_string();
        if request.platform.hash != expected_hex {
            return Err(ProviderError::InvalidRequest(format!(
                "approved library hash mismatch for `{}`: approved {expected_hex}, manifest {}",
                request.target, request.platform.hash
            )));
        }
        if request.mod_id != request.descriptor.id {
            return Err(ProviderError::InvalidRequest(format!(
                "mod id mismatch: request `{}`, descriptor `{}`",
                request.mod_id, request.descriptor.id
            )));
        }
        if request.mod_version != request.descriptor.version {
            return Err(ProviderError::InvalidRequest(format!(
                "mod version mismatch: request `{}`, descriptor `{}`",
                request.mod_version, request.descriptor.version
            )));
        }
        let Some(dp) = request.descriptor.platforms.iter().find(|p| p.target == request.target) else {
            return Err(ProviderError::InvalidRequest(format!("descriptor declares no platform entry for `{}`", request.target)));
        };
        if dp.hash_algorithm != HashAlgorithm::Blake3 || dp.hash != expected_hex {
            return Err(ProviderError::InvalidRequest(format!(
                "descriptor platform `{}` hash mismatch: approved {expected_hex}, descriptor {}",
                request.target, dp.hash
            )));
        }
        let ex = &dp.abi_exports;
        if ex.describe != EXPORT_DESCRIBE_V1
            || ex.create != EXPORT_CREATE_V1
            || ex.destroy != EXPORT_DESTROY_V1
            || ex.call != EXPORT_CALL_V1
        {
            return Err(ProviderError::InvalidRequest(format!(
                "descriptor platform `{}` declares non-standard ABI v1 export names",
                request.target
            )));
        }
        Ok((host_target, expected_hex))
    }

    fn verify_embedded_bytes(request: &ApprovedProviderRequest<'_>, expected_hex: &str, bytes: &[u8]) -> Result<(), ProviderError> {
        let found_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if found_size == 0 || found_size > MAX_NATIVE_LIB_BYTES || found_size != request.platform.size {
            return Err(ProviderError::InvalidRequest(format!(
                "embedded library size mismatch for `{}`: expected {} bytes, found {found_size} bytes",
                request.mod_id, request.platform.size
            )));
        }
        let found_hex = blake3_hex(bytes);
        if found_hex != expected_hex {
            return Err(ProviderError::InvalidRequest(format!(
                "embedded library hash mismatch for `{}`: expected {expected_hex}, found {found_hex}",
                request.mod_id
            )));
        }
        Ok(())
    }

    fn obtain_or_open_image(
        &self,
        host_target: &str,
        expected_hex: &str,
        request: &ApprovedProviderRequest<'_>,
        bytes: &[u8],
    ) -> Result<Arc<MappedImage>, ProviderError> {
        let key = ImageKey { target: host_target.to_string(), hash: request.approved_library_hash };
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

        let mut pool =
            global_registry().lock().map_err(|_| ProviderError::PrepareFailed("native image registry lock is poisoned".to_string()))?;

        if let Some(existing) = pool.get(&key) {
            return match existing {
                MappedOutcome::Ready(img) => Ok(Arc::clone(img)),
                MappedOutcome::Rejected(err) => Err(err.clone()),
            };
        }

        if let Err(err) = pool.check_limit(size, self.inner.config.max_mapped_images, self.inner.config.max_mapped_bytes) {
            self.inner.limit_hit.store(true, Ordering::Relaxed);
            return Err(err);
        }

        let lib = platform::stage_and_open(
            self.inner.config.staging_mode,
            self.inner.config.staging_dir.as_deref(),
            &self.inner.cached_private_dir,
            expected_hex,
            bytes,
        )?;
        // Pin immediately before resolving symbols or calling `describe_v1`: once opened, constructors
        // have already run, so `dlclose`/`FreeLibrary` must never be invoked even on later failure.
        pool.pin_opened(lib, size);
        let opened_ref = pool.pinned_last().ok_or_else(|| ProviderError::PrepareFailed("internal image pinning error".to_string()))?;

        // SAFETY: `opened_ref` was just appended to `pool.pinned`, which never pops or drops.
        let fns = match unsafe { resolve_abi_fns(opened_ref) } {
            Ok(f) => f,
            Err(err) => {
                pool.record_rejected(key, err.clone());
                return Err(err);
            }
        };

        let runtime_desc = match describe_and_validate(&fns) {
            Ok(d) => Arc::new(d),
            Err(err) => {
                pool.record_rejected(key, err.clone());
                return Err(err);
            }
        };

        let image = Arc::new(MappedImage { key, descriptor: runtime_desc, fns });
        pool.record_ready(Arc::clone(&image));
        Ok(image)
    }
}

impl ExternalProviderFactory for NativeHost {
    fn host_target(&self) -> Option<&str> {
        target::host_target().ok()
    }

    fn prepare(&self, request: &ApprovedProviderRequest<'_>) -> Result<Box<dyn ExternalProvider>, ProviderError> {
        let (host_target, expected_hex) = Self::verify_request_metadata(request)?;

        let owned_external;
        let bytes: &[u8] = match request.source {
            ApprovedLibrarySource::Embedded(raw) => {
                if !matches!(request.platform.library, efemod::native::LibraryLocation::Embedded { .. }) {
                    return Err(ProviderError::InvalidRequest(format!("platform `{}` is declared external, not embedded", request.target)));
                }
                Self::verify_embedded_bytes(request, &expected_hex, raw)?;
                raw
            }
            ApprovedLibrarySource::ExternalDir(dir) => {
                owned_external = platform::read_external_once(dir, request.platform, request.approved_library_hash)?;
                &owned_external
            }
        };

        // Reject wrong OS, architecture, or non-library binaries before staging or opening anything.
        target::check_binary_header(bytes)?;

        let image = self.obtain_or_open_image(host_target, &expected_hex, request, bytes)?;

        // Check full semantic descriptor compatibility BEFORE creating a state instance.
        compare_runtime_descriptor(request.descriptor, &image.descriptor)?;

        let state = create_instance(&image.fns)?;
        Ok(Box::new(NativeProvider::new(image, state)))
    }
}

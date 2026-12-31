//! macOS staging and loading.
//!
//! # Remaining platform limitation
//! macOS provides neither `memfd_create` nor `fdlopen`: `dlopen` takes a pathname. This loader
//! creates the content-addressed `.dylib` inside an owner-only (`0o700`) directory, restricts the
//! file to `0o500`, verifies ownership / link count / permissions and re-hashes the opened file
//! descriptor, and holds that descriptor open across `dlopen(..., RTLD_NOW | RTLD_LOCAL)`. Other
//! unprivileged OS users cannot modify the directory or file, though a process running as the
//! **same OS user** (or root) could still unlink and replace the pathname in the narrow window
//! between re-hashing and `dlopen`. Transitive Mach-O dependencies (`@rpath`, `@loader_path`,
//! system frameworks) are also resolved by `dyld` (S5).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use efeengine_core::mods::ProviderError;
use libloading::os::unix::Library;

use super::unix;

pub(super) fn stage_and_open(
    explicit_dir: Option<&Path>,
    cached_dir: &Mutex<Option<PathBuf>>,
    hash_hex: &str,
    bytes: &[u8],
) -> Result<Library, ProviderError> {
    let (full_path, ro_file) = unix::stage_in_private_dir(explicit_dir, cached_dir, hash_hex, ".dylib", bytes)?;
    let lib = unix::open_via_libloading(&full_path)?;
    drop(ro_file);
    Ok(lib)
}

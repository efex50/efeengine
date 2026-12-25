//! GLB bytes -> [`ImportedModel`]. No files, no URIs, no GPU. Not implemented yet.

use crate::contract::{ImportError, ImportErrorKind, ImportLimits, ImportedModel, Location};

/// Validate and decode one binary glTF 2.0 file. Safe on hostile input: everything is checked
/// against `limits` and the file's own bounds before the `gltf` crate sees it.
pub fn import_glb(_bytes: &[u8], _limits: &ImportLimits) -> Result<ImportedModel, ImportError> {
    Err(ImportError::new(Location::File, ImportErrorKind::NotImplemented("import_glb")))
}

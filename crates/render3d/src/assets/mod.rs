//! CPU assets: handles, revisions and loading. Not implemented yet.
//!
//! Handles are nonzero ids, never reused while the store lives. A published revision is
//! immutable; a failed replacement keeps the previous one. Removing cancels pending work.

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_platform::fs::{AssetStore, Key};

use crate::components::MaterialHandle;
use crate::contract::{AssetError, AssetSnapshot, ImportLimits, ImportWarning, MaterialAsset};

#[derive(Clone, Debug)]
pub enum AssetState {
    Loading,
    Ready {
        revision: u64,
    },
    /// No revision is available. (A failed replacement leaves the state `Ready`.)
    Failed(Arc<AssetError>),
}

/// Resource: the models and materials of the game.
#[derive(Debug)]
pub struct Assets3D {
    limits: ImportLimits,
    budget: u64,
    snapshot: Arc<AssetSnapshot>,
}

impl Default for Assets3D {
    /// The [`trusted`](ImportLimits::trusted) limits: what a game adds is its own content.
    fn default() -> Self {
        Self { limits: ImportLimits::trusted(), budget: u64::MAX, snapshot: Arc::default() }
    }
}

impl Assets3D {
    /// The limits of the following imports.
    pub fn limits(&self) -> &ImportLimits {
        &self.limits
    }

    /// Set [`ImportLimits::untrusted`] before loading files that did not ship with the game.
    pub fn set_limits(&mut self, limits: ImportLimits) {
        self.limits = limits;
    }

    /// Cap on the decoded models kept (`Render3DSettings::max_asset_bytes`).
    pub fn set_budget(&mut self, bytes: u64) {
        self.budget = bytes;
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// Import `bytes` (an embedded model) now.
    pub fn add_glb(&mut self, _bytes: &[u8]) -> Result<MeshHandle, AssetError> {
        Err(AssetError::NotImplemented("Assets3D::add_glb"))
    }

    /// Load `key` from `store` over the following updates.
    pub fn request_glb(&mut self, _store: Arc<dyn AssetStore>, _key: Key) -> Result<MeshHandle, AssetError> {
        Err(AssetError::NotImplemented("Assets3D::request_glb"))
    }

    /// A new revision of a model. On error the previous one stays.
    pub fn replace_glb(&mut self, _handle: MeshHandle, _bytes: &[u8]) -> Result<(), AssetError> {
        Err(AssetError::NotImplemented("Assets3D::replace_glb"))
    }

    /// A material without images, for [`MaterialHandle`] overrides.
    pub fn add_material(&mut self, _material: MaterialAsset) -> Result<MaterialHandle, AssetError> {
        Err(AssetError::NotImplemented("Assets3D::add_material"))
    }

    pub fn state(&self, _handle: MeshHandle) -> Option<&AssetState> {
        None
    }

    /// The warnings of the import of the current revision.
    pub fn warnings(&self, _handle: MeshHandle) -> &[ImportWarning] {
        &[]
    }

    /// `false` if there was no such model.
    pub fn remove(&mut self, _handle: MeshHandle) -> bool {
        false
    }

    /// `false` if there was no such material.
    pub fn remove_material(&mut self, _handle: MaterialHandle) -> bool {
        false
    }

    /// What is ready now. The same `Arc` until something changes.
    pub fn snapshot(&self) -> Arc<AssetSnapshot> {
        self.snapshot.clone()
    }
}

/// The system that advances pending requests; the plugin adds it to `PreUpdate`. The streams it
/// reads live in the closure (they are not `Sync`, resources must be).
pub fn loading_system() -> impl FnMut(&mut Ctx<'_>) + 'static {
    |_| {}
}

//! One view: resolve assets, expand model parts into instances, sort, batch and pick lights.
//! CPU only. Not implemented yet.

use efeengine_core::render::{CameraView, MeshInstance};

use crate::contract::{PrepareError, PreparedView, Scene3DFrame};

/// Buffers and warn-once latches kept between frames.
#[derive(Debug, Default)]
pub struct PrepareScratch {}

/// Turn one window's camera and meshes into draws. Deterministic: batches are ordered by
/// pipeline, material, geometry, and instances within one by entity id and part index.
pub fn prepare_view(
    _camera: &CameraView,
    _meshes: &[MeshInstance],
    _scene: &Scene3DFrame,
    _scratch: &mut PrepareScratch,
) -> Result<PreparedView, PrepareError> {
    Err(PrepareError::NotImplemented("prepare_view"))
}

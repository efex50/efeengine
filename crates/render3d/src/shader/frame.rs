//! Per-frame immutable snapshot of enabled, authorized shaders (design section 2).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::registry::ShaderReporter;
use super::types::{ShaderId, ShaderParams};
use super::validate::ValidatedShader;

/// One active shader handed to the renderer for a frame.
#[derive(Clone, Debug)]
pub struct ShaderDraw {
    pub id: ShaderId,
    pub revision: u64,
    pub source: Arc<ValidatedShader>,
    pub params: ShaderParams,
}

/// Snapshot produced by [`ShaderRegistry::snapshot`](super::ShaderRegistry::snapshot).
#[derive(Clone, Debug, Default)]
pub struct ShaderFrame {
    /// Sorted by `(order, stable_owner_name, local_name)`.
    pub effects: Vec<ShaderDraw>,
    /// Keyed by standalone `MaterialHandle::id`.
    pub materials: BTreeMap<u32, ShaderDraw>,
    /// Weak channel back to the originating [`ShaderRegistry`](super::ShaderRegistry).
    pub(crate) reporter: Option<ShaderReporter>,
}

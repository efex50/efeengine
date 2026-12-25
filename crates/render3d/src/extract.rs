//! World -> [`Scene3DFrame`](crate::contract::Scene3DFrame), attached to `Frame3D.data` of the
//! main and the secondary windows. Not implemented yet.

use efeengine_core::prelude::*;

/// Runs in `RenderExtract` after the core extraction (`order::USER + 100`). It must not drain or
/// consume `TextureChanges`: the asset snapshot is all the renderer needs.
pub fn scene_extract(_cx: &mut Ctx<'_>) {}

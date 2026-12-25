//! The forward renderer in the engine's `Renderer3D` slot. Not implemented yet.

use efeengine_core::render::{Frame3D, Gpu, Renderer3D, Target, TextureChanges};

use crate::settings::Diagnostics;

/// Draws the [`Scene3DFrame`](crate::contract::Scene3DFrame) of each window: one pass with a
/// depth buffer, before the 2D pass.
#[derive(Debug)]
pub struct ForwardRenderer {
    diagnostics: Diagnostics,
}

impl ForwardRenderer {
    pub fn new(diagnostics: Diagnostics) -> Self {
        Self { diagnostics }
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }
}

impl Renderer3D for ForwardRenderer {
    fn init(&mut self, _gpu: &Gpu<'_>) {}

    fn resize(&mut self, _gpu: &Gpu<'_>) {}

    // The dispatcher expects the target to be initialised by this call: once something installs
    // the renderer it must at least clear to the camera's colour, also when preparation fails.
    fn render(&mut self, _gpu: &Gpu<'_>, _target: &Target<'_>, _frame: &Frame3D, _textures: &TextureChanges) {}
}

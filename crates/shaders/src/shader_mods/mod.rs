//! Mod loader integration and `engine.shader` v1 script bridge (design sections 2, 4, 5 and 9).
//! Gated behind the `mods` feature.

mod handler;
mod manifest;
mod scripting;
mod state;

use efeengine_core::prelude::Engine;

use crate::shader::ShaderRegistry;

use state::ShaderModState;
pub use state::{NS, NS_VERSION, OWNER};

/// Register the `engine.shader` v1 namespace and install the `shaders/` mod asset handler.
pub(crate) fn install(engine: &mut Engine, registry: ShaderRegistry) -> Result<(), String> {
    let state = ShaderModState::new(registry);
    scripting::register(engine, state.clone())?;
    engine.add_asset_handler(handler::ShaderAssetHandler::new(state));
    Ok(())
}

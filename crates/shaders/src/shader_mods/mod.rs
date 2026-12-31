//! Mod loader integration and `engine.shader` v2 script bridge (design sections 2, 4, 5 and 9).
//! Gated behind the `mods` feature.

mod handler;
mod manifest;
mod png;
mod scripting;
mod state;

use efeengine_core::prelude::{Ctx, Engine, Stage, order};
use efeengine_core::render::Textures;

use crate::shader::ShaderRegistry;

use state::ShaderModState;
pub use state::{NS, NS_VERSION, OWNER};

/// Register the `engine.shader` v2 namespace and install the `shaders/` mod asset handler.
pub(crate) fn install(engine: &mut Engine, registry: ShaderRegistry) -> Result<(), String> {
    let state = ShaderModState::new(registry);
    if let Some(textures) = engine.resources().get::<Textures>() {
        state.sync_live_textures(&textures);
    }
    let sync_state = state.clone();
    engine
        .add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
            if let Some(textures) = cx.resources.get::<Textures>() {
                sync_state.sync_live_textures(&textures);
            }
        })
        .name("shaders_sync_live_textures")
        .order(order::INPUT + 29);
    scripting::register(engine, state.clone())?;
    engine.add_asset_handler(handler::ShaderAssetHandler::new(state));
    Ok(())
}

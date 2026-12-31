//! [`Text2DPlugin`]: installs [`WorldTextCache`] and the `engine.text2d` script namespace, and
//! extracts visible [`WorldText`](crate::WorldText) entities into `Quads2D` in
//! `Stage::RenderExtract`.

use efeengine_core::prelude::{Ctx, Engine, Plugin, Stage, order};
use efeengine_core::render::{Quads2D, RenderFrame, Textures};

use crate::cache::WorldTextCache;

/// Registered name of the `PreUpdate` script op pump system (`order::PHYSICS - 1`).
pub const SCRIPT_PUMP_SYSTEM: &str = "text2d_script_pump";
/// Registered name of the `Stage::RenderExtract` quad push system (`order::USER + 60`).
pub const EXTRACT_SYSTEM: &str = "text2d_extract";

/// Opt-in plugin that renders [`WorldText`](crate::WorldText) components through `Quads2D` at rank
/// `20`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Text2DPlugin;

impl Plugin for Text2DPlugin {
    fn name(&self) -> &str {
        "efeengine-text2d"
    }

    fn build(&self, engine: &mut Engine) {
        engine.insert_resource(WorldTextCache::new());
        let scripts = crate::scripting::register(engine);

        if let Some(s) = scripts {
            engine
                .add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
                    crate::scripting::pump(&s, cx);
                })
                .order(order::PHYSICS - 1)
                .name(SCRIPT_PUMP_SYSTEM);
        }

        // Swap out the cache, RenderFrame, Textures, and Quads2D briefly so Rust sees disjoint
        // mutable borrows without allocating on steady frames.
        let mut parked_quads = Quads2D::default();
        let mut parked_cache = WorldTextCache::new();
        let mut parked_frame = RenderFrame::default();
        let mut parked_textures = Textures::default();

        engine
            .add_system(Stage::RenderExtract, move |cx: &mut Ctx<'_>| {
                let Some(cache_slot) = cx.resources.get_mut::<WorldTextCache>() else { return };
                std::mem::swap(cache_slot, &mut parked_cache);

                let has_frame = if let Some(frame_slot) = cx.resources.get_mut::<RenderFrame>() {
                    std::mem::swap(frame_slot, &mut parked_frame);
                    true
                } else {
                    false
                };
                let has_textures = if let Some(tex_slot) = cx.resources.get_mut::<Textures>() {
                    std::mem::swap(tex_slot, &mut parked_textures);
                    true
                } else {
                    false
                };
                let has_quads = if let Some(quad_slot) = cx.resources.get_mut::<Quads2D>() {
                    std::mem::swap(quad_slot, &mut parked_quads);
                    true
                } else {
                    false
                };

                if has_frame && has_quads {
                    let tex_opt = if has_textures { Some(&mut parked_textures) } else { None };
                    parked_cache.extract_frame(cx.world, &mut parked_frame, tex_opt, &mut parked_quads);
                }

                if has_quads && let Some(quad_slot) = cx.resources.get_mut::<Quads2D>() {
                    std::mem::swap(quad_slot, &mut parked_quads);
                }
                if has_textures && let Some(tex_slot) = cx.resources.get_mut::<Textures>() {
                    std::mem::swap(tex_slot, &mut parked_textures);
                }
                if has_frame && let Some(frame_slot) = cx.resources.get_mut::<RenderFrame>() {
                    std::mem::swap(frame_slot, &mut parked_frame);
                }
                if let Some(cache_slot) = cx.resources.get_mut::<WorldTextCache>() {
                    std::mem::swap(cache_slot, &mut parked_cache);
                }
            })
            .order(order::USER + 60)
            .name(EXTRACT_SYSTEM);
    }
}

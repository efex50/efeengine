//! [`Particles2DPlugin`]: registers [`ParticleEmitter2D`], installs [`Particles2D`] and the
//! `engine.particles2d` script namespace, steps in `PostUpdate`, and pushes culled batches into
//! `Quads2D` in `Stage::RenderExtract`.

use efeengine_core::prelude::{Ctx, Engine, Plugin, Stage, order};
use efeengine_core::render::{Quads2D, RenderFrame};

use crate::component::ParticleEmitter2D;
use crate::pool::Particles2D;

/// Registered name of the `PreUpdate` script op pump system (`order::PHYSICS - 1`).
pub const SCRIPT_PUMP_SYSTEM: &str = "particles2d_script_pump";
/// Registered name of the `PostUpdate` particle simulation system (`order::TRANSFORM + 10`).
pub const STEP_SYSTEM: &str = "particles2d_step";
/// Registered name of the `Stage::RenderExtract` quad push system (`order::USER + 50`).
pub const EXTRACT_SYSTEM: &str = "particles2d_extract";

/// Opt-in plugin that enables CPU-simulated 2D particle emitters drawn through `Quads2D`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Particles2DPlugin;

impl Plugin for Particles2DPlugin {
    fn name(&self) -> &str {
        "efeengine-particles"
    }

    fn build(&self, engine: &mut Engine) {
        let _ = engine.register::<ParticleEmitter2D>();
        engine.insert_resource(Particles2D::new());
        let scripts = crate::scripting::register(engine);

        if let Some(s) = scripts.clone() {
            engine
                .add_system(Stage::PreUpdate, move |cx: &mut Ctx<'_>| {
                    crate::scripting::pump(&s, cx);
                })
                .order(order::PHYSICS - 1)
                .name(SCRIPT_PUMP_SYSTEM);
        }

        let step_scripts = scripts;
        engine
            .add_system(Stage::PostUpdate, move |cx: &mut Ctx<'_>| {
                let dt = cx.time.delta();
                if let Some(particles) = cx.resources.get_mut::<Particles2D>() {
                    particles.step_all(cx.world, dt);
                    if let Some(s) = &step_scripts {
                        s.sync_counts(particles);
                    }
                }
            })
            .order(order::TRANSFORM + 10)
            .name(STEP_SYSTEM);

        let mut parked_quads = Quads2D::default();
        let mut cameras = Vec::new();
        let mut quad_scratch = Vec::new();
        engine
            .add_system(Stage::RenderExtract, move |cx: &mut Ctx<'_>| {
                if let Some(frame) = cx.resources.get::<RenderFrame>() {
                    crate::pool::fill_cameras_into(&frame, &mut cameras);
                } else {
                    cameras.clear();
                }
                if cameras.is_empty() {
                    return;
                }
                let Some(q_slot) = cx.resources.get_mut::<Quads2D>() else { return };
                std::mem::swap(q_slot, &mut parked_quads);
                if let Some(particles) = cx.resources.get::<Particles2D>() {
                    particles.extract_with_scratch(cx.world, &cameras, &mut quad_scratch, &mut parked_quads);
                }
                if let Some(q_slot) = cx.resources.get_mut::<Quads2D>() {
                    std::mem::swap(q_slot, &mut parked_quads);
                }
            })
            .order(order::USER + 50)
            .name(EXTRACT_SYSTEM);
    }
}

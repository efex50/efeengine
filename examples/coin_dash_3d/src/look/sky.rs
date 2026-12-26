//! A late morning: a warm sun from the front left, a blue sky and blue shadows.

use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::{DirectionalLight, Render3DSettings, ShadowLight, Sky};

/// How far the sun comes round from behind the camera, towards the left, and how high it stands.
const SUN_YAW: f32 = -0.75;
const SUN_PITCH: f32 = 0.86;
/// From the game's camera the far end of what is seen is about this far.
const SHADOW_DISTANCE: f32 = 28.0;

pub fn install(engine: &mut Engine) {
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_y(SUN_YAW) * Quat::from_rotation_x(-SUN_PITCH));
    let light = DirectionalLight { color: [1.0, 0.91, 0.76], intensity: 2.3, enabled: 1 };
    engine.world_mut().spawn((light, ShadowLight::default(), sun));

    let Some(settings) = engine.resources_mut().get_mut::<Render3DSettings>() else {
        return global_error("[coin_dash_3d] no Render3DPlugin: no sky");
    };
    settings.frame.ambient = [0.42, 0.47, 0.62];
    settings.frame.sky = Sky::Gradient { top: [0.16, 0.36, 0.76], bottom: [0.66, 0.78, 0.86] };
    settings.frame.shadows.distance = SHADOW_DISTANCE;
    settings.frame.shadows.map_size = 2048;
}

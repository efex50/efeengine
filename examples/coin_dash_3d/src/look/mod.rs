//! What the game looks like: every model is made in code, the scenery follows [`crate::level`].

mod beast;
mod decor;
mod ground;
mod hero;
mod items;
mod mesh;
mod palette;
mod props;
mod rig;
mod sky;

use efeengine_core::prelude::*;
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart, Sampler, TextureRef, Wrap};
use efeengine_render3d::{Assets3D, ShadowCaster, fixtures};

/// The player's clips.
pub const PLAYER_IDLE: u32 = 0;
pub const PLAYER_RUN: u32 = 1;
/// The enemies' clip.
pub const ENEMY_WALK: u32 = 0;
/// Ground speeds (m/s) at which the feet of [`PLAYER_RUN`] and [`ENEMY_WALK`] do not slide at
/// `AnimationPlayer::speed` 1; at another speed `v`, play at `v / speed`.
pub const PLAYER_RUN_SPEED: f32 = 4.6;
pub const ENEMY_WALK_SPEED: f32 = 2.3;

/// The models (a resource). Id 0 draws nothing, so a refused model does not stop the game.
/// Walkers face +Z at rest and stand on y = 0; the coin and the spark are centred on their origin.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// About 1.1 high, skinned: [`PLAYER_IDLE`], [`PLAYER_RUN`].
    pub player: MeshHandle,
    /// About 1.0 high, skinned: [`ENEMY_WALK`].
    pub enemy: MeshHandle,
    /// Stands upright facing +Z, about 0.6 across; the game spins it about Y.
    pub coin: MeshHandle,
    /// A bit of glitter, about 0.1 across.
    pub spark: MeshHandle,
}

/// Import the models, spawn everything that never moves (ground, border, obstacles, the sun with
/// its shadow) and set the sky, ambient light and shadow settings. Needs `Render3DPlugin`.
pub fn install(engine: &mut Engine) -> Look {
    let look = Look {
        player: add(engine, "player", &hero::model()),
        enemy: add(engine, "enemy", &beast::model()),
        coin: add(engine, "coin", &items::coin()),
        spark: add(engine, "spark", &items::spark()),
    };
    scenery(engine, "ground", &ground::model(), false);
    scenery(engine, "props", &static_model(props::mesh(), matte()), true);
    scenery(engine, "decor", &static_model(decor::mesh(), matte()), false);
    sky::install(engine);
    look
}

/// Through the GLB importer, like any model file.
fn add(engine: &mut Engine, name: &str, model: &ModelAsset) -> MeshHandle {
    let glb = fixtures::write_glb(model);
    let added = match engine.resources_mut().get_mut::<Assets3D>() {
        Some(assets) => assets.add_glb(&glb).map_err(|e| e.to_string()),
        None => Err("no Render3DPlugin".to_string()),
    };
    added.unwrap_or_else(|error| {
        global_error(&format!("[coin_dash_3d] model {name}: {error}"));
        MeshHandle { id: 0 }
    })
}

fn scenery(engine: &mut Engine, name: &str, model: &ModelAsset, casts: bool) {
    let mesh = add(engine, name, model);
    engine.world_mut().spawn((mesh, Transform3D::default(), ShadowCaster { enabled: u32::from(casts) }));
}

fn matte() -> MaterialAsset {
    MaterialAsset { metallic: 0.0, roughness: 0.92, ..MaterialAsset::default() }
}

/// `material` painted from the palette.
fn painted(material: MaterialAsset) -> MaterialAsset {
    let sampler = Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Clamp, ..Sampler::default() };
    MaterialAsset { base_image: Some(TextureRef { image: 0, sampler }), ..material }
}

/// What the walkers are made of.
fn skin_material() -> (MaterialAsset, efeengine_core::render::Image) {
    (painted(MaterialAsset { metallic: 0.0, roughness: 0.75, ..MaterialAsset::default() }), palette::image())
}

/// One mesh of one material, where it was built.
fn static_model(mesh: mesh::Mesh, material: MaterialAsset) -> ModelAsset {
    ModelAsset {
        geometries: vec![mesh.geometry()],
        nodes: vec![ModelNode { parent: None, local: efeengine_core::glam::Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![painted(material)],
        images: vec![std::sync::Arc::new(palette::image())],
        ..ModelAsset::default()
    }
}

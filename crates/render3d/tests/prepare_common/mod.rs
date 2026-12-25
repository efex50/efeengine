//! Fabricated cameras and scenes for the preparation tests: no importer, no engine.

#![allow(dead_code)]

use std::sync::Arc;

use efeengine_core::glam::{Affine3A, Mat4, Vec3};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::prelude::{Camera, MeshHandle};
use efeengine_core::render::{CameraView, MeshInstance, camera_matrices_3d};
use efeengine_render3d::contract::*;
use efeengine_render3d::fixtures;

pub const CUBE: u32 = 1;
pub const TEST_MODEL: u32 = 2;

pub fn entities(n: usize) -> Vec<Entity> {
    let mut world = World::new();
    (0..n).map(|_| world.spawn(())).collect()
}

/// At `eye`, looking along -z, 90 degrees, square, near 0.1, far 100.
pub fn camera(eye: Vec3) -> CameraView {
    let camera = Camera { fov_y: std::f32::consts::FRAC_PI_2, near: 0.1, far: 100.0, ..Camera::perspective_3d() };
    let (view, projection) = camera_matrices_3d(&camera, Affine3A::from_translation(eye), (100, 100)).unwrap();
    CameraView {
        entity: entities(1)[0],
        position: eye.truncate(),
        rotation: 0.0,
        zoom: 1.0,
        kind: camera.kind,
        target: 0,
        near: camera.near,
        far: camera.far,
        fov_y: camera.fov_y,
        clear_color: camera.clear_color,
        viewport: (100, 100),
        view: view.to_cols_array_2d(),
        projection: projection.to_cols_array_2d(),
        view_projection: (projection * view).to_cols_array_2d(),
    }
}

pub fn cube_model(material: MaterialAsset) -> ModelAsset {
    ModelAsset {
        geometries: vec![fixtures::cube()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        images: Vec::new(),
        ..ModelAsset::default()
    }
}

/// A scene holding a unit cube ([`CUBE`]) and the fixture model ([`TEST_MODEL`]).
pub fn scene() -> Scene3DFrame {
    let mut assets = AssetSnapshot::default();
    assets.models.insert(CUBE, Arc::new(PublishedModel::new(1, cube_model(MaterialAsset::default()))));
    assets.models.insert(TEST_MODEL, Arc::new(PublishedModel::new(4, fixtures::test_model())));
    Scene3DFrame { assets: Arc::new(assets), ..Scene3DFrame::default() }
}

pub fn mesh(entity: Entity, model: u32, world: Mat4) -> MeshInstance {
    MeshInstance { entity, mesh: MeshHandle { id: model }, world: world.to_cols_array_2d() }
}

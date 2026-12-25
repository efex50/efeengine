//! A small world drawn the way the game's is: camera, meshes and lights through `prepare_view`.

use std::sync::Arc;

use efeengine_core::glam::{Affine3A, Mat3, Mat4, Vec3};
use efeengine_core::hecs::{Entity, World};
use efeengine_core::prelude::{Camera, MeshHandle};
use efeengine_core::render::{CameraView, Image, MeshInstance, Renderer3D, Target, camera_matrices_3d};
use efeengine_render3d::components::AnimationPlayer;
use efeengine_render3d::contract::*;
use efeengine_render3d::prepare::PoseBuilder;
use efeengine_render3d::{ForwardRenderer, PrepareScratch, Render3DStatus, prepare_view};

use crate::harness::{Canvas, Device, Pixels};
use crate::scene::renderer;

pub const SIZE: (u32, u32) = (320, 240);

pub struct Rig {
    world: World,
    pub meshes: Vec<MeshInstance>,
    pub scene: Scene3DFrame,
    pub camera: CameraView,
    pub size: (u32, u32),
    poses: PoseBuilder,
}

pub fn camera(entity: Entity, eye: Vec3, look_at: Vec3, up: Vec3, fov_y: f32, size: (u32, u32)) -> CameraView {
    let camera = Camera { near: 0.1, far: 100.0, fov_y, ..Camera::perspective_3d() };
    let z = (eye - look_at).normalize();
    let x = up.cross(z).normalize();
    let pose = Affine3A::from_mat3_translation(Mat3::from_cols(x, z.cross(x), z), eye);
    let (view, projection) = camera_matrices_3d(&camera, pose, size).unwrap();
    CameraView {
        entity,
        position: eye.truncate(),
        rotation: 0.0,
        zoom: 1.0,
        kind: camera.kind,
        target: 0,
        near: camera.near,
        far: camera.far,
        fov_y,
        clear_color: [0.0, 0.0, 0.0, 1.0],
        viewport: size,
        view: view.to_cols_array_2d(),
        projection: projection.to_cols_array_2d(),
        view_projection: (projection * view).to_cols_array_2d(),
    }
}

impl Rig {
    pub fn new(eye: Vec3, look_at: Vec3) -> Self {
        let mut world = World::new();
        let entity = world.spawn(());
        let camera = camera(entity, eye, look_at, Vec3::Y, 0.8, SIZE);
        let mut scene = Scene3DFrame::default();
        scene.settings.shadows.distance = 30.0;
        Self { world, meshes: Vec::new(), scene, camera, size: SIZE, poses: PoseBuilder::default() }
    }

    /// Model `id`: one geometry with one material.
    pub fn model(&mut self, id: u32, geometry: Geometry, material: MaterialAsset, images: Vec<Image>) {
        let model = ModelAsset {
            geometries: vec![geometry],
            nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
            parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
            materials: vec![material],
            images: images.into_iter().map(Arc::new).collect(),
            ..ModelAsset::default()
        };
        Arc::make_mut(&mut self.scene.assets).models.insert(id, Arc::new(PublishedModel::new(1, model)));
    }

    pub fn asset(&mut self, id: u32, model: ModelAsset) {
        Arc::make_mut(&mut self.scene.assets).models.insert(id, Arc::new(PublishedModel::new(1, model)));
    }

    /// Place a rigged model and pose it, as extraction does.
    pub fn play(&mut self, id: u32, world: Mat4, player: Option<&AnimationPlayer>) -> Entity {
        let entity = self.place(id, world);
        let published = self.scene.assets.models[&id].clone();
        self.poses.add(&mut self.scene.poses, entity, id, &published, player);
        self.poses.finish(&mut self.scene.poses);
        entity
    }

    pub fn place(&mut self, model: u32, world: Mat4) -> Entity {
        let entity = self.world.spawn(());
        self.meshes.push(MeshInstance { entity, mesh: MeshHandle { id: model }, world: world.to_cols_array_2d() });
        entity
    }

    /// A directional light shining along `direction`; `casts` makes it the shadowed one.
    pub fn sun(&mut self, direction: Vec3, intensity: f32, casts: bool) {
        let entity = self.world.spawn(());
        let direction = direction.normalize().to_array();
        self.scene.lights.push(ExtractedLight { entity, color: [1.0; 3], intensity, kind: LightKind::Directional { direction } });
        if casts {
            self.scene.shadow_light = Some(entity);
        }
    }

    pub fn prepare(&self) -> PreparedView {
        prepare_view(&self.camera, &self.meshes, &self.scene, &mut PrepareScratch::default()).unwrap()
    }

    pub fn draw(&self, r: &mut ForwardRenderer, canvas: &Canvas<'_>) -> PreparedView {
        let view = self.prepare();
        r.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, self.camera.clear_color, &self.scene, &view);
        assert_eq!(r.diagnostics().status(), Render3DStatus::Ready);
        view
    }

    /// With a fresh renderer.
    pub fn render(&self, device: &Device) -> (Pixels, PreparedView) {
        let canvas = device.canvas(0, self.size);
        let mut r = renderer(&canvas);
        r.resize(&canvas.gpu());
        let view = self.draw(&mut r, &canvas);
        (canvas.read(), view)
    }

    /// The pixel a world point lands on, if it is on screen.
    pub fn pixel(&self, point: Vec3) -> Option<(u32, u32)> {
        let p = Mat4::from_cols_array_2d(&self.camera.view_projection) * point.extend(1.0);
        let (x, y) = (p.x / p.w * 0.5 + 0.5, 0.5 - p.y / p.w * 0.5);
        let inside = p.w > 0.0 && (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
        inside.then_some(((x * self.size.0 as f32) as u32, (y * self.size.1 as f32) as u32))
    }

    /// The world point of the ray through the centre of `pixel` on the plane `y = height`.
    pub fn on_floor(&self, (x, y): (u32, u32), height: f32) -> Option<Vec3> {
        let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let inverse = Mat4::from_cols_array_2d(&self.camera.view_projection).inverse();
        let near = inverse.project_point3(Vec3::new(ndc(x, self.size.0), -ndc(y, self.size.1), 0.0));
        let far = inverse.project_point3(Vec3::new(ndc(x, self.size.0), -ndc(y, self.size.1), 1.0));
        let t = (height - near.y) / (far.y - near.y);
        (t > 0.0 && t < 1.0).then(|| near.lerp(far, t))
    }
}

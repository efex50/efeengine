//! Fabricated prepared views: what `prepare_view` would hand the renderer, built directly.

use std::sync::Arc;

use efeengine_core::glam::{Affine3A, Mat3, Mat4, Vec3};
use efeengine_core::prelude::Camera;
use efeengine_core::render::{Image, Target, camera_matrices_3d};
use efeengine_render3d::ForwardRenderer;
use efeengine_render3d::contract::*;
use efeengine_render3d::settings::Diagnostics;

use crate::harness::{Canvas, Device, Pixels};

pub const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// A 1x1 square in the XY plane facing +Z, the image upright on it.
pub fn quad() -> Geometry {
    let vertices: Vec<Vertex> = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
        .into_iter()
        .map(|(x, y)| Vertex { position: [x, y, 0.0], normal: [0.0, 0.0, 1.0], uv: [x + 0.5, 0.5 - y], tangent: [1.0, 0.0, 0.0, 1.0] })
        .collect();
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices: vec![0, 1, 2, 0, 2, 3], bounds, skin: Vec::new() }
}

pub fn unlit(color: [f32; 4]) -> MaterialAsset {
    MaterialAsset { base_color: color, unlit: true, ..MaterialAsset::default() }
}

pub fn nearest(image: u32) -> Option<TextureRef> {
    let sampler = Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Clamp, mag: TexFilter::Nearest, min: TexFilter::Nearest };
    Some(TextureRef { image, sampler })
}

pub fn model(geometries: Vec<Geometry>, materials: Vec<MaterialAsset>, images: Vec<Image>) -> ModelAsset {
    ModelAsset { geometries, materials, images: images.into_iter().map(Arc::new).collect(), ..ModelAsset::default() }
}

/// One window's scene: camera, lights, models and what is drawn of them.
pub struct Scene {
    pub frame: Scene3DFrame,
    pub view: PreparedView,
    pub eye: Vec3,
    pub view_projection: Mat4,
    pub clear: [f32; 4],
}

impl Scene {
    pub fn new(size: (u32, u32), eye: Vec3, look_at: Vec3) -> Self {
        let camera = Camera { near: 0.1, far: 100.0, fov_y: 0.8, ..Camera::perspective_3d() };
        // the camera's own basis: it looks down its -Z
        let z = (eye - look_at).normalize();
        let x = Vec3::Y.cross(z).normalize();
        let world = Affine3A::from_mat3_translation(Mat3::from_cols(x, z.cross(x), z), eye);
        let (view, projection) = camera_matrices_3d(&camera, world, size).unwrap();
        let view_projection = projection * view;
        let uniform = ViewGpu {
            view_projection: view_projection.to_cols_array_2d(),
            view: view.to_cols_array_2d(),
            eye_exposure: [eye.x, eye.y, eye.z, 1.0],
            ..ViewGpu::default()
        };
        Self {
            frame: Scene3DFrame::default(),
            view: PreparedView { uniform, ..PreparedView::default() },
            eye,
            view_projection,
            clear: CLEAR,
        }
    }

    /// Straight down -Z at the origin from `distance`.
    pub fn front(size: (u32, u32), distance: f32) -> Self {
        Self::new(size, Vec3::Z * distance, Vec3::ZERO)
    }

    pub fn add(&mut self, id: u32, model: ModelAsset) {
        Arc::make_mut(&mut self.frame.assets).models.insert(id, Arc::new(PublishedModel::new(1, model)));
    }

    /// One batch: `geometry` of model `id` with `material`, once per transform.
    pub fn draw(&mut self, id: u32, geometry: u32, material: u32, transforms: &[Mat4]) {
        let published = &self.frame.assets.models[&id];
        let m = &published.model.materials[material as usize];
        let mirrored = transforms[0].determinant() < 0.0;
        self.view.batches.push(Batch {
            pipeline: DrawKey {
                shading: if m.unlit { Shading::Unlit } else { Shading::Pbr },
                alpha: if m.alpha_cutoff.is_some() { AlphaMode::Mask } else { AlphaMode::Opaque },
                blend: m.blend,
                cull: if m.double_sided { CullMode::None } else { CullMode::Back },
                mirrored,
                vertex: VertexKind::Static,
            },
            geometry: GeometryKey { model: id, revision: published.revision, geometry },
            material: MaterialKey { owner: id, revision: published.revision, material, standalone: false },
            first_instance: self.view.instances.len() as u32,
            instance_count: transforms.len() as u32,
            index_count: published.model.geometries[geometry as usize].indices.len() as u32,
            joints: 0,
        });
        self.view.instances.extend(transforms.iter().map(|&t| instance(t)));
    }

    fn light(&mut self, light: LightGpu) {
        let n = self.view.uniform.counts[0];
        self.view.uniform.lights[n as usize] = light;
        self.view.uniform.counts[0] = n + 1;
    }

    pub fn directional(&mut self, direction: Vec3, color: [f32; 3], intensity: f32) {
        let d = direction.normalize();
        self.light(LightGpu {
            position_kind: [0.0; 4],
            direction_range: [d.x, d.y, d.z, 0.0],
            color_intensity: [color[0], color[1], color[2], intensity],
        });
    }

    pub fn point(&mut self, position: Vec3, range: f32, color: [f32; 3], intensity: f32) {
        self.light(LightGpu {
            position_kind: [position.x, position.y, position.z, 1.0],
            direction_range: [0.0, 0.0, 0.0, range],
            color_intensity: [color[0], color[1], color[2], intensity],
        });
    }

    pub fn ambient(&mut self, rgb: f32) {
        self.view.uniform.ambient = [rgb, rgb, rgb, 0.0];
    }

    /// The pixel a world point lands on.
    pub fn pixel(&self, point: Vec3, size: (u32, u32)) -> (u32, u32) {
        let p = self.view_projection.project_point3(point);
        (((p.x * 0.5 + 0.5) * size.0 as f32) as u32, ((0.5 - p.y * 0.5) * size.1 as f32) as u32)
    }

    /// The ray through the centre of a pixel.
    pub fn ray(&self, (x, y): (u32, u32), size: (u32, u32)) -> (Vec3, Vec3) {
        let ndc = |v: u32, n: u32| (v as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let far = self.view_projection.inverse().project_point3(Vec3::new(ndc(x, size.0), -ndc(y, size.1), 1.0));
        (self.eye, (far - self.eye).normalize())
    }

    pub fn draw_with(&self, renderer: &mut ForwardRenderer, canvas: &Canvas<'_>) {
        renderer.draw(&canvas.gpu(), &Target { view: &canvas.view, clear: true }, self.clear, &self.frame, &self.view);
    }

    /// With a fresh renderer, which must not report a failure.
    pub fn render(&self, device: &Device) -> Pixels {
        let canvas = device.canvas(0, (320, 240));
        let mut renderer = renderer(&canvas);
        self.draw_with(&mut renderer, &canvas);
        let status = renderer.diagnostics().status();
        assert_eq!(status, efeengine_render3d::Render3DStatus::Ready);
        canvas.read()
    }
}

pub fn renderer(canvas: &Canvas<'_>) -> ForwardRenderer {
    use efeengine_core::render::Renderer3D;
    let mut renderer = ForwardRenderer::new(Diagnostics::default());
    renderer.init(&canvas.gpu());
    renderer
}

fn instance(model: Mat4) -> InstanceGpu {
    let linear = Mat3::from_mat4(model);
    let n = linear.inverse().transpose();
    let sign = linear.determinant().signum();
    InstanceGpu {
        model: model.to_cols_array_2d(),
        normal: [n.x_axis.extend(sign).into(), n.y_axis.extend(0.0).into(), n.z_axis.extend(0.0).into()],
    }
}

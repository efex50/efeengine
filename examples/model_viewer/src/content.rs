//! The models and textures, made in code and encoded to GLB so that they go through the same
//! importer as any other model.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, Sampler, TextureRef};
use efeengine_render3d::fixtures;

pub const MODEL_NAME: &str = "Turntable";

const CUBE: u32 = 0;
const SPHERE: u32 = 1;
const TEXTURE_SIZE: u32 = 128;

fn image(pixel: impl Fn(u32, u32) -> [u8; 4]) -> Image {
    let n = TEXTURE_SIZE;
    let rgba = (0..n * n).flat_map(|i| pixel(i % n, i / n)).collect();
    Image::new(n, n, rgba).expect("width * height * 4 bytes")
}

/// Eight by eight tiles in two greys.
fn checker() -> Image {
    image(|x, y| if (x / 16 + y / 16) % 2 == 0 { [200, 200, 205, 255] } else { [90, 92, 100, 255] })
}

/// Round studs, four by four, as a tangent-space normal map.
fn studs() -> Image {
    image(|x, y| {
        let cell = (TEXTURE_SIZE / 4) as f32;
        let offset = |v: u32| ((v as f32 + 0.5) % cell - cell * 0.5) / (cell * 0.38);
        // +y of a glTF normal map is up in the image
        let (dx, dy) = (offset(x), -offset(y));
        let d2 = dx * dx + dy * dy;
        let normal = if d2 < 1.0 { Vec3::new(dx, dy, (1.0 - d2).sqrt().max(0.35)).normalize() } else { Vec3::Z };
        let encode = |v: f32| ((v * 0.5 + 0.5) * 255.0).round() as u8;
        [encode(normal.x), encode(normal.y), encode(normal.z), 255]
    })
}

fn material(base: [f32; 3], metallic: f32, roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [base[0], base[1], base[2], 1.0], metallic, roughness, ..MaterialAsset::default() }
}

fn single_model(objects: Vec<(u32, MaterialAsset, Vec3, Quat, Vec3)>, geometries: Vec<Geometry>, images: Vec<Image>) -> ModelAsset {
    let mut model = ModelAsset { geometries, images: images.into_iter().map(Arc::new).collect(), ..ModelAsset::default() };
    for (i, (geometry, material, position, rotation, scale)) in objects.into_iter().enumerate() {
        let local = Mat4::from_scale_rotation_translation(scale, rotation, position).to_cols_array_2d();
        model.nodes.push(ModelNode { parent: None, local });
        model.materials.push(material);
        model.parts.push(ModelPart { node: i as u32, geometry, material: i as u32 });
    }
    model
}

/// A round table of objects around the origin, its top at y = 0: a textured crate, a studded
/// (normal-mapped) panel and spheres from matte plastic to polished metal.
pub fn turntable() -> ModelAsset {
    let linear = Sampler::default();
    let texture = |image| Some(TextureRef { image, sampler: linear });
    let ground = MaterialAsset { base_image: texture(0), ..material([0.8, 0.8, 0.8], 0.0, 0.85) };
    let wood = MaterialAsset { base_image: texture(0), ..material([0.9, 0.45, 0.15], 0.0, 0.6) };
    let panel = MaterialAsset { normal_image: texture(1), ..material([0.15, 0.5, 0.45], 0.2, 0.35) };
    let still = Quat::IDENTITY;
    let ball = |base, metallic, roughness, x: f32, z: f32| {
        (SPHERE, material(base, metallic, roughness), Vec3::new(x, 0.3, z), still, Vec3::splat(0.6))
    };
    let objects = vec![
        (CUBE, ground, Vec3::new(0.0, -0.1, 0.0), still, Vec3::new(3.6, 0.2, 3.6)),
        (CUBE, wood, Vec3::new(0.0, 0.4, 0.0), Quat::from_rotation_y(0.5), Vec3::splat(0.8)),
        (CUBE, panel, Vec3::new(0.0, 0.75, -1.45), still, Vec3::new(1.8, 1.5, 0.15)),
        ball([0.8, 0.05, 0.05], 0.0, 0.3, -1.2, 0.6),
        ball([1.0, 0.72, 0.3], 1.0, 0.2, -0.45, 1.2),
        ball([0.9, 0.9, 0.92], 1.0, 0.55, 0.45, 1.2),
        ball([0.1, 0.2, 0.8], 0.0, 0.8, 1.2, 0.6),
    ];
    single_model(objects, vec![fixtures::cube(), fixtures::sphere(48, 24)], vec![checker(), studs()])
}

/// The small unlit cube that shows where the point light is.
pub fn marker() -> ModelAsset {
    let glow = MaterialAsset { unlit: true, ..material([1.0, 0.75, 0.3], 0.0, 1.0) };
    let objects = vec![(CUBE, glow, Vec3::ZERO, Quat::IDENTITY, Vec3::splat(0.12))];
    single_model(objects, vec![fixtures::cube()], Vec::new())
}

/// A half-transparent round badge, the sprite drawn over the model.
pub fn badge() -> Image {
    image(|x, y| {
        let centre = TEXTURE_SIZE as f32 * 0.5;
        let r = (x as f32 + 0.5 - centre).hypot(y as f32 + 0.5 - centre) / centre;
        match r {
            r if r > 1.0 => [0, 0, 0, 0],
            r if r > 0.8 => [255, 255, 255, 255],
            _ => [240, 80, 160, 170],
        }
    })
}

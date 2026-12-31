//! Procedural tangent-space 3D model builders with real Nano Banana 3 PBR albedo + normal maps.
//! Every face emits valid `Vertex::tangent` so `efeengine-render3d` computes full normal-mapped lighting.

use std::f32::consts::{FRAC_PI_4, TAU};
use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat};
use efeengine_core::prelude::*;
use efeengine_core::render::Image;
use efeengine_render3d::contract::{
    Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, Sampler, Sphere, TextureRef, Vertex,
    Wrap,
};

use crate::map::{ActiveMap, MapMat};
use crate::weapons::WeaponId;

// Embedded Nano Banana 3 generated PBR map textures + baked Sobel tangent-space normal maps
const TEX_DUST_WALL: &[u8] = include_bytes!("../../assets/textures/dust_wall.png");
const TEX_DUST_WALL_N: &[u8] = include_bytes!("../../assets/textures/dust_wall_normal.png");
const TEX_DUST_GROUND: &[u8] = include_bytes!("../../assets/textures/dust_ground.png");
const TEX_DUST_GROUND_N: &[u8] = include_bytes!("../../assets/textures/dust_ground_normal.png");
const TEX_CRATE_WOOD: &[u8] = include_bytes!("../../assets/textures/crate_wood.png");
const TEX_CRATE_WOOD_N: &[u8] = include_bytes!("../../assets/textures/crate_wood_normal.png");
const TEX_DUST_DOOR: &[u8] = include_bytes!("../../assets/textures/dust_door.png");
const TEX_DUST_DOOR_N: &[u8] = include_bytes!("../../assets/textures/dust_door_normal.png");
const TEX_ASSAULT_METAL: &[u8] = include_bytes!("../../assets/textures/assault_metal.png");
const TEX_ASSAULT_METAL_N: &[u8] = include_bytes!("../../assets/textures/assault_metal_normal.png");
const TEX_ASSAULT_GROUND: &[u8] = include_bytes!("../../assets/textures/assault_ground.png");
const TEX_ASSAULT_GROUND_N: &[u8] = include_bytes!("../../assets/textures/assault_ground_normal.png");
const TEX_DUST_TRIM: &[u8] = include_bytes!("../../assets/textures/dust_trim.png");
const TEX_DUST_TRIM_N: &[u8] = include_bytes!("../../assets/textures/dust_trim_normal.png");
const TEX_ASSAULT_BRICK: &[u8] = include_bytes!("../../assets/textures/assault_brick.png");
const TEX_ASSAULT_BRICK_N: &[u8] = include_bytes!("../../assets/textures/assault_brick_normal.png");

// Embedded Nano Banana 3 (Helium) weapon PBR textures + normal maps
const TEX_WPN_WOOD: &[u8] = include_bytes!("../../assets/textures/wpn_wood.png");
const TEX_WPN_WOOD_N: &[u8] = include_bytes!("../../assets/textures/wpn_wood_normal.png");
const TEX_WPN_METAL: &[u8] = include_bytes!("../../assets/textures/wpn_metal.png");
const TEX_WPN_METAL_N: &[u8] = include_bytes!("../../assets/textures/wpn_metal_normal.png");
const TEX_WPN_AWP: &[u8] = include_bytes!("../../assets/textures/wpn_awp.png");
const TEX_WPN_AWP_N: &[u8] = include_bytes!("../../assets/textures/wpn_awp_normal.png");
const TEX_WPN_CHROME: &[u8] = include_bytes!("../../assets/textures/wpn_chrome.png");
const TEX_WPN_CHROME_N: &[u8] = include_bytes!("../../assets/textures/wpn_chrome_normal.png");

#[derive(Default)]
struct MeshBuf {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl MeshBuf {
    fn push_quad(
        &mut self,
        p0: Vec3,
        p1: Vec3,
        p2: Vec3,
        p3: Vec3,
        normal: Vec3,
        tangent: Vec3,
        uv_w: f32,
        uv_h: f32,
    ) {
        let base = self.vertices.len() as u32;
        let t = [tangent.x, tangent.y, tangent.z, 1.0];
        let n = normal.to_array();
        self.vertices.push(Vertex { position: p0.to_array(), normal: n, uv: [0.0, uv_h], tangent: t });
        self.vertices.push(Vertex { position: p1.to_array(), normal: n, uv: [uv_w, uv_h], tangent: t });
        self.vertices.push(Vertex { position: p2.to_array(), normal: n, uv: [uv_w, 0.0], tangent: t });
        self.vertices.push(Vertex { position: p3.to_array(), normal: n, uv: [0.0, 0.0], tangent: t });
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn push_quad_uv(
        &mut self,
        pts: [Vec3; 4],
        normal: Vec3,
        tangent: Vec3,
        uvs: [[f32; 2]; 4],
    ) {
        let base = self.vertices.len() as u32;
        let t = [tangent.x, tangent.y, tangent.z, 1.0];
        let n = normal.to_array();
        for (p, uv) in pts.into_iter().zip(uvs) {
            self.vertices.push(Vertex { position: p.to_array(), normal: n, uv, tangent: t });
        }
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// World-space continuous UV projection so adjacent brushes tile seamlessly without seams.
    fn add_box_world_uv(&mut self, min: Vec3, max: Vec3, tile_scale: f32) {
        let inv = 1.0 / tile_scale.max(0.1);
        let (x0, y0, z0) = (min.x, min.y, min.z);
        let (x1, y1, z1) = (max.x, max.y, max.z);

        // +Z: tangent +X, bitangent +Y (-V)
        let f_pz = [vec3(x0, y0, z1), vec3(x1, y0, z1), vec3(x1, y1, z1), vec3(x0, y1, z1)];
        self.push_quad_uv(f_pz, Vec3::Z, Vec3::X, f_pz.map(|p| [p.x * inv, -p.y * inv]));
        // -Z: tangent -X, bitangent +Y (-V)
        let f_nz = [vec3(x1, y0, z0), vec3(x0, y0, z0), vec3(x0, y1, z0), vec3(x1, y1, z0)];
        self.push_quad_uv(f_nz, -Vec3::Z, -Vec3::X, f_nz.map(|p| [-p.x * inv, -p.y * inv]));
        // +X: tangent -Z, bitangent +Y (-V)
        let f_px = [vec3(x1, y0, z1), vec3(x1, y0, z0), vec3(x1, y1, z0), vec3(x1, y1, z1)];
        self.push_quad_uv(f_px, Vec3::X, -Vec3::Z, f_px.map(|p| [-p.z * inv, -p.y * inv]));
        // -X: tangent +Z, bitangent +Y (-V)
        let f_nx = [vec3(x0, y0, z0), vec3(x0, y0, z1), vec3(x0, y1, z1), vec3(x0, y1, z0)];
        self.push_quad_uv(f_nx, -Vec3::X, Vec3::Z, f_nx.map(|p| [p.z * inv, -p.y * inv]));
        // +Y: tangent +X, bitangent -Z (-V)
        let f_py = [vec3(x0, y1, z1), vec3(x1, y1, z1), vec3(x1, y1, z0), vec3(x0, y1, z0)];
        self.push_quad_uv(f_py, Vec3::Y, Vec3::X, f_py.map(|p| [p.x * inv, p.z * inv]));
        // -Y: tangent +X, bitangent +Z (-V)
        let f_ny = [vec3(x0, y0, z0), vec3(x1, y0, z0), vec3(x1, y0, z1), vec3(x0, y0, z1)];
        self.push_quad_uv(f_ny, -Vec3::Y, Vec3::X, f_ny.map(|p| [p.x * inv, -p.z * inv]));
    }

    fn add_box(&mut self, min: Vec3, max: Vec3, tile_scale: f32) {
        self.add_box_world_uv(min, max, tile_scale);
    }

    fn add_crate(&mut self, min: Vec3, max: Vec3) {
        let (x0, y0, z0) = (min.x, min.y, min.z);
        let (x1, y1, z1) = (max.x, max.y, max.z);
        self.push_quad(vec3(x0, y0, z1), vec3(x1, y0, z1), vec3(x1, y1, z1), vec3(x0, y1, z1), Vec3::Z, Vec3::X, 1.0, 1.0);
        self.push_quad(vec3(x1, y0, z0), vec3(x0, y0, z0), vec3(x0, y1, z0), vec3(x1, y1, z0), -Vec3::Z, -Vec3::X, 1.0, 1.0);
        self.push_quad(vec3(x1, y0, z1), vec3(x1, y0, z0), vec3(x1, y1, z0), vec3(x1, y1, z1), Vec3::X, -Vec3::Z, 1.0, 1.0);
        self.push_quad(vec3(x0, y0, z0), vec3(x0, y0, z1), vec3(x0, y1, z1), vec3(x0, y1, z0), -Vec3::X, Vec3::Z, 1.0, 1.0);
        self.push_quad(vec3(x0, y1, z1), vec3(x1, y1, z1), vec3(x1, y1, z0), vec3(x0, y1, z0), Vec3::Y, Vec3::X, 1.0, 1.0);
        self.push_quad(vec3(x0, y0, z0), vec3(x1, y0, z0), vec3(x1, y0, z1), vec3(x0, y0, z1), -Vec3::Y, Vec3::X, 1.0, 1.0);
    }

    /// Add a closed outward-facing cylinder/tube along Z (`z0 < z1`) with exact CCW winding & end caps!
    fn add_cylinder_z(&mut self, cx: f32, cy: f32, z0: f32, z1: f32, radius: f32, sides: u32) {
        let (za, zb) = (z0.min(z1), z0.max(z1));
        let len = (zb - za).max(0.02);
        let front_c = vec3(cx, cy, za);
        let back_c = vec3(cx, cy, zb);
        for i in 0..sides {
            let a0 = (i as f32 / sides as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / sides as f32) * std::f32::consts::TAU;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let p0 = vec3(cx + c0 * radius, cy + s0 * radius, zb);
            let p1 = vec3(cx + c1 * radius, cy + s1 * radius, zb);
            let p2 = vec3(cx + c1 * radius, cy + s1 * radius, za);
            let p3 = vec3(cx + c0 * radius, cy + s0 * radius, za);
            let mid_a = (a0 + a1) * 0.5;
            let n = vec3(mid_a.cos(), mid_a.sin(), 0.0);
            // Outward CCW winding: p0 -> p3 -> p2 -> p1 gives normal (+cos, +sin, 0)!
            self.push_quad(p0, p3, p2, p1, n, -Vec3::Z, len * 3.0, 0.35);

            // Front (-Z) cap triangle
            let b_idx = self.vertices.len() as u32;
            self.vertices.push(Vertex { position: front_c.to_array(), normal: [0.0, 0.0, -1.0], uv: [0.5, 0.5], tangent: [-1.0, 0.0, 0.0, 1.0] });
            self.vertices.push(Vertex { position: p2.to_array(), normal: [0.0, 0.0, -1.0], uv: [0.5 + c1 * 0.5, 0.5 + s1 * 0.5], tangent: [-1.0, 0.0, 0.0, 1.0] });
            self.vertices.push(Vertex { position: p3.to_array(), normal: [0.0, 0.0, -1.0], uv: [0.5 + c0 * 0.5, 0.5 + s0 * 0.5], tangent: [-1.0, 0.0, 0.0, 1.0] });
            self.indices.extend([b_idx, b_idx + 1, b_idx + 2]);

            // Back (+Z) cap triangle
            let b2 = self.vertices.len() as u32;
            self.vertices.push(Vertex { position: back_c.to_array(), normal: [0.0, 0.0, 1.0], uv: [0.5, 0.5], tangent: [1.0, 0.0, 0.0, 1.0] });
            self.vertices.push(Vertex { position: p0.to_array(), normal: [0.0, 0.0, 1.0], uv: [0.5 + c0 * 0.5, 0.5 + s0 * 0.5], tangent: [1.0, 0.0, 0.0, 1.0] });
            self.vertices.push(Vertex { position: p1.to_array(), normal: [0.0, 0.0, 1.0], uv: [0.5 + c1 * 0.5, 0.5 + s1 * 0.5], tangent: [1.0, 0.0, 0.0, 1.0] });
            self.indices.extend([b2, b2 + 1, b2 + 2]);
        }
    }

    fn add_rotated_box(&mut self, half: Vec3, center: Vec3, rot: Quat) {
        let base = self.vertices.len();
        self.add_box(-half, half, 1.0);
        for v in &mut self.vertices[base..] {
            let p = rot * Vec3::from_array(v.position) + center;
            let n = (rot * Vec3::from_array(v.normal)).normalize_or_zero();
            let t = (rot * Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2])).normalize_or_zero();
            v.position = p.to_array();
            v.normal = n.to_array();
            v.tangent = [t.x, t.y, t.z, v.tangent[3]];
        }
    }

    fn into_geometry(self) -> Geometry {
        let bounds = Sphere::of(&self.vertices);
        Geometry { vertices: self.vertices, skin: Vec::new(), indices: self.indices, bounds }
    }
}

fn decode_png(bytes: &[u8]) -> Arc<Image> {
    Arc::new(
        Image::from_png(bytes).unwrap_or_else(|_| Image::new(1, 1, vec![180, 180, 180, 255]).unwrap()),
    )
}

fn repeat_sampler() -> Sampler {
    Sampler { wrap_u: Wrap::Repeat, wrap_v: Wrap::Repeat, ..Sampler::default() }
}

fn textured_mat(base_img: u32, normal_img: u32, metallic: f32, roughness: f32, normal_scale: f32) -> MaterialAsset {
    let s = repeat_sampler();
    MaterialAsset {
        base_color: [1.0, 1.0, 1.0, 1.0],
        metallic,
        roughness,
        normal_scale,
        base_image: Some(TextureRef { image: base_img, sampler: s }),
        normal_image: Some(TextureRef { image: normal_img, sampler: s }),
        ..MaterialAsset::default()
    }
}

fn tinted_textured_mat(
    color: [f32; 4],
    base_img: u32,
    normal_img: u32,
    metallic: f32,
    roughness: f32,
    normal_scale: f32,
) -> MaterialAsset {
    let s = repeat_sampler();
    MaterialAsset {
        base_color: color,
        metallic,
        roughness,
        normal_scale,
        base_image: Some(TextureRef { image: base_img, sampler: s }),
        normal_image: Some(TextureRef { image: normal_img, sampler: s }),
        ..MaterialAsset::default()
    }
}

fn solid_mat(color: [f32; 4], metallic: f32, roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: color, metallic, roughness, ..MaterialAsset::default() }
}

fn unlit_mat(color: [f32; 4]) -> MaterialAsset {
    MaterialAsset { base_color: color, unlit: true, ..MaterialAsset::default() }
}

fn map_mat_index(m: MapMat) -> usize {
    match m {
        MapMat::DustWall => 0,
        MapMat::DustGround => 1,
        MapMat::CrateWood => 2,
        MapMat::DustDoor => 3,
        MapMat::AssaultMetal => 4,
        MapMat::AssaultGround => 5,
        MapMat::VentMetal => 6,
        MapMat::SiteMarkerA => 7,
        MapMat::SiteMarkerB => 8,
        MapMat::DarkConcrete => 9,
        MapMat::DustTrim => 10,
        MapMat::AssaultBrick => 11,
        MapMat::EmissiveLamp => 12,
        MapMat::WindowDark => 13,
        MapMat::SteelBeam => 14,
        MapMat::VehicleBlue => 15,
        MapMat::TerracottaRoof => 16,
        MapMat::HazardYellow => 17,
        MapMat::BarrelRed => 18,
    }
}

/// Build the full multi-material normal-mapped 3D GLB model for `de_dust2` or `cs_assault`
/// including all collision brushwork AND decorative skyline/arches/props.
pub fn map_model(map: &ActiveMap) -> ModelAsset {
    let images = vec![
        decode_png(TEX_DUST_WALL),        // 0
        decode_png(TEX_DUST_WALL_N),      // 1
        decode_png(TEX_DUST_GROUND),      // 2
        decode_png(TEX_DUST_GROUND_N),    // 3
        decode_png(TEX_CRATE_WOOD),       // 4
        decode_png(TEX_CRATE_WOOD_N),     // 5
        decode_png(TEX_DUST_DOOR),        // 6
        decode_png(TEX_DUST_DOOR_N),      // 7
        decode_png(TEX_ASSAULT_METAL),    // 8
        decode_png(TEX_ASSAULT_METAL_N),  // 9
        decode_png(TEX_ASSAULT_GROUND),   // 10
        decode_png(TEX_ASSAULT_GROUND_N), // 11
        decode_png(TEX_DUST_TRIM),        // 12
        decode_png(TEX_DUST_TRIM_N),      // 13
        decode_png(TEX_ASSAULT_BRICK),    // 14
        decode_png(TEX_ASSAULT_BRICK_N),  // 15
    ];

    let materials = vec![
        textured_mat(0, 1, 0.0, 0.88, 1.05),                                         // 0: DustWall
        textured_mat(2, 3, 0.0, 0.94, 0.92),                                         // 1: DustGround
        textured_mat(4, 5, 0.0, 0.84, 1.15),                                         // 2: CrateWood
        textured_mat(6, 7, 0.1, 0.78, 1.10),                                         // 3: DustDoor
        textured_mat(8, 9, 0.32, 0.60, 1.25),                                        // 4: AssaultMetal
        textured_mat(10, 11, 0.0, 0.90, 0.95),                                       // 5: AssaultGround
        tinted_textured_mat([0.62, 0.66, 0.70, 1.0], 8, 9, 0.45, 0.48, 0.9),         // 6: VentMetal
        solid_mat([0.82, 0.22, 0.14, 1.0], 0.0, 0.85),                               // 7: SiteMarkerA
        solid_mat([0.16, 0.46, 0.84, 1.0], 0.0, 0.85),                               // 8: SiteMarkerB
        tinted_textured_mat([0.74, 0.76, 0.80, 1.0], 10, 11, 0.05, 0.88, 1.05),      // 9: DarkConcrete
        textured_mat(12, 13, 0.0, 0.86, 1.15),                                       // 10: DustTrim
        textured_mat(14, 15, 0.02, 0.86, 1.20),                                      // 11: AssaultBrick
        MaterialAsset { base_color: [1.0, 0.92, 0.68, 1.0], unlit: true, ..MaterialAsset::default() }, // 12: EmissiveLamp
        solid_mat([0.05, 0.06, 0.08, 1.0], 0.2, 0.25),                               // 13: WindowDark
        solid_mat([0.16, 0.18, 0.21, 1.0], 0.62, 0.42),                              // 14: SteelBeam
        tinted_textured_mat([0.22, 0.42, 0.66, 1.0], 8, 9, 0.42, 0.40, 0.7),         // 15: VehicleBlue
        tinted_textured_mat([0.86, 0.56, 0.42, 1.0], 12, 13, 0.0, 0.84, 1.1),        // 16: TerracottaRoof
        solid_mat([0.86, 0.62, 0.12, 1.0], 0.15, 0.52),                              // 17: HazardYellow
        tinted_textured_mat([0.74, 0.20, 0.16, 1.0], 8, 9, 0.35, 0.46, 0.8),         // 18: BarrelRed
    ];

    let mut buckets: [MeshBuf; 19] = Default::default();
    let mut push_brush = |min: Vec3, max: Vec3, mat: MapMat| {
        let idx = map_mat_index(mat);
        match mat {
            // Replaced visually by sculpted Sculta GLB props (zero z-fighting; collision AABBs stay active).
            MapMat::VehicleBlue | MapMat::HazardYellow | MapMat::CrateWood => {}
            MapMat::DustDoor => buckets[idx].add_crate(min, max),
            MapMat::DustWall => buckets[idx].add_box_world_uv(min, max, 5.8),
            MapMat::DustGround => buckets[idx].add_box_world_uv(min, max, 6.8),
            MapMat::AssaultBrick => buckets[idx].add_box_world_uv(min, max, 5.2),
            MapMat::AssaultMetal => buckets[idx].add_box_world_uv(min, max, 5.0),
            MapMat::AssaultGround => buckets[idx].add_box_world_uv(min, max, 6.4),
            MapMat::DarkConcrete => buckets[idx].add_box_world_uv(min, max, 6.0),
            MapMat::DustTrim => buckets[idx].add_box_world_uv(min, max, 3.8),
            _ => buckets[idx].add_box_world_uv(min, max, 4.8),
        }
    };

    for bx in &map.boxes {
        push_brush(bx.min, bx.max, bx.mat);
    }
    // `map.decor` boxes are replaced by Sculta `dust2_arch.glb` / `assault_arch.glb` overlays + hero props.

    let mut geometries = Vec::new();
    let mut parts = Vec::new();
    for (mat_idx, buf) in buckets.into_iter().enumerate() {
        if buf.vertices.is_empty() {
            continue;
        }
        let geom_idx = geometries.len() as u32;
        geometries.push(buf.into_geometry());
        parts.push(ModelPart { node: 0, geometry: geom_idx, material: mat_idx as u32 });
    }

    ModelAsset {
        geometries,
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts,
        materials,
        images,
        ..ModelAsset::default()
    }
}

/// Articulated-look CS 1.6 soldier model (feet at y = 0, top of head at y = 1.80, faces -Z).
pub fn player_model(is_terrorist: bool) -> ModelAsset {
    let (uniform, vest, head_col, accent) = if is_terrorist {
        (
            [0.36, 0.34, 0.24, 1.0],
            [0.24, 0.22, 0.16, 1.0],
            [0.72, 0.56, 0.44, 1.0],
            [0.72, 0.22, 0.16, 1.0],
        )
    } else {
        (
            [0.14, 0.22, 0.34, 1.0],
            [0.10, 0.14, 0.20, 1.0],
            [0.12, 0.18, 0.26, 1.0],
            [0.24, 0.56, 0.88, 1.0],
        )
    };

    let mut m_uniform = MeshBuf::default();
    let mut m_vest = MeshBuf::default();
    let mut m_head = MeshBuf::default();
    let mut m_accent = MeshBuf::default();
    let mut m_gun = MeshBuf::default();

    m_vest.add_box(vec3(-0.22, 0.0, -0.14), vec3(-0.04, 0.22, 0.16), 1.0);
    m_vest.add_box(vec3(0.04, 0.0, -0.14), vec3(0.22, 0.22, 0.16), 1.0);
    m_uniform.add_box(vec3(-0.21, 0.22, -0.12), vec3(-0.04, 0.84, 0.12), 1.0);
    m_uniform.add_box(vec3(0.04, 0.22, -0.12), vec3(0.21, 0.84, 0.12), 1.0);
    m_uniform.add_box(vec3(-0.24, 0.84, -0.14), vec3(0.24, 1.44, 0.14), 1.0);
    m_vest.add_box(vec3(-0.26, 0.92, -0.16), vec3(0.26, 1.40, 0.16), 1.0);
    m_uniform.add_box(vec3(0.24, 1.08, -0.34), vec3(0.36, 1.38, 0.08), 1.0);
    m_uniform.add_box(vec3(-0.36, 1.08, -0.34), vec3(-0.24, 1.38, 0.08), 1.0);
    m_head.add_box(vec3(-0.14, 1.46, -0.14), vec3(0.14, 1.76, 0.14), 1.0);
    m_accent.add_box(vec3(-0.155, 1.62, -0.16), vec3(0.155, 1.71, 0.155), 1.0);
    m_accent.add_box(vec3(-0.28, 1.32, -0.12), vec3(0.28, 1.42, 0.12), 1.0);
    m_gun.add_cylinder_z(0.14, 1.18, -0.82, -0.05, 0.04, 6);

    ModelAsset {
        geometries: vec![
            m_uniform.into_geometry(),
            m_vest.into_geometry(),
            m_head.into_geometry(),
            m_accent.into_geometry(),
            m_gun.into_geometry(),
        ],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![
            ModelPart { node: 0, geometry: 0, material: 0 },
            ModelPart { node: 0, geometry: 1, material: 1 },
            ModelPart { node: 0, geometry: 2, material: 2 },
            ModelPart { node: 0, geometry: 3, material: 3 },
            ModelPart { node: 0, geometry: 4, material: 4 },
        ],
        materials: vec![
            solid_mat(uniform, 0.0, 0.85),
            solid_mat(vest, 0.05, 0.80),
            solid_mat(head_col, 0.0, 0.72),
            solid_mat(accent, 0.15, 0.55),
            solid_mat([0.14, 0.14, 0.16, 1.0], 0.6, 0.38),
        ],
        ..ModelAsset::default()
    }
}

/// Sculpted first-person 3D viewmodels using real Nano Banana 3 PBR weapon textures + normal maps!
/// Material slots:
/// 0 = Gunmetal (wpn_metal + normal)
/// 1 = Wood (wpn_wood + normal)
/// 2 = Olive AWP Polymer (wpn_awp + normal)
/// 3 = Brushed Chrome/Steel (wpn_chrome + normal)
/// 4 = Tactical Glove / Sleeve
/// 5 = Emissive Sight Dot / C4 LED
pub fn viewmodel(weapon: WeaponId) -> ModelAsset {
    let images = vec![
        decode_png(TEX_WPN_METAL),    // 0
        decode_png(TEX_WPN_METAL_N),  // 1
        decode_png(TEX_WPN_WOOD),     // 2
        decode_png(TEX_WPN_WOOD_N),   // 3
        decode_png(TEX_WPN_AWP),      // 4
        decode_png(TEX_WPN_AWP_N),    // 5
        decode_png(TEX_WPN_CHROME),   // 6
        decode_png(TEX_WPN_CHROME_N), // 7
    ];

    let mats = vec![
        tinted_textured_mat([1.35, 1.40, 1.48, 1.0], 0, 1, 0.34, 0.40, 1.25),       // 0: Parkerized Gunmetal (crisp visible rivets & brushed steel!)
        tinted_textured_mat([1.22, 1.15, 1.08, 1.0], 2, 3, 0.05, 0.52, 1.15),       // 1: Lacquered AK Wood
        tinted_textured_mat([1.20, 1.24, 1.16, 1.0], 4, 5, 0.08, 0.55, 1.10),       // 2: Olive AWP Polymer
        tinted_textured_mat([1.25, 1.28, 1.32, 1.0], 6, 7, 0.52, 0.26, 1.05),       // 3: Brushed Stainless Chrome / Blade
        solid_mat([0.24, 0.27, 0.22, 1.0], 0.0, 0.86),                              // 4: Tactical Glove/Sleeve
        MaterialAsset { base_color: [0.98, 0.24, 0.12, 1.0], unlit: true, ..MaterialAsset::default() }, // 5: Sight/LED
    ];

    let mut metal = MeshBuf::default();
    let mut wood = MeshBuf::default();
    let mut olive = MeshBuf::default();
    let mut chrome = MeshBuf::default();
    let mut glove = MeshBuf::default();
    let mut led = MeshBuf::default();

    // Sculpted tactical right forearm sleeve + contoured gloved hand holding grip
    glove.add_box(vec3(0.035, -0.21, -0.02), vec3(0.14, -0.075, 0.28), 0.3);
    glove.add_box(vec3(-0.034, -0.115, -0.10), vec3(0.038, -0.032, 0.00), 0.2);

    match weapon {
        WeaponId::Knife => {
            olive.add_box(vec3(-0.022, -0.04, -0.17), vec3(0.022, 0.015, 0.02), 0.18);
            metal.add_box(vec3(-0.042, -0.045, -0.19), vec3(0.042, 0.03, -0.165), 0.15);
            chrome.add_box(vec3(-0.007, -0.022, -0.44), vec3(0.007, 0.042, -0.19), 0.22);
            chrome.add_box(vec3(-0.004, -0.008, -0.52), vec3(0.004, 0.032, -0.44), 0.22);
        }
        WeaponId::Glock18 | WeaponId::Usp | WeaponId::Deagle => {
            let is_deagle = weapon == WeaponId::Deagle;
            let len = if is_deagle { 0.45 } else { 0.34 };
            metal.add_box(vec3(-0.024, -0.13, -0.08), vec3(0.024, -0.01, 0.01), 0.25);
            metal.add_box(vec3(-0.012, -0.055, -0.16), vec3(0.012, -0.042, -0.07), 0.25);
            metal.add_box(vec3(-0.026, -0.015, -len + 0.03), vec3(0.026, 0.015, 0.01), 0.25);
            if is_deagle {
                chrome.add_box(vec3(-0.028, 0.012, -len), vec3(0.028, 0.068, 0.02), 0.26);
                chrome.add_cylinder_z(0.0, 0.04, -len - 0.04, -0.08, 0.016, 10);
            } else {
                metal.add_box(vec3(-0.025, 0.012, -len), vec3(0.025, 0.058, 0.02), 0.26);
                chrome.add_cylinder_z(0.0, 0.036, -len - 0.025, -0.10, 0.013, 10);
            }
            metal.add_box(vec3(-0.022, 0.058, -0.02), vec3(-0.008, 0.074, 0.01), 0.1);
            metal.add_box(vec3(0.008, 0.058, -0.02), vec3(0.022, 0.074, 0.01), 0.1);
            led.add_box(vec3(-0.004, 0.062, -len + 0.015), vec3(0.004, 0.078, -len + 0.032), 0.1);
        }
        WeaponId::Mp5 => {
            glove.add_box(vec3(-0.042, -0.070, -0.44), vec3(0.032, -0.015, -0.28), 0.2);
            metal.add_box(vec3(-0.030, -0.045, -0.44), vec3(0.030, 0.040, 0.14), 0.35);
            metal.add_cylinder_z(0.0, 0.046, -0.50, -0.02, 0.019, 10);
            chrome.add_cylinder_z(0.0, 0.010, -0.64, -0.42, 0.015, 10);
            olive.add_box(vec3(-0.034, -0.04, -0.46), vec3(0.034, 0.025, -0.26), 0.25);
            metal.add_box(vec3(-0.015, -0.19, -0.26), vec3(0.015, -0.04, -0.20), 0.25);
            metal.add_box(vec3(-0.014, 0.04, -0.48), vec3(0.014, 0.082, -0.44), 0.15);
            led.add_box(vec3(-0.004, 0.068, -0.475), vec3(0.004, 0.078, -0.455), 0.1);
        }
        WeaponId::Ak47 => {
            // Support glove cradling wooden forend
            glove.add_box(vec3(-0.042, -0.070, -0.54), vec3(0.034, -0.015, -0.38), 0.2);
            // Stamped steel receiver + ribbed dust cover + bolt carrier
            metal.add_box(vec3(-0.032, -0.042, -0.38), vec3(0.032, 0.046, 0.08), 0.35);
            metal.add_box(vec3(-0.025, 0.046, -0.34), vec3(0.025, 0.064, 0.04), 0.30);
            chrome.add_box(vec3(0.030, 0.010, -0.26), vec3(0.048, 0.028, -0.14), 0.15);
            // Lacquered warm AK-47 WOOD stock, pistol grip, and upper/lower handguard!
            wood.add_box(vec3(-0.028, -0.065, 0.08), vec3(0.028, 0.032, 0.30), 0.32);
            wood.add_box(vec3(-0.020, -0.13, -0.04), vec3(0.020, -0.04, 0.03), 0.25);
            wood.add_box(vec3(-0.036, -0.038, -0.58), vec3(0.036, 0.036, -0.36), 0.28);
            // Solid cylindrical steel barrel + gas tube + chrome slanted compensator + sight block
            metal.add_cylinder_z(0.0, 0.010, -0.88, -0.36, 0.017, 10);
            metal.add_cylinder_z(0.0, 0.036, -0.66, -0.36, 0.014, 10);
            metal.add_box(vec3(-0.012, 0.010, -0.68), vec3(0.012, 0.048, -0.62), 0.15); // gas block
            chrome.add_cylinder_z(0.0, 0.010, -0.93, -0.86, 0.020, 10);
            metal.add_box(vec3(-0.010, 0.012, -0.84), vec3(0.010, 0.072, -0.80), 0.15);
            // Curved banana magazine
            metal.add_box(vec3(-0.018, -0.15, -0.30), vec3(0.018, -0.04, -0.22), 0.30);
            metal.add_box(vec3(-0.017, -0.23, -0.34), vec3(0.017, -0.14, -0.26), 0.30);
        }
        WeaponId::M4a1 => {
            // Support glove cradling ribbed RIS handguard
            glove.add_box(vec3(-0.042, -0.070, -0.56), vec3(0.034, -0.015, -0.40), 0.2);
            // Upper & lower receiver + forward assist + buffer tube stock
            metal.add_box(vec3(-0.033, -0.044, -0.40), vec3(0.033, 0.048, 0.08), 0.35);
            metal.add_cylinder_z(0.0, 0.008, 0.06, 0.28, 0.024, 10);
            chrome.add_box(vec3(0.031, 0.004, -0.24), vec3(0.040, 0.024, -0.14), 0.15); // ejection port
            // Iconic M4A1 Carry Handle + rear sight aperture
            metal.add_box(vec3(-0.018, 0.080, -0.36), vec3(0.018, 0.102, -0.04), 0.25);
            metal.add_box(vec3(-0.018, 0.046, -0.36), vec3(0.018, 0.080, -0.30), 0.20);
            metal.add_box(vec3(-0.018, 0.046, -0.10), vec3(0.018, 0.080, -0.04), 0.20);
            // Solid ribbed handguard + continuous barrel + tactical suppressor + front triangle sight!
            metal.add_cylinder_z(0.0, 0.012, -0.64, -0.38, 0.035, 10);
            chrome.add_cylinder_z(0.0, 0.012, -0.74, -0.62, 0.016, 10); // exposed steel barrel neck
            metal.add_cylinder_z(0.0, 0.012, -1.00, -0.72, 0.024, 10);  // tactical suppressor!
            // Front triangle A-frame sight post firmly mounted on barrel
            metal.add_box(vec3(-0.012, 0.014, -0.69), vec3(0.012, 0.088, -0.64), 0.15);
            led.add_box(vec3(-0.004, 0.074, -0.675), vec3(0.004, 0.084, -0.655), 0.1);
            // Tactical STANAG magazine
            metal.add_box(vec3(-0.017, -0.19, -0.28), vec3(0.017, -0.04, -0.20), 0.25);
        }
        WeaponId::Awp => {
            glove.add_box(vec3(-0.042, -0.070, -0.54), vec3(0.034, -0.015, -0.38), 0.2);
            olive.add_box(vec3(-0.036, -0.062, -0.60), vec3(0.036, 0.032, 0.26), 0.35);
            olive.add_box(vec3(-0.026, -0.11, -0.05), vec3(0.026, -0.05, 0.04), 0.25);
            // Solid fluted sniper barrel + wide muzzle brake + chrome bolt handle
            metal.add_cylinder_z(0.0, 0.022, -1.12, -0.44, 0.022, 10);
            metal.add_box(vec3(-0.028, 0.002, -1.17), vec3(0.028, 0.042, -1.09), 0.20);
            chrome.add_box(vec3(0.032, 0.005, -0.14), vec3(0.084, 0.028, -0.11), 0.15);
            // Elevated dual scope rings + full solid telescopic sniper scope!
            metal.add_box(vec3(-0.015, 0.030, -0.44), vec3(0.015, 0.076, -0.40), 0.15);
            metal.add_box(vec3(-0.015, 0.030, -0.20), vec3(0.015, 0.076, -0.16), 0.15);
            metal.add_cylinder_z(0.0, 0.095, -0.56, -0.06, 0.026, 12);
            metal.add_cylinder_z(0.0, 0.095, -0.64, -0.48, 0.035, 12);
        }
        WeaponId::HeGrenade | WeaponId::Flashbang | WeaponId::SmokeGrenade => {
            let body = match weapon {
                WeaponId::HeGrenade => &mut olive,
                WeaponId::Flashbang => &mut chrome,
                _ => &mut metal,
            };
            body.add_cylinder_z(0.0, -0.01, -0.30, -0.16, 0.055, 10);
            metal.add_box(vec3(-0.022, 0.045, -0.26), vec3(0.022, 0.095, -0.20), 0.15);
            chrome.add_box(vec3(0.022, 0.055, -0.25), vec3(0.055, 0.082, -0.22), 0.12);
        }
        WeaponId::C4 => {
            wood.add_box(vec3(-0.10, -0.08, -0.32), vec3(0.10, 0.055, -0.15), 0.30);
            metal.add_box(vec3(-0.065, 0.055, -0.28), vec3(0.065, 0.078, -0.18), 0.20);
            led.add_box(vec3(-0.018, 0.078, -0.24), vec3(0.018, 0.095, -0.21), 0.10);
        }
    }

    let mut geometries = Vec::new();
    let mut parts = Vec::new();
    for (mi, buf) in [metal, wood, olive, chrome, glove, led].into_iter().enumerate() {
        if !buf.vertices.is_empty() {
            let gi = geometries.len() as u32;
            geometries.push(buf.into_geometry());
            parts.push(ModelPart { node: 0, geometry: gi, material: mi as u32 });
        }
    }

    ModelAsset {
        geometries,
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts,
        materials: mats,
        images,
        ..ModelAsset::default()
    }
}

pub fn c4_world_model() -> ModelAsset {
    let mut pack = MeshBuf::default();
    let mut led = MeshBuf::default();
    pack.add_box(vec3(-0.16, 0.0, -0.11), vec3(0.16, 0.12, 0.11), 1.0);
    led.add_box(vec3(-0.04, 0.12, -0.04), vec3(0.04, 0.16, 0.04), 1.0);
    ModelAsset {
        geometries: vec![pack.into_geometry(), led.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![
            ModelPart { node: 0, geometry: 0, material: 0 },
            ModelPart { node: 0, geometry: 1, material: 1 },
        ],
        materials: vec![
            solid_mat([0.66, 0.58, 0.42, 1.0], 0.0, 0.8),
            MaterialAsset { base_color: [1.0, 0.15, 0.08, 1.0], unlit: true, ..MaterialAsset::default() },
        ],
        ..ModelAsset::default()
    }
}

pub fn grenade_world_model(color: [f32; 4]) -> ModelAsset {
    let mut b = MeshBuf::default();
    b.add_cylinder_z(0.0, 0.0, -0.09, 0.09, 0.075, 8);
    ModelAsset {
        geometries: vec![b.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![solid_mat(color, 0.25, 0.5)],
        ..ModelAsset::default()
    }
}

pub fn smoke_cloud_model() -> ModelAsset {
    let mut b = MeshBuf::default();
    let offsets = [
        (vec3(0.0, 1.3, 0.0), 1.7),
        (vec3(1.2, 1.1, 0.6), 1.35),
        (vec3(-1.2, 1.1, -0.5), 1.35),
        (vec3(0.5, 1.2, -1.2), 1.3),
        (vec3(-0.6, 1.2, 1.2), 1.3),
        (vec3(0.0, 2.2, 0.0), 1.25),
    ];
    for (c, r) in offsets {
        b.add_box(c - Vec3::splat(r), c + Vec3::splat(r), 2.0);
    }
    ModelAsset {
        geometries: vec![b.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![solid_mat([0.74, 0.77, 0.79, 1.0], 0.0, 0.98)],
        ..ModelAsset::default()
    }
}

pub fn tracer_model() -> ModelAsset {
    let mut b = MeshBuf::default();
    b.add_box(vec3(-0.015, -0.015, -0.5), vec3(0.015, 0.015, 0.5), 1.0);
    ModelAsset {
        geometries: vec![b.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![MaterialAsset {
            base_color: [1.0, 0.88, 0.45, 1.0],
            unlit: true,
            ..MaterialAsset::default()
        }],
        ..ModelAsset::default()
    }
}

pub fn muzzle_flash_model() -> ModelAsset {
    let mut core = MeshBuf::default();
    core.add_box(vec3(-0.042, -0.042, -0.042), vec3(0.042, 0.042, 0.042), 1.0);
    core.add_box(vec3(-0.10, -0.020, -0.020), vec3(0.10, 0.020, 0.020), 1.0);
    core.add_box(vec3(-0.020, -0.10, -0.020), vec3(0.020, 0.10, 0.020), 1.0);
    core.add_box(vec3(-0.020, -0.020, -0.12), vec3(0.020, 0.020, 0.09), 1.0);

    let mut outer = MeshBuf::default();
    outer.add_box(vec3(-0.17, -0.015, -0.015), vec3(0.17, 0.015, 0.015), 1.0);
    outer.add_box(vec3(-0.015, -0.17, -0.015), vec3(0.015, 0.17, 0.015), 1.0);
    outer.add_box(vec3(-0.015, -0.015, -0.20), vec3(0.015, 0.015, 0.13), 1.0);
    let diag_h = vec3(0.135, 0.012, 0.012);
    outer.add_rotated_box(diag_h, Vec3::ZERO, Quat::from_rotation_z(FRAC_PI_4));
    outer.add_rotated_box(diag_h, Vec3::ZERO, Quat::from_rotation_z(-FRAC_PI_4));
    outer.add_rotated_box(diag_h, Vec3::ZERO, Quat::from_rotation_y(FRAC_PI_4));
    outer.add_rotated_box(diag_h, Vec3::ZERO, Quat::from_rotation_y(-FRAC_PI_4));

    ModelAsset {
        geometries: vec![core.into_geometry(), outer.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![
            ModelPart { node: 0, geometry: 0, material: 0 },
            ModelPart { node: 0, geometry: 1, material: 1 },
        ],
        materials: vec![unlit_mat([1.0, 0.96, 0.65, 1.0]), unlit_mat([1.0, 0.62, 0.12, 1.0])],
        ..ModelAsset::default()
    }
}

pub fn impact_spark_model() -> ModelAsset {
    let mut core = MeshBuf::default();
    core.add_box(vec3(-0.11, -0.018, -0.018), vec3(0.11, 0.018, 0.018), 1.0);
    core.add_box(vec3(-0.018, -0.11, -0.018), vec3(0.018, 0.11, 0.018), 1.0);
    core.add_box(vec3(-0.018, -0.018, -0.11), vec3(0.018, 0.018, 0.11), 1.0);

    let mut rays = MeshBuf::default();
    rays.add_box(vec3(-0.25, -0.013, -0.013), vec3(0.25, 0.013, 0.013), 1.0);
    rays.add_box(vec3(-0.013, -0.25, -0.013), vec3(0.013, 0.25, 0.013), 1.0);
    rays.add_box(vec3(-0.013, -0.013, -0.25), vec3(0.013, 0.013, 0.25), 1.0);
    let diag = vec3(0.20, 0.010, 0.010);
    rays.add_rotated_box(diag, Vec3::ZERO, Quat::from_rotation_z(FRAC_PI_4));
    rays.add_rotated_box(diag, Vec3::ZERO, Quat::from_rotation_y(FRAC_PI_4));
    rays.add_rotated_box(diag, Vec3::ZERO, Quat::from_rotation_x(FRAC_PI_4));

    ModelAsset {
        geometries: vec![core.into_geometry(), rays.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![
            ModelPart { node: 0, geometry: 0, material: 0 },
            ModelPart { node: 0, geometry: 1, material: 1 },
        ],
        materials: vec![unlit_mat([1.0, 0.99, 0.86, 1.0]), unlit_mat([1.0, 0.82, 0.20, 1.0])],
        ..ModelAsset::default()
    }
}

pub fn explosion_fireball_model() -> ModelAsset {
    let mut core = MeshBuf::default();
    let core_puffs = [
        (Vec3::ZERO, 0.28, 0.2),
        (vec3(0.14, 0.16, 0.10), 0.19, 0.6),
        (vec3(-0.14, 0.12, -0.10), 0.19, -0.5),
        (vec3(0.08, -0.10, -0.14), 0.17, 0.9),
        (vec3(-0.10, 0.22, 0.12), 0.16, -0.8),
    ];
    for (c, r, a) in core_puffs {
        core.add_rotated_box(Vec3::splat(r), c, Quat::from_rotation_y(a) * Quat::from_rotation_x(a * 0.6));
    }

    let mut outer = MeshBuf::default();
    let outer_puffs = [
        (vec3(0.32, 0.12, 0.18), 0.22, 0.4),
        (vec3(-0.32, 0.16, -0.14), 0.22, -0.7),
        (vec3(0.16, 0.34, -0.22), 0.21, 1.1),
        (vec3(-0.18, 0.28, 0.26), 0.21, -0.3),
        (vec3(0.28, -0.06, -0.28), 0.19, 0.8),
        (vec3(-0.26, -0.04, 0.28), 0.19, -1.0),
        (vec3(0.0, 0.44, 0.04), 0.20, 0.5),
    ];
    for (c, r, a) in outer_puffs {
        outer.add_rotated_box(Vec3::splat(r), c, Quat::from_rotation_y(a) * Quat::from_rotation_z(a * 0.5));
    }

    ModelAsset {
        geometries: vec![core.into_geometry(), outer.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![
            ModelPart { node: 0, geometry: 0, material: 0 },
            ModelPart { node: 0, geometry: 1, material: 1 },
        ],
        materials: vec![unlit_mat([1.0, 0.90, 0.30, 1.0]), unlit_mat([1.0, 0.34, 0.05, 1.0])],
        ..ModelAsset::default()
    }
}

pub fn blast_ring_model() -> ModelAsset {
    let mut b = MeshBuf::default();
    let segments = 16u32;
    let radius = 0.68_f32;
    let half = vec3(0.15, 0.025, 0.085);
    for i in 0..segments {
        let angle = (i as f32 / segments as f32) * TAU;
        let center = vec3(angle.sin() * radius, 0.0, angle.cos() * radius);
        b.add_rotated_box(half, center, Quat::from_rotation_y(angle));
    }
    ModelAsset {
        geometries: vec![b.into_geometry()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![unlit_mat([1.0, 0.56, 0.12, 1.0])],
        ..ModelAsset::default()
    }
}

fn hash2(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393).wrapping_add(y.wrapping_mul(668_265_263));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xFFFF) as f32 / 65535.0
}

fn value_noise(x: f32, y: f32) -> f32 {
    let xi = x.floor();
    let yi = y.floor();
    let xf = x - xi;
    let yf = y - yi;
    let u = xf * xf * (3.0 - 2.0 * xf);
    let v = yf * yf * (3.0 - 2.0 * yf);
    let ix = xi.max(0.0) as u32;
    let iy = yi.max(0.0) as u32;
    let a = hash2(ix, iy);
    let b = hash2(ix + 1, iy);
    let c = hash2(ix, iy + 1);
    let d = hash2(ix + 1, iy + 1);
    (a + (b - a) * u) + ((c + (d - c) * u) - (a + (b - a) * u)) * v
}

/// 64x64 procedural bullet impact crater decal with chipped rim, hairline cracks, and soft alpha edge.
pub fn bullet_hole_decal_image() -> Image {
    let size = 64u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let ny = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let ang = ny.atan2(nx);
            let n = value_noise((x as f32) * 0.28 + 3.1, (y as f32) * 0.28 + 7.4);

            // Organic jagged crater core + dusty chipped halo + radial cracks
            let jitter = (n - 0.5) * 0.14;
            let crater = 1.0 - ((r + jitter - 0.18) / 0.16).clamp(0.0, 1.0);
            let rim = (1.0 - ((r + jitter - 0.34).abs() / 0.18)).clamp(0.0, 1.0);
            let crack_wave = (ang * 7.0 + n * 1.4).sin().abs();
            let crack = if r > 0.18 && r < 0.80 && crack_wave > 0.965 {
                (1.0 - (r - 0.18) / 0.62) * 0.72
            } else {
                0.0
            };
            let outer_fade = (1.0 - ((r - 0.62) / 0.32).clamp(0.0, 1.0)).powi(2);

            let alpha = (crater * 0.96 + rim * 0.52 + crack * 0.75).clamp(0.0, 1.0) * outer_fade;
            let lum = if crater > 0.45 {
                18.0 + n * 14.0
            } else if crack > 0.25 {
                30.0 + n * 20.0
            } else {
                104.0 + n * 34.0
            };
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = lum.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = (lum * 0.94).clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = (lum * 0.86).clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (alpha * 255.0).clamp(0.0, 255.0) as u8;
        }
    }
    Image::new(size, size, rgba).expect("64x64 bullet hole decal")
}

/// 128x128 organic weathering/scuff/dust stain alpha mask for breaking up large wall & floor tiling.
pub fn grunge_stain_decal_image() -> Image {
    let size = 128u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let ny = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let f1 = value_noise(x as f32 * 0.055 + 11.0, y as f32 * 0.055 + 5.0);
            let f2 = value_noise(x as f32 * 0.12 + 23.0, y as f32 * 0.12 + 19.0);
            let f3 = value_noise(x as f32 * 0.24 + 41.0, y as f32 * 0.24 + 37.0);
            let fbm = f1 * 0.52 + f2 * 0.31 + f3 * 0.17;
            let warped_r = r + (fbm - 0.5) * 0.42;
            let radial = (1.0 - ((warped_r - 0.18) / 0.72).clamp(0.0, 1.0)).powi(2);
            let blotch = ((fbm - 0.26) / 0.62).clamp(0.0, 1.0);
            let alpha = (radial * blotch).clamp(0.0, 1.0);

            let tone = 34.0 + f2 * 26.0;
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = tone.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = (tone * 0.90).clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = (tone * 0.78).clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (alpha * 255.0).clamp(0.0, 255.0) as u8;
        }
    }
    Image::new(size, size, rgba).expect("128x128 grunge stain decal")
}

/// 32x32 soft radial glowing dot for additive GPU particle sparks & explosion embers.
pub fn spark_particle_image() -> Image {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let ny = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let glow = (1.0 - r.clamp(0.0, 1.0)).powf(2.2);
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (glow * 255.0).clamp(0.0, 255.0) as u8;
        }
    }
    Image::new(size, size, rgba).expect("32x32 spark particle")
}

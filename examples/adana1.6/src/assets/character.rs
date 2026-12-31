//! Anatomically proportioned, 16-joint skinned & animated 3D CT and T soldiers.
//! Built from Codex Astra 6.3's rig blueprint and textured with Nano Banana PBR + normal maps.
//! Coordinate convention: +Y up, -Z forward, +X right, crown 1.80m, soles y = 0.00m.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat, Vec3, vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{
    Channel, ChannelValues, Clip, Geometry, Interpolation, MaterialAsset, ModelAsset, ModelNode,
    ModelPart, Rig, Sampler, Skin, SkinVertex, Sphere, Target, TextureRef, Trs, Vertex, Wrap,
};

// Nano Banana PBR uniform & ballistic armor textures + Sobel normal maps
const TEX_CHAR_CT: &[u8] = include_bytes!("../../assets/textures/char_ct.png");
const TEX_CHAR_CT_N: &[u8] = include_bytes!("../../assets/textures/char_ct_normal.png");
const TEX_CHAR_T: &[u8] = include_bytes!("../../assets/textures/char_t.png");
const TEX_CHAR_T_N: &[u8] = include_bytes!("../../assets/textures/char_t_normal.png");
const TEX_CHAR_KEVLAR: &[u8] = include_bytes!("../../assets/textures/char_kevlar.png");
const TEX_CHAR_KEVLAR_N: &[u8] = include_bytes!("../../assets/textures/char_kevlar_normal.png");

/// Animation clip indices for `AnimationPlayer`.
pub const CLIP_IDLE: u32 = 0;
pub const CLIP_RUN: u32 = 1;
pub const CLIP_CROUCH: u32 = 2;
/// Speed at which `CLIP_RUN` plays at 1.0x without foot skating (m/s).
pub const RUN_REF_SPEED: f32 = 4.6;

// 16-joint skeletal hierarchy (parents strictly before children)
const PELVIS: u16 = 0;
const SPINE: u16 = 1;
const CHEST: u16 = 2;
const HEAD: u16 = 3;
const R_ARM: u16 = 4;
const R_FORE: u16 = 5;
const R_HAND: u16 = 6;
const L_ARM: u16 = 7;
const L_FORE: u16 = 8;
const L_HAND: u16 = 9;
const R_THIGH: u16 = 10;
const R_SHIN: u16 = 11;
const R_FOOT: u16 = 12;
const L_THIGH: u16 = 13;
const L_SHIN: u16 = 14;
const L_FOOT: u16 = 15;

const HIP_Y: f32 = 0.960;
const KNEE_Y: f32 = 0.520;
const ANKLE_Y: f32 = 0.080;
const THIGH_LEN: f32 = HIP_Y - KNEE_Y; // 0.440
const SHIN_LEN: f32 = KNEE_Y - ANKLE_Y; // 0.440

const JOINTS: [(Option<u16>, Vec3); 16] = [
    (None, Vec3::new(0.0, 0.960, 0.0)),           // 0 Pelvis
    (Some(PELVIS), Vec3::new(0.0, 1.120, 0.0)),   // 1 Spine
    (Some(SPINE), Vec3::new(0.0, 1.350, -0.015)), // 2 Chest
    (Some(CHEST), Vec3::new(0.0, 1.565, -0.025)), // 3 Head
    (Some(CHEST), Vec3::new(0.205, 1.475, -0.015)),  // 4 R upper arm
    (Some(R_ARM), Vec3::new(0.265, 1.225, -0.185)),  // 5 R forearm
    (Some(R_FORE), Vec3::new(0.105, 1.345, -0.365)), // 6 R hand
    (Some(CHEST), Vec3::new(-0.205, 1.475, -0.015)), // 7 L upper arm
    (Some(L_ARM), Vec3::new(-0.255, 1.270, -0.240)), // 8 L forearm
    (Some(L_FORE), Vec3::new(-0.065, 1.350, -0.450)),// 9 L hand
    (Some(PELVIS), Vec3::new(0.105, 0.960, 0.0)),  // 10 R thigh
    (Some(R_THIGH), Vec3::new(0.105, 0.520, 0.0)), // 11 R shin
    (Some(R_SHIN), Vec3::new(0.105, 0.080, 0.0)),  // 12 R foot
    (Some(PELVIS), Vec3::new(-0.105, 0.960, 0.0)), // 13 L thigh
    (Some(L_THIGH), Vec3::new(-0.105, 0.520, 0.0)),// 14 L shin
    (Some(L_SHIN), Vec3::new(-0.105, 0.080, 0.0)), // 15 L foot
];

type WeightFn = dyn Fn(Vec3) -> SkinVertex;

fn rigid(j: u16) -> SkinVertex {
    SkinVertex { joints: [j, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn blend_y(upper: u16, lower: u16, y_mid: f32, width: f32) -> impl Fn(Vec3) -> SkinVertex {
    move |p: Vec3| {
        let t = smoothstep(y_mid + width * 0.5, y_mid - width * 0.5, p.y);
        SkinVertex { joints: [upper, lower, 0, 0], weights: [1.0 - t, t, 0.0, 0.0] }
    }
}

fn blend_axis(a: u16, b: u16, pa: Vec3, pb: Vec3, frac: f32, width: f32) -> impl Fn(Vec3) -> SkinVertex {
    let ab = pb - pa;
    let len = ab.length().max(1e-4);
    let dir = ab / len;
    let mid = len * frac;
    move |p: Vec3| {
        let proj = (p - pa).dot(dir);
        let t = smoothstep(mid - width * 0.5, mid + width * 0.5, proj);
        SkinVertex { joints: [a, b, 0, 0], weights: [1.0 - t, t, 0.0, 0.0] }
    }
}

/// Skinned organic mesh builder with automatic tangent generation for PBR normal mapping.
#[derive(Default)]
struct SkinnedMesh {
    vertices: Vec<Vertex>,
    skin: Vec<SkinVertex>,
    indices: Vec<u32>,
}

impl SkinnedMesh {
    fn push_vert(&mut self, pos: Vec3, normal: Vec3, uv: [f32; 2], tangent: Vec3, w: SkinVertex) -> u32 {
        let idx = self.vertices.len() as u32;
        let n = normal.normalize_or_zero();
        let t = (tangent - n * n.dot(tangent)).normalize_or_zero();
        let t = if t.length_squared() < 1e-6 {
            let fallback = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
            n.cross(fallback).normalize_or_zero()
        } else {
            t
        };
        self.vertices.push(Vertex {
            position: pos.to_array(),
            normal: n.to_array(),
            uv,
            tangent: [t.x, t.y, t.z, 1.0],
        });
        self.skin.push(w);
        idx
    }

    /// Add an outward-facing smooth ellipsoid (for head, pelvis, helmet, shoulders, knees).
    fn ellipsoid(&mut self, center: Vec3, radii: Vec3, segs: u32, rings: u32, wfn: &WeightFn) {
        self.ellipsoid_arc(center, radii, -PI * 0.5, PI * 0.5, segs, rings, wfn);
    }

    /// Partial or full ellipsoid dome (`lat0..=lat1` in radians).
    fn ellipsoid_arc(
        &mut self,
        center: Vec3,
        radii: Vec3,
        lat0: f32,
        lat1: f32,
        segs: u32,
        rings: u32,
        wfn: &WeightFn,
    ) {
        let base = self.vertices.len() as u32;
        for r in 0..=rings {
            let v = r as f32 / rings as f32;
            let lat = lat0 + (lat1 - lat0) * v;
            let (sl, cl) = lat.sin_cos();
            for s in 0..=segs {
                let u = s as f32 / segs as f32;
                let lon = u * TAU;
                let (sn, cn) = lon.sin_cos();
                let unit = vec3(cn * cl, sl, sn * cl);
                let pos = center + unit * radii;
                let normal = vec3(unit.x / radii.x.max(1e-4), unit.y / radii.y.max(1e-4), unit.z / radii.z.max(1e-4));
                let tang = vec3(-sn, 0.0, cn);
                self.push_vert(pos, normal, [u * 2.0, v * 2.0], tang, wfn(pos));
            }
        }
        let stride = segs + 1;
        for r in 0..rings {
            for s in 0..segs {
                let a = base + r * stride + s;
                let b = a + 1;
                let c = a + stride;
                let d = c + 1;
                // Outward CCW winding matching limb()
                self.indices.extend([a, d, b, a, c, d]);
            }
        }
    }

    /// Tapered elliptical capsule between `p0` and `p1` with rounded caps (arms, legs, torso, neck).
    fn limb(
        &mut self,
        p0: Vec3,
        p1: Vec3,
        r0: (f32, f32), // (rx, rz) at p0
        r1: (f32, f32), // (rx, rz) at p1
        segs: u32,
        stacks: u32,
        wfn: &WeightFn,
    ) {
        let axis = p1 - p0;
        let len = axis.length().max(1e-4);
        let up = axis / len;
        let ref_v = if up.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
        let right = up.cross(ref_v).normalize();
        let fwd = right.cross(up).normalize();

        let base = self.vertices.len() as u32;
        for k in 0..=stacks {
            let t = k as f32 / stacks as f32;
            let c = p0.lerp(p1, t);
            // Subtle organic taper & round ends
            let end_bulge = if k == 0 || k == stacks { 0.82 } else { 1.0 };
            let rx = (r0.0 + (r1.0 - r0.0) * t) * end_bulge;
            let rz = (r0.1 + (r1.1 - r0.1) * t) * end_bulge;
            for s in 0..=segs {
                let u = s as f32 / segs as f32;
                let a = u * TAU;
                let (sa, ca) = a.sin_cos();
                let local = right * (ca * rx) + fwd * (sa * rz);
                let pos = c + local;
                let normal = (right * (ca / rx.max(1e-4)) + fwd * (sa / rz.max(1e-4))).normalize_or_zero();
                let tang = (-right * sa + fwd * ca).normalize_or_zero();
                self.push_vert(pos, normal, [u * 1.5, t * (len * 2.5).max(0.5)], tang, wfn(pos));
            }
        }
        let stride = segs + 1;
        for k in 0..stacks {
            for s in 0..segs {
                let a = base + k * stride + s;
                let b = a + 1;
                let c = a + stride;
                let d = c + 1;
                self.indices.extend([a, d, b, a, c, d]);
            }
        }
        // End caps (spheres at ends so joints never show gaps when bending!)
        self.ellipsoid(p0, vec3(r0.0 * 0.92, r0.0 * 0.72, r0.1 * 0.92), segs.min(10), 4, wfn);
        self.ellipsoid(p1, vec3(r1.0 * 0.92, r1.0 * 0.72, r1.1 * 0.92), segs.min(10), 4, wfn);
    }

    /// Outward-facing textured box (for tactical pouches, plate carrier, radio, boots, rifle parts).
    fn box_part(&mut self, min: Vec3, max: Vec3, uv_scale: f32, wfn: &WeightFn) {
        let (x0, y0, z0) = (min.x, min.y, min.z);
        let (x1, y1, z1) = (max.x, max.y, max.z);
        let sx = ((x1 - x0) / uv_scale).max(0.25);
        let sy = ((y1 - y0) / uv_scale).max(0.25);
        let sz = ((z1 - z0) / uv_scale).max(0.25);
        let faces = [
            ([vec3(x0, y0, z1), vec3(x1, y0, z1), vec3(x1, y1, z1), vec3(x0, y1, z1)], Vec3::Z, Vec3::X, sx, sy),
            ([vec3(x1, y0, z0), vec3(x0, y0, z0), vec3(x0, y1, z0), vec3(x1, y1, z0)], -Vec3::Z, -Vec3::X, sx, sy),
            ([vec3(x1, y0, z1), vec3(x1, y0, z0), vec3(x1, y1, z0), vec3(x1, y1, z1)], Vec3::X, -Vec3::Z, sz, sy),
            ([vec3(x0, y0, z0), vec3(x0, y0, z1), vec3(x0, y1, z1), vec3(x0, y1, z0)], -Vec3::X, Vec3::Z, sz, sy),
            ([vec3(x0, y1, z1), vec3(x1, y1, z1), vec3(x1, y1, z0), vec3(x0, y1, z0)], Vec3::Y, Vec3::X, sx, sz),
            ([vec3(x0, y0, z0), vec3(x1, y0, z0), vec3(x1, y0, z1), vec3(x0, y0, z1)], -Vec3::Y, Vec3::X, sx, sz),
        ];
        for (pts, n, t, uw, uh) in faces {
            let uvs = [[0.0, uh], [uw, uh], [uw, 0.0], [0.0, 0.0]];
            let base = self.vertices.len() as u32;
            for (p, uv) in pts.into_iter().zip(uvs) {
                self.push_vert(p, n, uv, t, wfn(p));
            }
            self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    fn into_geometry(self) -> Geometry {
        let bounds = Sphere::of(&self.vertices);
        Geometry { vertices: self.vertices, skin: self.skin, indices: self.indices, bounds }
    }
}

fn decode_png(bytes: &[u8]) -> Arc<Image> {
    Arc::new(
        Image::from_png(bytes).unwrap_or_else(|_| Image::new(1, 1, vec![160, 160, 160, 255]).unwrap()),
    )
}

fn repeat_sampler() -> Sampler {
    Sampler { wrap_u: Wrap::Repeat, wrap_v: Wrap::Repeat, ..Sampler::default() }
}

fn pbr_tex(color: [f32; 4], img: u32, nrm: u32, metallic: f32, roughness: f32) -> MaterialAsset {
    let s = repeat_sampler();
    MaterialAsset {
        base_color: color,
        metallic,
        roughness,
        normal_scale: 1.15,
        base_image: Some(TextureRef { image: img, sampler: s }),
        normal_image: Some(TextureRef { image: nrm, sampler: s }),
        ..MaterialAsset::default()
    }
}

fn solid(color: [f32; 4], metallic: f32, roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: color, metallic, roughness, ..MaterialAsset::default() }
}

/// Build an anatomically proportioned, 16-joint skinned & animated CT or T soldier model.
pub fn soldier_model(is_terrorist: bool) -> ModelAsset {
    // 4 material buckets (weapon is attached dynamically via BoneSocket on "r_hand"):
    // 0 = Uniform cloth (Nano Banana CT navy or T olive/desert + normal map)
    // 1 = Kevlar / Tactical Gear / Boots / Helmet (Nano Banana Kevlar MOLLE + normal map)
    // 2 = Skin / Face / Balaclava
    // 3 = Accent (CT smoked blue visor OR T burnt-orange headband & amber goggles)
    let mut m_cloth = SkinnedMesh::default();
    let mut m_gear = SkinnedMesh::default();
    let mut m_face = SkinnedMesh::default();
    let mut m_accent = SkinnedMesh::default();

    // ==================== 1. TORSO, PELVIS & TACTICAL CARRIER ====================
    let torso_w = blend_y(CHEST, PELVIS, 1.12, 0.20);
    let pelvis_w = |_: Vec3| rigid(PELVIS);
    let chest_w = |_: Vec3| rigid(CHEST);
    let head_w = |_: Vec3| rigid(HEAD);

    // Pelvis & sculpted tapered waist -> broad athletic chest
    m_cloth.ellipsoid(vec3(0.0, 0.955, 0.0), vec3(0.175, 0.115, 0.125), 14, 7, &pelvis_w);
    m_cloth.limb(vec3(0.0, 0.96, 0.0), vec3(0.0, 1.18, -0.005), (0.155, 0.110), (0.165, 0.118), 14, 4, &torso_w);
    m_cloth.limb(vec3(0.0, 1.16, -0.005), vec3(0.0, 1.48, -0.015), (0.165, 0.118), (0.205, 0.130), 14, 5, &torso_w);
    // Tactical duty belt
    m_gear.limb(vec3(0.0, 0.97, 0.0), vec3(0.0, 1.03, 0.0), (0.172, 0.124), (0.172, 0.124), 14, 1, &pelvis_w);

    if is_terrorist {
        // Terrorist: lighter tactical chest harness, diagonal straps, compact mag pouches
        m_gear.box_part(vec3(-0.155, 1.11, -0.145), vec3(0.155, 1.38, 0.125), 0.35, &chest_w);
        for mx in [-0.095, 0.0, 0.095] {
            m_gear.box_part(vec3(mx - 0.036, 1.12, -0.175), vec3(mx + 0.036, 1.25, -0.135), 0.25, &chest_w);
        }
        // Shoulder straps
        for sx in [-0.12, 0.12] {
            m_gear.box_part(vec3(sx - 0.03, 1.36, -0.11), vec3(sx + 0.03, 1.50, 0.09), 0.25, &chest_w);
        }
    } else {
        // Counter-Terrorist: broad heavy ballistic Kevlar plate carrier + shoulder pads + rear radio!
        m_gear.box_part(vec3(-0.195, 1.10, -0.160), vec3(0.195, 1.46, 0.145), 0.38, &chest_w);
        // Three front STANAG pouches + chest admin pouch
        for mx in [-0.11, 0.0, 0.11] {
            m_gear.box_part(vec3(mx - 0.042, 1.12, -0.195), vec3(mx + 0.042, 1.27, -0.155), 0.25, &chest_w);
        }
        m_gear.box_part(vec3(-0.08, 1.31, -0.185), vec3(0.08, 1.41, -0.155), 0.25, &chest_w);
        // Rear tactical radio & antenna + armored collar
        m_gear.box_part(vec3(-0.12, 1.14, 0.140), vec3(0.12, 1.40, 0.220), 0.30, &chest_w);
        m_gear.limb(vec3(0.09, 1.40, 0.18), vec3(0.11, 1.66, 0.20), (0.008, 0.008), (0.005, 0.005), 6, 2, &chest_w);
        // Heavy shoulder armor pads
        for sx in [-0.21, 0.21] {
            m_gear.ellipsoid(vec3(sx, 1.45, -0.015), vec3(0.085, 0.075, 0.095), 10, 5, &chest_w);
        }
    }

    // ==================== 2. NECK, HEAD & FACTION HEADGEAR ====================
    let neck_w = blend_y(HEAD, CHEST, 1.53, 0.07);
    m_face.limb(vec3(0.0, 1.47, -0.018), vec3(0.0, 1.59, -0.024), (0.062, 0.062), (0.056, 0.056), 10, 2, &neck_w);
    // Anatomical egg-shaped head (crown ~1.785m)
    let head_c = vec3(0.0, 1.665, -0.025);
    if is_terrorist {
        // Dark knit balaclava covering skull + visible skin around eyes
        m_gear.ellipsoid(head_c, vec3(0.092, 0.118, 0.105), 14, 9, &head_w);
        // Exposed skin bridge across eyes
        m_face.ellipsoid(head_c + vec3(0.0, 0.012, -0.078), vec3(0.068, 0.028, 0.036), 10, 5, &head_w);
        // Iconic burnt-orange Terrorist headband + dual amber tactical goggles!
        m_accent.limb(
            head_c + vec3(0.0, 0.042, 0.0),
            head_c + vec3(0.0, 0.084, 0.0),
            (0.098, 0.110),
            (0.096, 0.108),
            14,
            1,
            &head_w,
        );
        // Twin amber goggle lenses on forehead/eyes
        for gx in [-0.038, 0.038] {
            m_accent.ellipsoid(head_c + vec3(gx, 0.018, -0.098), vec3(0.032, 0.024, 0.022), 10, 5, &head_w);
        }
    } else {
        // CT face under helmet + rounded PASGT/GIGN ballistic helmet + wide smoked curved visor!
        m_face.ellipsoid(head_c, vec3(0.088, 0.114, 0.100), 14, 8, &head_w);
        // Ballistic helmet dome covering top & ears (crown at 1.80m!)
        m_gear.ellipsoid_arc(head_c + vec3(0.0, 0.018, 0.008), vec3(0.118, 0.118, 0.128), -0.22, PI * 0.5, 16, 8, &head_w);
        // Raised helmet rim & NVG front mount
        m_gear.limb(
            head_c + vec3(0.0, 0.010, 0.005),
            head_c + vec3(0.0, 0.030, 0.005),
            (0.122, 0.132),
            (0.120, 0.130),
            16,
            1,
            &head_w,
        );
        // Wide smoked ballistic visor across front (-Z)
        m_accent.ellipsoid(head_c + vec3(0.0, 0.010, -0.085), vec3(0.098, 0.042, 0.042), 12, 6, &head_w);
    }

    // ==================== 3. ARTICULATED ARMS, GLOVES & CRADLED RIFLE ====================
    for &(sh_j, el_j, hd_j) in &[(R_ARM, R_FORE, R_HAND), (L_ARM, L_FORE, L_HAND)] {
        let p_sh = JOINTS[sh_j as usize].1;
        let p_el = JOINTS[el_j as usize].1;
        let p_hd = JOINTS[hd_j as usize].1;
        let upper_w = blend_axis(CHEST, sh_j, vec3(0.0, p_sh.y, p_sh.z), p_el, 0.25, 0.10);
        let lower_w = blend_axis(sh_j, el_j, p_sh, p_hd, 0.50, 0.08);
        let hand_w = move |_: Vec3| rigid(hd_j);

        m_cloth.limb(p_sh, p_el, (0.072, 0.068), (0.056, 0.054), 10, 3, &upper_w);
        if is_terrorist {
            // Rolled sleeve cuff + bare tanned forearm for classic T silhouette!
            m_cloth.ellipsoid(p_el, vec3(0.064, 0.052, 0.064), 10, 5, &lower_w);
            m_face.limb(p_el, p_hd, (0.052, 0.050), (0.040, 0.038), 10, 3, &lower_w);
        } else {
            m_cloth.limb(p_el, p_hd, (0.056, 0.054), (0.044, 0.042), 10, 3, &lower_w);
        }
        // Tactical gloved hand
        m_gear.ellipsoid(p_hd, vec3(0.046, 0.042, 0.055), 8, 5, &hand_w);
    }

    // Right hand stays clear so remote soldiers carry their live Sculta 3D weapon via BoneSocket on "r_hand".

    // ==================== 4. ARTICULATED LEGS, KNEE PADS & COMBAT BOOTS ====================
    for &(th_j, sh_j, ft_j, sx) in &[
        (R_THIGH, R_SHIN, R_FOOT, 0.105_f32),
        (L_THIGH, L_SHIN, L_FOOT, -0.105_f32),
    ] {
        let p_hip = vec3(sx, HIP_Y, 0.0);
        let p_knee = vec3(sx, KNEE_Y, 0.0);
        let p_ank = vec3(sx, ANKLE_Y, 0.0);
        let thigh_w = blend_y(PELVIS, th_j, HIP_Y - 0.04, 0.11);
        let leg_w = blend_y(th_j, sh_j, KNEE_Y, 0.09);
        let knee_w = move |_: Vec3| rigid(sh_j);
        let foot_w = move |_: Vec3| rigid(ft_j);

        // Muscular thigh & tapered calf
        m_cloth.limb(p_hip, p_knee, (0.096, 0.100), (0.072, 0.074), 12, 4, &thigh_w);
        m_cloth.limb(p_knee, p_ank, (0.072, 0.076), (0.050, 0.054), 12, 4, &leg_w);

        // Hard tactical knee pad (prominent on CT, subtle on T)
        if !is_terrorist {
            m_gear.ellipsoid(vec3(sx, KNEE_Y + 0.01, -0.068), vec3(0.058, 0.072, 0.036), 10, 5, &knee_w);
        }
        // Combat boot (soles planted cleanly at y = 0.00m, toe pointing -Z!)
        m_gear.box_part(vec3(sx - 0.056, 0.0, -0.175), vec3(sx + 0.056, 0.125, 0.085), 0.30, &foot_w);
        m_gear.ellipsoid(vec3(sx, 0.062, -0.165), vec3(0.054, 0.052, 0.055), 8, 5, &foot_w);
    }

    // ==================== 5. ASSEMBLE MULTI-MATERIAL SKINNED MODEL & RIG ====================
    let images = vec![
        decode_png(if is_terrorist { TEX_CHAR_T } else { TEX_CHAR_CT }),     // 0
        decode_png(if is_terrorist { TEX_CHAR_T_N } else { TEX_CHAR_CT_N }), // 1
        decode_png(TEX_CHAR_KEVLAR),                                         // 2
        decode_png(TEX_CHAR_KEVLAR_N),                                       // 3
    ];

    let (cloth_tint, gear_tint, face_col, accent_col) = if is_terrorist {
        (
            [1.18, 1.15, 1.05, 1.0], // warm olive/desert fatigues
            [0.72, 0.68, 0.60, 1.0], // dusty tactical harness & balaclava
            [0.74, 0.56, 0.44, 1.0], // sun-tanned skin
            [0.86, 0.34, 0.14, 1.0], // burnt-orange headband & amber goggles
        )
    } else {
        (
            [1.18, 1.24, 1.34, 1.0], // crisp CT navy tactical ripstop
            [0.82, 0.86, 0.92, 1.0], // dark Kevlar armor & helmet
            [0.76, 0.60, 0.48, 1.0], // skin
            [0.26, 0.52, 0.78, 1.0], // smoked tactical visor
        )
    };

    let materials = vec![
        pbr_tex(cloth_tint, 0, 1, 0.04, 0.84),  // 0: Uniform
        pbr_tex(gear_tint, 2, 3, 0.12, 0.72),   // 1: Kevlar / Helmet / Boots
        solid(face_col, 0.0, 0.72),             // 2: Skin
        solid(accent_col, 0.25, 0.22),          // 3: Visor / Headband
    ];

    let mut geometries = Vec::new();
    let mut parts = Vec::new();
    for (mi, buf) in [m_cloth, m_gear, m_face, m_accent].into_iter().enumerate() {
        if !buf.vertices.is_empty() {
            let gi = geometries.len() as u32;
            geometries.push(buf.into_geometry());
            parts.push(ModelPart { node: 0, geometry: gi, material: mi as u32 });
        }
    }

    build_rigged_model(geometries, parts, materials, images)
}

// ==================== SKELETON & ANIMATION CLIPS (IDLE, RUN, CROUCH) ====================

#[derive(Default)]
struct PoseFrame {
    turns: Vec<(u16, Quat)>,
    moves: Vec<(u16, Vec3)>,
}

/// Two-bone leg IK for our -Z-forward right-handed skeleton!
/// Positive X rotation swings a hanging thigh forward (-Z); negative X bends the knee back (+Z).
fn solve_leg_neg_z(down: f32, forward: f32, toe: f32) -> [Quat; 3] {
    let reach = down
        .hypot(forward)
        .clamp((THIGH_LEN - SHIN_LEN).abs() + 1e-3, THIGH_LEN + SHIN_LEN - 1e-4);
    let towards = forward.atan2(down);
    let law = |a: f32, b: f32| ((a * a + reach * reach - b * b) / (2.0 * a * reach)).clamp(-1.0, 1.0).acos();
    let hip = law(THIGH_LEN, SHIN_LEN);
    let ankle = law(SHIN_LEN, THIGH_LEN);
    let upper = towards + hip;
    let lower = towards - ankle;
    [
        Quat::from_rotation_x(upper),
        Quat::from_rotation_x(lower - upper),
        Quat::from_rotation_x(-lower + toe),
    ]
}

fn gait_foot(phase: f32) -> (f32, f32) {
    let duty = 0.38;
    let reach = 0.34;
    let lift = 0.16;
    let p = phase.rem_euclid(1.0);
    if p < duty {
        return (reach * (1.0 - 2.0 * p / duty), 0.0);
    }
    let q = (p - duty) / (1.0 - duty);
    let forward = -reach * (PI * q).cos();
    (forward, lift * (PI * q.powf(0.85)).sin())
}

fn idle_frame(phase: f32) -> PoseFrame {
    let mut f = PoseFrame::default();
    let breath = 0.5 - 0.5 * (TAU * phase).cos();
    let sway = (TAU * phase).sin();
    let dy = -0.012 + 0.006 * breath;
    let hip_y = HIP_Y + dy;

    f.moves.push((PELVIS, vec3(0.0, dy, 0.0)));
    f.turns.push((PELVIS, Quat::IDENTITY));
    f.turns.push((SPINE, Quat::from_rotation_x((-3.0 + 1.4 * breath).to_radians())));
    f.turns.push((
        CHEST,
        Quat::from_rotation_x((-4.0 + 2.0 * breath).to_radians())
            * Quat::from_rotation_y((0.8 * sway).to_radians()),
    ));
    f.turns.push((
        HEAD,
        Quat::from_rotation_x((7.0 - 3.0 * breath).to_radians())
            * Quat::from_rotation_y((-0.6 * sway).to_radians()),
    ));

    let legs = solve_leg_neg_z(hip_y - ANKLE_Y, 0.0, 0.0);
    for (th, sh, ft) in [(R_THIGH, R_SHIN, R_FOOT), (L_THIGH, L_SHIN, L_FOOT)] {
        f.turns.extend([(th, legs[0]), (sh, legs[1]), (ft, legs[2])]);
    }
    f
}

fn run_frame(phase: f32) -> PoseFrame {
    let mut f = PoseFrame::default();
    let hop = (TAU * (phase - 0.18)).sin().abs();
    let swing = (TAU * phase).cos();
    let dy = -0.075 + 0.048 * hop;
    let hip_y = HIP_Y + dy;

    f.moves.push((PELVIS, vec3(0.0, dy, 0.0)));
    f.turns.push((PELVIS, Quat::from_rotation_y((5.0 * swing).to_radians())));
    f.turns.push((SPINE, Quat::from_rotation_x((-9.5 - 1.5 * hop).to_radians())));
    f.turns.push((
        CHEST,
        Quat::from_rotation_x((-6.5 - 1.5 * hop).to_radians())
            * Quat::from_rotation_y((-8.0 * swing).to_radians())
            * Quat::from_rotation_z((-2.0 * swing).to_radians()),
    ));
    f.turns.push((
        HEAD,
        Quat::from_rotation_x((15.0 + 3.0 * hop).to_radians())
            * Quat::from_rotation_y((4.0 * swing).to_radians()),
    ));

    for (idx, (th, sh, ft)) in [(R_THIGH, R_SHIN, R_FOOT), (L_THIGH, L_SHIN, L_FOOT)].into_iter().enumerate() {
        let (fwd, up) = gait_foot(phase + 0.5 * idx as f32);
        let turns = solve_leg_neg_z(hip_y - ANKLE_Y - up, fwd, up * 1.4);
        f.turns.extend([(th, turns[0]), (sh, turns[1]), (ft, turns[2])]);
    }
    f
}

fn crouch_frame(phase: f32) -> PoseFrame {
    let mut f = PoseFrame::default();
    let breath = 0.5 - 0.5 * (TAU * phase).cos();
    let dy = -0.330 + 0.008 * breath;
    let hip_y = HIP_Y + dy;

    f.moves.push((PELVIS, vec3(0.0, dy, 0.12)));
    f.turns.push((PELVIS, Quat::IDENTITY));
    f.turns.push((SPINE, Quat::from_rotation_x((-15.0 + 1.5 * breath).to_radians())));
    f.turns.push((CHEST, Quat::from_rotation_x((-9.0 + 1.5 * breath).to_radians())));
    f.turns.push((HEAD, Quat::from_rotation_x((24.0 - 2.5 * breath).to_radians())));

    let r_leg = solve_leg_neg_z(hip_y - ANKLE_Y, 0.14, 0.0);
    let l_leg = solve_leg_neg_z(hip_y - ANKLE_Y, -0.06, 0.0);
    f.turns.extend([
        (R_THIGH, r_leg[0]), (R_SHIN, r_leg[1]), (R_FOOT, r_leg[2]),
        (L_THIGH, l_leg[0]), (L_SHIN, l_leg[1]), (L_FOOT, l_leg[2]),
    ]);
    f
}

fn build_rigged_model(
    geometries: Vec<Geometry>,
    parts: Vec<ModelPart>,
    materials: Vec<MaterialAsset>,
    images: Vec<Arc<Image>>,
) -> ModelAsset {
    let rest = |j: u16| JOINTS[usize::from(j)].1;
    let local = |j: u16| {
        let (parent, at) = JOINTS[usize::from(j)];
        Trs { translation: (at - parent.map_or(Vec3::ZERO, rest)).to_array(), ..Trs::default() }
    };
    let ids = 0..JOINTS.len() as u16;
    let make_node = |parent, trs: Trs| ModelNode { parent, local: trs.matrix().to_cols_array_2d() };

    let mut nodes = vec![make_node(None, Trs::default())];
    nodes.extend(ids.clone().map(|j| make_node(JOINTS[usize::from(j)].0.map(|p| 1 + u32::from(p)), local(j))));
    let targets: Vec<Target> = ids.clone().map(|j| Target { node: 1 + u32::from(j), rest: local(j) }).collect();

    let clip_defs: [(&str, f32, u32, fn(f32) -> PoseFrame); 3] = [
        ("idle", 3.2, 24, idle_frame),
        ("run", 0.64, 24, run_frame),
        ("crouch", 2.4, 16, crouch_frame),
    ];

    let clips = clip_defs
        .into_iter()
        .map(|(name, duration, keys, sampler)| {
            let times: Vec<f32> = (0..=keys).map(|k| k as f32 / keys as f32 * duration).collect();
            let frames: Vec<PoseFrame> = (0..=keys).map(|k| sampler((k % keys) as f32 / keys as f32)).collect();
            let chan = |j: u16, values| Channel {
                target: u32::from(j),
                times: times.clone(),
                interpolation: Interpolation::Linear,
                values,
            };
            let turns = frames[0].turns.iter().map(|&(j, _)| {
                let vals = frames
                    .iter()
                    .map(|fr| fr.turns.iter().find(|t| t.0 == j).map_or(Quat::IDENTITY, |t| t.1).to_array())
                    .collect();
                chan(j, ChannelValues::Rotation(vals))
            });
            let moves = frames[0].moves.iter().map(|&(j, _)| {
                let base = Vec3::from(local(j).translation);
                let vals = frames
                    .iter()
                    .map(|fr| (base + fr.moves.iter().find(|m| m.0 == j).map_or(Vec3::ZERO, |m| m.1)).to_array())
                    .collect();
                chan(j, ChannelValues::Translation(vals))
            });
            Clip { name: name.into(), duration, channels: turns.chain(moves).collect() }
        })
        .collect();

    let node_names = [
        "root", "pelvis", "spine", "chest", "head",
        "r_arm", "r_fore", "r_hand",
        "l_arm", "l_fore", "l_hand",
        "r_thigh", "r_shin", "r_foot",
        "l_thigh", "l_shin", "l_foot",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    ModelAsset {
        geometries,
        nodes,
        node_names,
        parts,
        materials,
        images,
        rig: Rig {
            skins: vec![Skin {
                joints: ids.clone().map(|j| 1 + u32::from(j)).collect(),
                inverse_bind: ids.map(|j| Mat4::from_translation(-rest(j)).to_cols_array_2d()).collect(),
            }],
            skinned_nodes: vec![(0, 0)],
            targets,
            clips,
        },
    }
}

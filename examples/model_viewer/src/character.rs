//! The little figure at the rim of the table: capsules on a skeleton of eleven joints, with a
//! walk and a wave. It goes through the GLB importer like the rest of the scene, and stands still
//! in the world, so that the table turning under it looks like the ground it walks over.

use std::f32::consts::{FRAC_PI_2, TAU};

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::prelude::Ctx;
use efeengine_render3d::AnimationPlayer;
use efeengine_render3d::contract::{
    Channel, ChannelValues, Clip, Geometry, Interpolation, MaterialAsset, ModelAsset, ModelNode, ModelPart, Rig, Skin, SkinVertex, Sphere,
    Target, Trs, Vertex,
};

use crate::Viewer;

/// Outside what turns on the table, so nothing runs through it.
pub const PLACE: Vec3 = Vec3::new(1.75, 0.0, 0.75);
pub const NAME: &str = "Figure";
/// Index is the clip of the model.
pub const CLIPS: [&str; 2] = ["walk", "wave"];
/// Seconds a clip takes to replace the other.
pub const BLEND_SECONDS: f32 = 0.3;
/// Keys per clip, each a second long.
const KEYS: u32 = 16;

/// It faces where the table's surface comes from.
pub fn facing() -> Quat {
    Quat::from_rotation_y((-PLACE.z).atan2(PLACE.x))
}

/// Marks the entity.
pub struct Figure;

const HIPS: u16 = 0;
const CHEST: u16 = 1;
const HEAD: u16 = 2;
const SHOULDER: [u16; 2] = [3, 5];
const ELBOW: [u16; 2] = [4, 6];
const HIP: [u16; 2] = [7, 9];
const KNEE: [u16; 2] = [8, 10];
/// The figure's left is +X.
const SIDE: [f32; 2] = [1.0, -1.0];

/// Parent and where the joint is at rest, figure facing +Z with its feet at y = 0.
const JOINTS: [(Option<u16>, [f32; 3]); 11] = [
    (None, [0.0, 0.52, 0.0]),
    (Some(HIPS), [0.0, 0.68, 0.0]),
    (Some(CHEST), [0.0, 0.90, 0.0]),
    (Some(CHEST), [0.17, 0.83, 0.0]),
    (Some(3), [0.19, 0.64, 0.0]),
    (Some(CHEST), [-0.17, 0.83, 0.0]),
    (Some(5), [-0.19, 0.64, 0.0]),
    (Some(HIPS), [0.08, 0.52, 0.0]),
    (Some(7), [0.08, 0.29, 0.0]),
    (Some(HIPS), [-0.08, 0.52, 0.0]),
    (Some(9), [-0.08, 0.29, 0.0]),
];

fn rest(joint: u16) -> Vec3 {
    Vec3::from(JOINTS[usize::from(joint)].1)
}

/// Two joints and the share of the second.
type Weights = (u16, u16, f32);

fn rigid(joint: u16) -> impl Fn(Vec3) -> Weights {
    move |_| (joint, joint, 0.0)
}

/// From `upper` above `at` to `lower` below it, mixed over `width`.
fn bend(upper: u16, lower: u16, at: f32, width: f32) -> impl Fn(Vec3) -> Weights {
    move |p| (upper, lower, ((at - p.y) / width + 0.5).clamp(0.0, 1.0))
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Vertex>,
    skin: Vec<SkinVertex>,
    indices: Vec<u32>,
}

impl Mesh {
    /// A tube from `a` to `b` with round ends of radius `ra` and `rb`; a sphere if they are one point.
    fn capsule(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32, weights: impl Fn(Vec3) -> Weights) {
        const SIDES: u32 = 16;
        const CAP: u32 = 5;
        const LENGTH: u32 = 12;
        let along = (b - a).try_normalize().unwrap_or(Vec3::Y);
        let u = along.any_orthonormal_vector();
        let w = u.cross(along);
        // (centre, radius, latitude) from one pole to the other
        let caps = (0..=CAP).map(|i| (a, ra, FRAC_PI_2 * (i as f32 / CAP as f32 - 1.0)));
        let body = (1..LENGTH).map(|i| {
            let t = i as f32 / LENGTH as f32;
            (a.lerp(b, t), ra + (rb - ra) * t, 0.0)
        });
        let top = (0..=CAP).map(|i| (b, rb, FRAC_PI_2 * i as f32 / CAP as f32));
        let rings: Vec<_> = caps.chain(body).chain(top).collect();
        let first = self.vertices.len() as u32;
        for &(centre, radius, latitude) in &rings {
            for side in 0..=SIDES {
                let (sin, cos) = (side as f32 / SIDES as f32 * TAU).sin_cos();
                let normal = (u * sin + w * cos) * latitude.cos() + along * latitude.sin();
                let position = centre + normal * radius;
                self.vertices.push(Vertex {
                    position: position.to_array(),
                    normal: normal.to_array(),
                    uv: [side as f32 / SIDES as f32, 0.0],
                    tangent: [0.0; 4],
                });
                let (j0, j1, share) = weights(position);
                // the importer's form: an unweighted slot names joint 0
                let joints = [if share < 1.0 { j0 } else { 0 }, if share > 0.0 { j1 } else { 0 }, 0, 0];
                self.skin.push(SkinVertex { joints, weights: [1.0 - share, share, 0.0, 0.0] });
            }
        }
        for ring in 0..rings.len() as u32 - 1 {
            for side in 0..SIDES {
                let i = first + ring * (SIDES + 1) + side;
                let above = i + SIDES + 1;
                self.indices.extend([i, i + 1, above + 1, i, above + 1, above]);
            }
        }
    }

    fn geometry(self) -> Geometry {
        let bounds = Sphere::of(&self.vertices);
        Geometry { vertices: self.vertices, indices: self.indices, bounds, skin: self.skin }
    }
}

/// Shirt and shoes, skin, trousers, hair and eyes.
fn meshes() -> [Geometry; 4] {
    let [mut shirt, mut skin, mut trousers, mut dark] = [(); 4].map(|()| Mesh::default());
    let v = Vec3::new;
    shirt.capsule(v(0.0, 0.59, 0.0), v(0.0, 0.79, 0.0), 0.1, 0.125, bend(CHEST, HIPS, 0.68, 0.14));
    trousers.capsule(v(-0.05, 0.53, 0.0), v(0.05, 0.53, 0.0), 0.09, 0.09, rigid(HIPS));
    skin.capsule(v(0.0, 0.88, 0.0), v(0.0, 0.93, 0.0), 0.045, 0.045, rigid(HEAD));
    skin.capsule(v(0.0, 1.01, 0.0), v(0.0, 1.01, 0.0), 0.12, 0.12, rigid(HEAD));
    dark.capsule(v(0.0, 1.038, -0.025), v(0.0, 1.038, -0.025), 0.122, 0.122, rigid(HEAD));
    for (i, x) in SIDE.into_iter().enumerate() {
        dark.capsule(v(0.04 * x, 1.01, 0.11), v(0.04 * x, 1.01, 0.11), 0.017, 0.017, rigid(HEAD));
        let (shoulder, elbow) = (rest(SHOULDER[i]), rest(ELBOW[i]));
        let wrist = v(0.2 * x, 0.46, 0.0);
        let at_elbow = || bend(SHOULDER[i], ELBOW[i], elbow.y, 0.08);
        shirt.capsule(shoulder, elbow, 0.053, 0.044, at_elbow());
        skin.capsule(elbow, wrist, 0.04, 0.033, at_elbow());
        skin.capsule(v(0.2 * x, 0.43, 0.0), v(0.2 * x, 0.43, 0.0), 0.047, 0.047, rigid(ELBOW[i]));
        trousers.capsule(rest(HIP[i]), v(0.08 * x, 0.08, 0.0), 0.065, 0.045, bend(HIP[i], KNEE[i], rest(KNEE[i]).y, 0.09));
        shirt.capsule(v(0.08 * x, 0.045, -0.01), v(0.08 * x, 0.045, 0.09), 0.045, 0.043, rigid(KNEE[i]));
    }
    [shirt, skin, trousers, dark].map(Mesh::geometry)
}

fn turn(axis: Vec3, angle: f32) -> [f32; 4] {
    Quat::from_axis_angle(axis, angle).to_array()
}

/// The clips' keys, as a function of the phase in turns: where `joint` is turned in `clip`, `None`
/// if the clip leaves it at rest. A positive turn about X swings a hanging limb backwards, one
/// about Z swings it towards +X.
pub fn rotation(clip: &str, joint: u16, phase: f32) -> Option<Quat> {
    let (sin, cos) = (phase * TAU).sin_cos();
    let left = joint == SHOULDER[0] || joint == ELBOW[0] || joint == HIP[0] || joint == KNEE[0];
    let mirror = if left { 1.0 } else { -1.0 };
    let x = |angle| Some(Quat::from_axis_angle(Vec3::X, angle));
    let z = |angle| Some(Quat::from_axis_angle(Vec3::Z, angle));
    match clip {
        "walk" if HIP.contains(&joint) => x(-0.55 * mirror * sin),
        // the knee bends while its leg swings forward
        "walk" if KNEE.contains(&joint) => x(0.9 * (mirror * cos).max(0.0)),
        "walk" if SHOULDER.contains(&joint) => x(0.55 * mirror * sin),
        "walk" if ELBOW.contains(&joint) => x(-0.45),
        "walk" if joint == CHEST => Some(Quat::from_rotation_y(0.12 * sin)),
        "wave" if joint == SHOULDER[0] => z(2.0),
        "wave" if joint == ELBOW[0] => z(0.8 + 0.6 * sin),
        "wave" if joint == SHOULDER[1] => z(-0.18),
        "wave" if joint == HEAD => z(-0.1 * sin),
        _ => None,
    }
}

/// How far the hips are below their rest height.
pub fn bob(clip: &str, phase: f32) -> f32 {
    if clip == "walk" { 0.025 * (1.0 - (phase * TAU).cos().abs()) } else { 0.0 }
}

/// Where the figure's `point` (at rest, moved by `joint`) is in the world at `phase` of `clip`.
/// The tests look there.
pub fn world(clip: &str, phase: f32, joint: u16, point: Vec3) -> Vec3 {
    let mut p = point - rest(joint);
    let mut joint = Some(joint);
    while let Some(j) = joint {
        let (parent, at) = JOINTS[usize::from(j)];
        let from = parent.map_or(Vec3::ZERO, rest);
        let lowered = if j == HIPS { Vec3::Y * bob(clip, phase) } else { Vec3::ZERO };
        p = rotation(clip, j, phase).unwrap_or(Quat::IDENTITY) * p + Vec3::from(at) - from - lowered;
        joint = parent;
    }
    PLACE + facing() * p
}

/// The left hand and the feet, as joint and rest position, for [`world`].
pub const LEFT_HAND: (u16, Vec3) = (ELBOW[0], Vec3::new(0.2, 0.43, 0.0));
pub const LEFT_FOOT: (u16, Vec3) = (KNEE[0], Vec3::new(0.08, 0.045, 0.04));
pub const RIGHT_FOOT: (u16, Vec3) = (KNEE[1], Vec3::new(-0.08, 0.045, 0.04));

/// Nodes: the four meshes, then the joints.
pub fn model() -> ModelAsset {
    let geometries = meshes().to_vec();
    let meshes = geometries.len() as u32;
    let node = |parent, trs: Trs| ModelNode { parent, local: trs.matrix().to_cols_array_2d() };
    let local = |j: u16| {
        let (parent, at) = JOINTS[usize::from(j)];
        Trs { translation: (Vec3::from(at) - parent.map_or(Vec3::ZERO, rest)).to_array(), ..Trs::default() }
    };
    let joints = 0..JOINTS.len() as u16;
    let mut nodes: Vec<ModelNode> = (0..meshes).map(|_| node(None, Trs::default())).collect();
    nodes.extend(joints.clone().map(|j| node(JOINTS[usize::from(j)].0.map(|p| meshes + u32::from(p)), local(j))));
    let targets: Vec<Target> = joints.clone().map(|j| Target { node: meshes + u32::from(j), rest: local(j) }).collect();

    let times: Vec<f32> = (0..=KEYS).map(|k| k as f32 / KEYS as f32).collect();
    let channel =
        |target: u16, values| Channel { target: u32::from(target), times: times.clone(), interpolation: Interpolation::Linear, values };
    let clips = CLIPS
        .map(|name| {
            let mut channels: Vec<Channel> = joints
                .clone()
                .filter(|&j| rotation(name, j, 0.0).is_some())
                .map(|j| {
                    let keys = times.iter().map(|&t| rotation(name, j, t).map_or_else(|| turn(Vec3::X, 0.0), |q| q.to_array()));
                    channel(j, ChannelValues::Rotation(keys.collect()))
                })
                .collect();
            if name == "walk" {
                let hips = times.iter().map(|&t| (rest(HIPS) - Vec3::Y * bob(name, t)).to_array());
                channels.push(channel(HIPS, ChannelValues::Translation(hips.collect())));
            }
            Clip { name: name.into(), duration: 1.0, channels }
        })
        .to_vec();

    let cloth = |base: [f32; 3], roughness| MaterialAsset {
        base_color: [base[0], base[1], base[2], 1.0],
        metallic: 0.0,
        roughness,
        ..MaterialAsset::default()
    };
    ModelAsset {
        geometries,
        nodes,
        node_names: Vec::new(),
        parts: (0..meshes).map(|i| ModelPart { node: i, geometry: i, material: i }).collect(),
        materials: vec![
            cloth([0.12, 0.55, 0.14], 0.8),
            cloth([0.82, 0.45, 0.28], 0.65),
            cloth([0.07, 0.1, 0.32], 0.85),
            cloth([0.03, 0.02, 0.016], 0.5),
        ],
        images: Vec::new(),
        rig: Rig {
            skins: vec![Skin {
                joints: joints.clone().map(|j| meshes + u32::from(j)).collect(),
                inverse_bind: joints.map(|j| Mat4::from_translation(-rest(j)).to_cols_array_2d()).collect(),
            }],
            skinned_nodes: (0..meshes).map(|i| (i, 0)).collect(),
            targets,
            clips,
        },
    }
}

/// Move `player` towards the clip `wanted` over [`BLEND_SECONDS`]. `start` is the time the new clip
/// begins at.
fn steer(player: &mut AnimationPlayer, wanted: u32, delta: f32, start: f32) {
    // switched back halfway: the blend runs the other way from where it is
    if player.blend > 0.0 && wanted == player.clip {
        (player.clip, player.blend_clip) = (player.blend_clip, player.clip);
        (player.time, player.blend_time) = (player.blend_time, player.time);
        player.blend = 1.0 - player.blend;
    }
    if wanted == player.clip {
        return;
    }
    if player.blend <= 0.0 || player.blend_clip != wanted {
        (player.blend_clip, player.blend_time, player.blend) = (wanted, start, 0.0);
    }
    player.blend += delta / BLEND_SECONDS;
    if player.blend >= 1.0 {
        (player.clip, player.time, player.blend) = (wanted, player.blend_time, 0.0);
    }
}

/// The switches into the figure's [`AnimationPlayer`].
pub fn steer_figure(cx: &mut Ctx<'_>) {
    let Some((wanted, paused, still)) = cx.resources.get::<Viewer>().map(|v| (v.clip, v.paused(), v.still_at())) else { return };
    let delta = cx.time.delta();
    for (_, player) in &mut cx.world.query::<(&Figure, &mut AnimationPlayer)>() {
        player.playing = u32::from(!paused && still.is_none());
        steer(player, wanted, delta, still.unwrap_or(0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_blends_in_and_back() {
        let mut player = AnimationPlayer { time: 0.7, ..AnimationPlayer::default() };
        steer(&mut player, 1, BLEND_SECONDS * 0.25, 0.2);
        assert_eq!((player.clip, player.blend_clip, player.blend, player.blend_time), (0, 1, 0.25, 0.2));
        // halfway back: the two swap places and the weight goes on from where it was
        steer(&mut player, 0, BLEND_SECONDS * 0.125, 0.0);
        assert_eq!((player.clip, player.blend_clip, player.time, player.blend_time, player.blend), (1, 0, 0.2, 0.7, 0.875));
        steer(&mut player, 0, BLEND_SECONDS, 0.0);
        assert_eq!((player.clip, player.time, player.blend), (0, 0.7, 0.0));
    }
}

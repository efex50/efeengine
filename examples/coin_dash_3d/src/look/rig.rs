//! Skeletons, two-bone legs and clips sampled from functions of the phase.

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_render3d::contract::{
    Channel, ChannelValues, Clip, Geometry, Interpolation, MaterialAsset, ModelAsset, ModelNode, ModelPart, Rig, Skin, Target, Trs,
};

use super::mesh::Weights;

/// Parent (before its children) and where the joint is at rest.
pub type Joint = (Option<u16>, Vec3);

/// A clip at one moment: turns and moves of joints away from rest. A joint left out rests, and it
/// has to be left out of every moment or none.
#[derive(Default)]
pub struct Frame {
    pub turns: Vec<(u16, Quat)>,
    pub moves: Vec<(u16, Vec3)>,
}

pub struct Motion<'a> {
    pub name: &'static str,
    pub duration: f32,
    pub keys: u32,
    /// Phase in turns.
    pub frame: &'a dyn Fn(f32) -> Frame,
}

pub fn rigid(joint: u16) -> impl Fn(Vec3) -> Weights {
    move |_| (joint, joint, 0.0)
}

/// From `upper` above `at` to `lower` below it, mixed over `width`.
pub fn bend(upper: u16, lower: u16, at: f32, width: f32) -> impl Fn(Vec3) -> Weights {
    move |p| (upper, lower, ((at - p.y) / width + 0.5).clamp(0.0, 1.0))
}

/// Where a foot is in a cycle. On the ground for the first `duty` of it, going back evenly by
/// `2 * reach`: with the body moving forward at `2 * reach / (duty * cycle seconds)` it does not slide.
pub struct Gait {
    pub reach: f32,
    pub duty: f32,
    pub lift: f32,
}

impl Gait {
    /// (forward, up) of the ankle from its rest place.
    pub fn foot(&self, phase: f32) -> (f32, f32) {
        let p = phase.rem_euclid(1.0);
        if p < self.duty {
            return (self.reach * (1.0 - 2.0 * p / self.duty), 0.0);
        }
        let q = (p - self.duty) / (1.0 - self.duty);
        let forward = -self.reach * (std::f32::consts::PI * q).cos();
        (forward, self.lift * (std::f32::consts::PI * q.powf(0.8)).sin())
    }
}

/// The turns of thigh, shin and foot that put the ankle `down` below and `forward` of the hip,
/// with the knee bent forward and the foot turned by `toe` from flat.
pub fn leg(thigh: f32, shin: f32, down: f32, forward: f32, toe: f32) -> [Quat; 3] {
    let reach = down.hypot(forward).clamp((thigh - shin).abs() + 1e-3, thigh + shin - 1e-4);
    let towards = forward.atan2(down);
    let angle = |a: f32, b: f32| ((a * a + reach * reach - b * b) / (2.0 * a * reach)).clamp(-1.0, 1.0).acos();
    let (hip, ankle) = (angle(thigh, shin), angle(shin, thigh));
    // a positive turn about X swings a hanging limb backwards
    let upper = towards + hip;
    let lower = towards - ankle;
    [Quat::from_rotation_x(-upper), Quat::from_rotation_x(upper - lower), Quat::from_rotation_x(lower + toe)]
}

/// One skinned geometry on a skeleton. Node 0 is the mesh, the joints follow.
pub fn model(
    geometry: Geometry,
    material: MaterialAsset,
    image: efeengine_core::render::Image,
    joints: &[Joint],
    motions: &[Motion],
) -> ModelAsset {
    let rest = |j: u16| joints[usize::from(j)].1;
    let local = |j: u16| {
        let (parent, at) = joints[usize::from(j)];
        Trs { translation: (at - parent.map_or(Vec3::ZERO, rest)).to_array(), ..Trs::default() }
    };
    let ids = 0..joints.len() as u16;
    let node = |parent, trs: Trs| ModelNode { parent, local: trs.matrix().to_cols_array_2d() };
    let mut nodes = vec![node(None, Trs::default())];
    nodes.extend(ids.clone().map(|j| node(joints[usize::from(j)].0.map(|p| 1 + u32::from(p)), local(j))));
    let targets = ids.clone().map(|j| Target { node: 1 + u32::from(j), rest: local(j) }).collect();
    let clips = motions
        .iter()
        .map(|motion| {
            let times: Vec<f32> = (0..=motion.keys).map(|k| k as f32 / motion.keys as f32 * motion.duration).collect();
            let frames: Vec<Frame> = (0..=motion.keys).map(|k| (motion.frame)((k % motion.keys) as f32 / motion.keys as f32)).collect();
            let channel =
                |j: u16, values| Channel { target: u32::from(j), times: times.clone(), interpolation: Interpolation::Linear, values };
            let turns = frames[0].turns.iter().map(|&(j, _)| {
                let keys = frames.iter().map(|f| f.turns.iter().find(|t| t.0 == j).map_or(Quat::IDENTITY, |t| t.1).to_array());
                channel(j, ChannelValues::Rotation(keys.collect()))
            });
            let moves = frames[0].moves.iter().map(|&(j, _)| {
                let from = Vec3::from(local(j).translation);
                let keys = frames.iter().map(|f| (from + f.moves.iter().find(|t| t.0 == j).map_or(Vec3::ZERO, |t| t.1)).to_array());
                channel(j, ChannelValues::Translation(keys.collect()))
            });
            Clip { name: motion.name.into(), duration: motion.duration, channels: turns.chain(moves).collect() }
        })
        .collect();
    ModelAsset {
        geometries: vec![geometry],
        nodes,
        node_names: Vec::new(),
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        images: vec![std::sync::Arc::new(image)],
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

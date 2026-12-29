//! Animated models made in code: a bent arm and a chain of many joints.

use std::f32::consts::{FRAC_PI_2, TAU};

use efeengine_core::glam::{Mat4, Quat, Vec3};

use crate::contract::{
    Channel, ChannelValues, Clip, Geometry, Interpolation, MaterialAsset, ModelAsset, ModelNode, ModelPart, Rig, Skin, SkinVertex, Sphere,
    Target, Trs, Vertex,
};

/// An open tube around +Y from 0 to `height`, its vertices weighted by `influence(height)`: two
/// joints and the share of the second.
fn tube(height: f32, radius: f32, sides: u32, rings: u32, influence: impl Fn(f32) -> (u16, u16, f32)) -> Geometry {
    let (mut vertices, mut skin, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for ring in 0..=rings {
        let y = height * ring as f32 / rings as f32;
        let (a, b, share) = influence(y);
        for side in 0..=sides {
            let u = side as f32 / sides as f32;
            let (sin, cos) = (u * TAU).sin_cos();
            let normal = Vec3::new(sin, 0.0, cos);
            vertices.push(Vertex {
                position: (normal * radius + Vec3::Y * y).to_array(),
                normal: normal.to_array(),
                uv: [u, 1.0 - y / height],
                tangent: [0.0; 4],
            });
            // the importer's form: an unweighted slot names joint 0
            let joints = [if share < 1.0 { a } else { 0 }, if share > 0.0 { b } else { 0 }, 0, 0];
            skin.push(SkinVertex { joints, weights: [1.0 - share, share, 0.0, 0.0] });
        }
    }
    for ring in 0..rings {
        for side in 0..sides {
            let a = ring * (sides + 1) + side;
            let b = a + sides + 1;
            indices.extend([a, a + 1, b + 1, a, b + 1, b]);
        }
    }
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices, bounds, skin }
}

fn node(parent: Option<u32>, trs: Trs) -> ModelNode {
    ModelNode { parent, local: trs.matrix().to_cols_array_2d() }
}

fn at(y: f32) -> Trs {
    Trs { translation: [0.0, y, 0.0], ..Trs::default() }
}

fn about(axis: Vec3, angle: f32) -> [f32; 4] {
    Quat::from_axis_angle(axis, angle).to_array()
}

fn linear(target: u32, times: Vec<f32>, values: ChannelValues) -> Channel {
    Channel { target, times, interpolation: Interpolation::Linear, values }
}

fn clip(name: &str, channels: Vec<Channel>) -> Clip {
    let duration = channels.iter().filter_map(|c| c.times.last().copied()).fold(0.0, f32::max);
    Clip { name: name.into(), duration, channels }
}

/// An arm of three joints (shoulder at the origin, elbow at y = 1, wrist at y = 2) with a small
/// cube beside it that moves without a skin. Nodes: 0 root, 1 the arm's mesh (its own transform
/// is to be ignored), 2 to 4 the joints, 5 the cube.
///
/// Clips: `bend` turns the elbow from 0 to 90 degrees about +Z over 1 s and spins the cube half a
/// turn; `wave` swings the shoulder about +X to 0.6 rad and back; `hop` moves the cube in steps.
pub fn character() -> ModelAsset {
    let arm = tube(2.0, 0.2, 12, 20, |y| (0, 1, ((y - 0.8) / 0.4).clamp(0.0, 1.0)));
    let mesh_pose = Trs { translation: [5.0, 0.0, 0.0], ..Trs::default() };
    let cube_rest = Trs { translation: [1.4, 0.25, 0.0], scale: [0.5; 3], ..Trs::default() };
    let targets = vec![Target { node: 3, rest: at(1.0) }, Target { node: 5, rest: cube_rest }, Target { node: 2, rest: Trs::default() }];
    let clips = vec![
        clip(
            "bend",
            vec![
                linear(0, vec![0.0, 1.0], ChannelValues::Rotation(vec![about(Vec3::Z, 0.0), about(Vec3::Z, FRAC_PI_2)])),
                linear(1, vec![0.0, 1.0], ChannelValues::Rotation(vec![about(Vec3::Y, 0.0), about(Vec3::Y, FRAC_PI_2 * 1.9)])),
            ],
        ),
        clip(
            "wave",
            vec![linear(
                2,
                vec![0.0, 0.5, 1.0],
                ChannelValues::Rotation(vec![about(Vec3::X, 0.0), about(Vec3::X, 0.6), about(Vec3::X, 0.0)]),
            )],
        ),
        clip(
            "hop",
            vec![Channel {
                target: 1,
                times: vec![0.0, 0.5, 1.0],
                interpolation: Interpolation::Step,
                values: ChannelValues::Translation(vec![[1.4, 0.25, 0.0], [1.4, 1.25, 0.0], [1.4, 2.25, 0.0]]),
            }],
        ),
    ];
    ModelAsset {
        geometries: vec![arm, super::cube()],
        nodes: vec![
            node(None, Trs::default()),
            node(Some(0), mesh_pose),
            node(Some(0), Trs::default()),
            node(Some(2), at(1.0)),
            node(Some(3), at(1.0)),
            node(Some(0), cube_rest),
        ],
        node_names: Vec::new(),
        parts: vec![ModelPart { node: 1, geometry: 0, material: 0 }, ModelPart { node: 5, geometry: 1, material: 1 }],
        materials: vec![
            MaterialAsset { base_color: [0.8, 0.4, 0.1, 1.0], metallic: 0.0, roughness: 0.8, double_sided: true, ..Default::default() },
            MaterialAsset { base_color: [0.2, 0.5, 0.9, 1.0], metallic: 0.0, roughness: 0.6, ..Default::default() },
        ],
        images: Vec::new(),
        rig: Rig {
            skins: vec![Skin {
                joints: vec![2, 3, 4],
                inverse_bind: [0.0, -1.0, -2.0].map(|y| Mat4::from_translation(Vec3::Y * y).to_cols_array_2d()).to_vec(),
            }],
            skinned_nodes: vec![(1, 0)],
            targets,
            clips,
        },
    }
}

/// A tube of `joints` joints 0.1 apart along +Y, each the child of the one below, around the
/// origin. Its clip `curl` turns every joint so that the whole bends by 90 degrees over 1 s.
/// Nodes: 0 the mesh, then the joints.
pub fn chain(joints: u32, sides: u32) -> ModelAsset {
    let joints = joints.max(2);
    let height = joints as f32 * 0.1;
    let geometry = tube(height, 0.25, sides.max(3), joints * 2, |y| {
        let joint = ((y / 0.1) as u32).min(joints - 1);
        // the upper half of a segment moves towards the next joint
        let share = if joint + 1 < joints { (y / 0.1 - joint as f32 - 0.5).clamp(0.0, 0.5) } else { 0.0 };
        (joint as u16, (joint + 1).min(joints - 1) as u16, share)
    });
    let mut nodes = vec![node(None, Trs::default()), node(None, Trs::default())];
    nodes.extend((1..joints).map(|j| node(Some(j), at(0.1))));
    let turn = about(Vec3::Z, FRAC_PI_2 / (joints - 1) as f32);
    let targets: Vec<Target> = (1..joints).map(|j| Target { node: j + 1, rest: at(0.1) }).collect();
    let channels = (0..joints - 1)
        .map(|t| linear(t, vec![0.0, 0.5, 1.0], ChannelValues::Rotation(vec![about(Vec3::Z, 0.0), halfway(turn), turn])))
        .collect();
    ModelAsset {
        geometries: vec![geometry],
        nodes,
        node_names: Vec::new(),
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![MaterialAsset { metallic: 0.0, roughness: 0.7, double_sided: true, ..Default::default() }],
        images: Vec::new(),
        rig: Rig {
            skins: vec![Skin {
                joints: (1..=joints).collect(),
                inverse_bind: (0..joints).map(|j| Mat4::from_translation(Vec3::Y * (j as f32 * -0.1)).to_cols_array_2d()).collect(),
            }],
            skinned_nodes: vec![(0, 0)],
            targets,
            clips: vec![clip("curl", channels)],
        },
    }
}

fn halfway(q: [f32; 4]) -> [f32; 4] {
    Quat::IDENTITY.slerp(Quat::from_array(q), 0.5).normalize().to_array()
}

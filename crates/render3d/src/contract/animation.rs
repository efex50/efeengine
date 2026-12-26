//! Skins and animation clips of a model, and the evaluated poses a frame carries.

use bytemuck::{Pod, Zeroable};
use efeengine_core::bytemuck;
use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::hecs::Entity;

use super::{Geometry, Mat4Cols, ModelAsset, Sphere};

/// Joints of one skin. Their palette is one uniform binding (128 * 48 bytes, within WebGL2's
/// 16 KiB).
pub const MAX_JOINTS: usize = 128;

/// Every palette starts at a multiple of this many joints: 768 bytes, a multiple of both the
/// joint size and the largest uniform offset alignment (256).
pub const PALETTE_ALIGN: usize = 16;

/// The second vertex stream of a skinned geometry, shader locations 11 and 12. 24 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct SkinVertex {
    /// Into [`Skin::joints`] of every skin that draws this geometry.
    pub joints: [u16; 4],
    /// Not negative, sum 1.
    pub weights: [f32; 4],
}

/// One joint of a palette: the first three rows of `joint global * inverse bind`. 48 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "efeengine_core::bytemuck")]
pub struct JointGpu {
    pub rows: [[f32; 4]; 3],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skin {
    /// Node indices, at most [`MAX_JOINTS`].
    pub joints: Vec<u32>,
    /// Mesh space to joint space at bind time, one per joint.
    pub inverse_bind: Vec<Mat4Cols>,
}

/// A node transform as translation, rotation and scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trs {
    pub translation: [f32; 3],
    /// Unit quaternion, xyzw.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for Trs {
    fn default() -> Self {
        Self { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }
    }
}

impl Trs {
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(self.scale),
            Quat::from_array(self.rotation),
            Vec3::from_array(self.translation),
        )
    }
}

/// A node that some clip moves, and where it is when a clip does not move it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub node: u32,
    pub rest: Trs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    #[default]
    Linear,
    /// Each key has three values: in-tangent, value, out-tangent.
    CubicSpline,
}

/// The keys of one channel: one value per time, three with [`Interpolation::CubicSpline`].
#[derive(Clone, Debug, PartialEq)]
pub enum ChannelValues {
    Translation(Vec<[f32; 3]>),
    Rotation(Vec<[f32; 4]>),
    Scale(Vec<[f32; 3]>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// Index into [`Rig::targets`].
    pub target: u32,
    /// Seconds: finite, not negative, strictly increasing, not empty.
    pub times: Vec<f32>,
    pub interpolation: Interpolation,
    pub values: ChannelValues,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub name: String,
    /// The last key time of any channel, in seconds.
    pub duration: f32,
    pub channels: Vec<Channel>,
}

/// What moves in a [`ModelAsset`]. Empty for a static model, which then costs nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rig {
    pub skins: Vec<Skin>,
    /// (mesh node, skin), sorted by node: the parts of such a node are skinned, and the node's
    /// own transform does not place them.
    pub skinned_nodes: Vec<(u32, u32)>,
    /// The nodes any clip moves.
    pub targets: Vec<Target>,
    pub clips: Vec<Clip>,
}

impl Rig {
    pub fn is_empty(&self) -> bool {
        self.skins.is_empty() && self.clips.is_empty()
    }

    pub fn skin_of(&self, node: u32) -> Option<u32> {
        let at = self.skinned_nodes.binary_search_by_key(&node, |&(n, _)| n).ok()?;
        self.skinned_nodes.get(at).map(|&(_, skin)| skin)
    }

    /// Memory the rig keeps, for budgets.
    pub fn bytes(&self) -> u64 {
        let joints: usize = self.skins.iter().map(|s| s.joints.len() * 4 + s.inverse_bind.len() * 64).sum();
        let keys: u64 = self
            .clips
            .iter()
            .flat_map(|c| &c.channels)
            .map(|c| {
                let values = match &c.values {
                    ChannelValues::Translation(v) | ChannelValues::Scale(v) => v.len() * 12,
                    ChannelValues::Rotation(v) => v.len() * 16,
                };
                (c.times.len() * 4 + values + size_of::<Channel>()) as u64
            })
            .sum();
        let other = self.skinned_nodes.len() * 8 + self.targets.len() * size_of::<Target>() + self.clips.len() * size_of::<Clip>();
        keys + (joints + other) as u64
    }
}

// ---- derived when a model is published ----

/// A skinned part of a published model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkinnedPart {
    pub skin: u32,
    /// Position among the model's skinned parts.
    pub ordinal: u32,
    /// Index into [`SkinData::bounds`].
    pub bounds: u32,
}

/// What culling and posing need of a published model's skins.
#[derive(Clone, Debug, Default)]
pub struct SkinData {
    /// One per part of the model, empty if nothing is skinned.
    pub parts: Vec<Option<SkinnedPart>>,
    pub skinned_parts: u32,
    /// Per (geometry, skin) pair in use: for each joint with vertices, a sphere in mesh space
    /// around the vertices it has any weight on.
    pub bounds: Vec<Vec<(u16, Sphere)>>,
}

impl SkinData {
    pub fn new(model: &ModelAsset) -> Self {
        let mut data = Self::default();
        if model.rig.skinned_nodes.is_empty() {
            return data;
        }
        let mut pairs = std::collections::BTreeMap::new();
        for part in &model.parts {
            let skin = model.rig.skin_of(part.node);
            let geometry = model.geometries.get(part.geometry as usize);
            let skinned = skin.zip(geometry).filter(|(_, g)| !g.skin.is_empty() && g.skin.len() == g.vertices.len());
            data.parts.push(skinned.map(|(skin, geometry)| {
                let bounds = *pairs.entry((part.geometry, skin)).or_insert_with(|| {
                    let joints = model.rig.skins.get(skin as usize).map_or(0, |s| s.joints.len());
                    data.bounds.push(joint_spheres(geometry, joints.min(MAX_JOINTS)));
                    (data.bounds.len() - 1) as u32
                });
                data.skinned_parts += 1;
                SkinnedPart { skin, ordinal: data.skinned_parts - 1, bounds }
            }));
        }
        data
    }
}

fn joint_spheres(geometry: &Geometry, joints: usize) -> Vec<(u16, Sphere)> {
    let mut boxes = vec![(Vec3::INFINITY, Vec3::NEG_INFINITY); joints];
    let influences =
        || {
            geometry.vertices.iter().zip(&geometry.skin).flat_map(|(v, s)| {
                s.joints.iter().zip(s.weights).filter(|&(_, w)| w > 0.0).map(|(&j, _)| (j, Vec3::from_array(v.position)))
            })
        };
    for (joint, p) in influences() {
        if let Some((min, max)) = boxes.get_mut(usize::from(joint)) {
            *min = min.min(p);
            *max = max.max(p);
        }
    }
    let mut spheres: Vec<Sphere> = boxes.iter().map(|&(min, max)| Sphere { center: ((min + max) * 0.5).to_array(), radius: 0.0 }).collect();
    for (joint, p) in influences() {
        if let Some(sphere) = spheres.get_mut(usize::from(joint)) {
            sphere.radius = sphere.radius.max(p.distance(Vec3::from_array(sphere.center)));
        }
    }
    (0u16..).zip(spheres).zip(&boxes).filter(|(_, b)| b.0.x <= b.1.x).map(|(s, _)| s).collect()
}

// ---- the poses of a frame ----

/// One evaluated pose, shared by the entities that are in exactly the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    pub model: u32,
    pub revision: u64,
    /// Start in [`Poses::node_globals`]; `None`: the model's own node matrices.
    pub nodes: Option<u32>,
    /// Start in [`Poses::skins`], one per skin of the model.
    pub skins: u32,
    /// Start in [`Poses::bounds`], one per skinned part.
    pub bounds: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// First joint in [`Poses::joints`], a multiple of [`PALETTE_ALIGN`].
    pub start: u32,
    /// `false`: a matrix is not finite, nothing of this skin is drawn.
    pub finite: bool,
}

/// The poses of the entities of a frame (`prepare::PoseBuilder` fills it). An entity whose model
/// has a skin and which is not here is not drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Poses {
    /// (entity, index into `poses`), sorted by entity id.
    pub entities: Vec<(Entity, u32)>,
    pub poses: Vec<Pose>,
    pub node_globals: Vec<Mat4Cols>,
    pub skins: Vec<Palette>,
    /// Model space.
    pub bounds: Vec<Sphere>,
    /// Uploaded as it is; long enough that a whole binding fits behind every palette.
    pub joints: Vec<JointGpu>,
}

impl Poses {
    pub fn clear(&mut self) {
        self.entities.clear();
        self.poses.clear();
        self.node_globals.clear();
        self.skins.clear();
        self.bounds.clear();
        self.joints.clear();
    }

    /// The pose of `entity`, if it is one of this revision of `model`.
    pub fn of(&self, entity: Entity, model: u32, revision: u64) -> Option<&Pose> {
        let at = self.entities.binary_search_by_key(&entity.id(), |(e, _)| e.id()).ok()?;
        let &(found, pose) = self.entities.get(at)?;
        let pose = self.poses.get(pose as usize)?;
        (found == entity && pose.model == model && pose.revision == revision).then_some(pose)
    }
}

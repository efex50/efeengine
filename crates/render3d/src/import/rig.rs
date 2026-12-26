//! Skins and animations: the preflight on the untyped JSON, then decoding. `gltf` never sees
//! either; everything is read here from accessors the preflight has bounded.

use std::collections::{BTreeMap, BTreeSet};

use efeengine_core::glam::{Mat4, Quat};
use serde_json::Value;

use super::check::{Accessor, FLOAT, SceneNode, UNSIGNED_BYTE, UNSIGNED_SHORT, Warnings, capped, id};
use super::limits::{Result, array, index, invalid, limit, optional_index, unsupported};
use crate::contract::{
    Channel, ChannelValues, Clip, ImportLimits, Interpolation, Location, MAX_JOINTS, Rig, Skin, SkinVertex, Target, Trs,
};

const BYTE: u64 = 5120;
const SHORT: u64 = 5122;
const MAX_VALUE: f32 = 1e9;
const MAX_TIME: f32 = 1e7;
const NAME_CHARS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Path {
    Translation,
    Rotation,
    Scale,
}

struct SkinPlan {
    source: u32,
    /// Indices into the plan's nodes.
    joints: Vec<u32>,
    inverse_bind: Option<Accessor>,
}

struct ChannelPlan {
    target: u32,
    path: Path,
    interpolation: Interpolation,
    input: Accessor,
    input_id: u32,
    output: Accessor,
    output_id: u32,
}

struct ClipPlan {
    name: String,
    channels: Vec<ChannelPlan>,
}

/// What of the file's skins and animations the scene uses; every index in it has been checked.
#[derive(Default)]
pub(super) struct RigPlan {
    skins: Vec<SkinPlan>,
    skinned_nodes: Vec<(u32, u32)>,
    /// Index into the plan's nodes of each animated node.
    targets: Vec<u32>,
    clips: Vec<ClipPlan>,
}

impl RigPlan {
    /// The number of joints of each planned node's skin, for checking the vertices' indices.
    pub fn joints_of(&self, node: u32) -> Option<usize> {
        self.skins.get(self.skin_of(node)? as usize).map(|s| s.joints.len())
    }

    /// The skin that draws the mesh of a planned node.
    pub fn skin_of(&self, node: u32) -> Option<u32> {
        let at = self.skinned_nodes.binary_search_by_key(&node, |&(n, _)| n).ok()?;
        self.skinned_nodes.get(at).map(|&(_, skin)| skin)
    }
}

fn accessor<'a>(object: &Value, key: &str, accessors: &'a [Accessor], at: Location) -> Result<(u32, &'a Accessor)> {
    let value = object.get(key).ok_or_else(|| invalid(at, format!("`{key}` is missing")))?;
    let i = index(value, accessors.len(), key, at)?;
    Ok((id(i), accessors.get(i).ok_or_else(|| invalid(at, "accessor index is out of range"))?))
}

pub(super) fn check(
    root: &Value,
    scene: &[SceneNode],
    accessors: &[Accessor],
    limits: &ImportLimits,
    warnings: &mut Warnings,
) -> Result<RigPlan> {
    let nodes = array(root, "nodes", Location::File)?;
    let mut new_index = vec![None; nodes.len()];
    for (new, node) in scene.iter().enumerate() {
        if let Some(slot) = new_index.get_mut(node.source) {
            *slot = Some(id(new));
        }
    }
    let mut plan = RigPlan::default();
    skins(root, scene, &new_index, accessors, limits, &mut plan, warnings)?;
    clips(root, nodes, &new_index, accessors, limits, &mut plan, warnings)?;
    Ok(plan)
}

fn skins(
    root: &Value,
    scene: &[SceneNode],
    new_index: &[Option<u32>],
    accessors: &[Accessor],
    limits: &ImportLimits,
    plan: &mut RigPlan,
    warnings: &mut Warnings,
) -> Result<()> {
    let skins = capped(root, "skins", limits.skins)?;
    let used: BTreeSet<usize> = scene.iter().filter_map(|n| n.skin).collect();
    let max_joints = u64::from(limits.joints).min(MAX_JOINTS as u64);
    let mut planned = BTreeMap::new();
    for (s, skin) in skins.iter().enumerate() {
        let at = Location::Skin(id(s));
        let joints = array(skin, "joints", at)?;
        if joints.is_empty() {
            return Err(invalid(at, "a skin without joints"));
        }
        limit(at, "joints per skin", joints.len() as u64, max_joints)?;
        let mut seen = BTreeSet::new();
        let joints = joints.iter().map(|j| index(j, new_index.len(), "joint", at)).collect::<Result<Vec<_>>>()?;
        if !joints.iter().all(|&j| seen.insert(j)) {
            return Err(invalid(at, "a joint is listed twice"));
        }
        optional_index(skin, "skeleton", new_index.len(), at)?;
        let inverse_bind = match skin.get("inverseBindMatrices") {
            None => None,
            Some(_) => {
                let (a_id, a) = accessor(skin, "inverseBindMatrices", accessors, at)?;
                if a.component != FLOAT || a.normalized || a.components != 16 || !a.matrix {
                    return Err(unsupported(Location::Accessor(a_id), "inverse bind matrices are not float MAT4"));
                }
                if a.count < joints.len() as u64 {
                    return Err(invalid(at, "fewer inverse bind matrices than joints"));
                }
                Some(*a)
            }
        };
        if !used.contains(&s) {
            warnings.ignored(at, "skin");
            continue;
        }
        let joints = joints
            .into_iter()
            .map(|j| new_index.get(j).copied().flatten().ok_or_else(|| invalid(at, "a joint is not a node of the scene")))
            .collect::<Result<Vec<_>>>()?;
        planned.insert(s, id(plan.skins.len()));
        plan.skins.push(SkinPlan { source: id(s), joints, inverse_bind });
    }
    plan.skinned_nodes = (0u32..).zip(scene).filter_map(|(new, n)| Some((new, *planned.get(&n.skin?)?))).collect();
    Ok(())
}

fn clips(
    root: &Value,
    nodes: &[Value],
    new_index: &[Option<u32>],
    accessors: &[Accessor],
    limits: &ImportLimits,
    plan: &mut RigPlan,
    warnings: &mut Warnings,
) -> Result<()> {
    let (mut channel_count, mut keys) = (0u64, 0u64);
    let mut targets: BTreeMap<u32, u32> = BTreeMap::new();
    for (a, animation) in capped(root, "animations", limits.clips)?.iter().enumerate() {
        let at = Location::Animation(id(a));
        let samplers = array(animation, "samplers", at)?;
        limit(at, "animation samplers", samplers.len() as u64, u64::from(limits.channels))?;
        let channels = array(animation, "channels", at)?;
        channel_count = channel_count.saturating_add(channels.len() as u64);
        limit(at, "animation channels", channel_count, u64::from(limits.channels))?;
        let mut out = Vec::new();
        let mut moved = BTreeSet::new();
        for channel in channels {
            let sampler = channel.get("sampler").ok_or_else(|| invalid(at, "channel without a sampler"))?;
            let sampler = samplers.get(index(sampler, samplers.len(), "sampler", at)?);
            let sampler = sampler.ok_or_else(|| invalid(at, "sampler index is out of range"))?;
            let target = channel.get("target").ok_or_else(|| invalid(at, "channel without a target"))?;
            let path = match target.get("path").and_then(Value::as_str) {
                Some("translation") => Path::Translation,
                Some("rotation") => Path::Rotation,
                Some("scale") => Path::Scale,
                Some("weights") => {
                    warnings.ignored(at, "morph weight animation");
                    continue;
                }
                _ => {
                    warnings.ignored(at, "animation of something other than a node transform");
                    continue;
                }
            };
            let Some(node) = optional_index(target, "node", nodes.len(), at)? else {
                warnings.ignored(at, "animation channel without a node");
                continue;
            };
            let interpolation = match sampler.get("interpolation").map(Value::as_str) {
                None | Some(Some("LINEAR")) => Interpolation::Linear,
                Some(Some("STEP")) => Interpolation::Step,
                Some(Some("CUBICSPLINE")) => Interpolation::CubicSpline,
                _ => return Err(invalid(at, "unknown interpolation")),
            };
            let (input_id, input) = accessor(sampler, "input", accessors, at)?;
            let (output_id, output) = accessor(sampler, "output", accessors, at)?;
            if input.component != FLOAT || input.normalized || input.components != 1 {
                return Err(unsupported(Location::Accessor(input_id), "key times are not float scalars"));
            }
            let float = output.component == FLOAT && !output.normalized;
            let shape = match path {
                Path::Translation | Path::Scale => float && output.components == 3,
                Path::Rotation => {
                    !output.matrix
                        && output.components == 4
                        && (float || (output.normalized && matches!(output.component, BYTE | UNSIGNED_BYTE | SHORT | UNSIGNED_SHORT)))
                }
            };
            if !shape {
                return Err(unsupported(Location::Accessor(output_id), "component type or shape of animation values"));
            }
            let per_key = if interpolation == Interpolation::CubicSpline { 3 } else { 1 };
            if input.count.checked_mul(per_key) != Some(output.count) {
                return Err(invalid(at, "key times and values differ in number"));
            }
            keys = keys.saturating_add(input.count);
            limit(at, "keyframes", keys, u64::from(limits.keyframes))?;
            // a matrix cannot be animated by its parts
            if nodes.get(node).is_some_and(|n| n.get("matrix").is_some()) {
                return Err(invalid(Location::Node(id(node)), "an animated node has a matrix"));
            }
            let Some(planned) = new_index.get(node).copied().flatten() else {
                warnings.ignored(at, "animation of a node outside the scene");
                continue;
            };
            if !moved.insert((planned, path)) {
                return Err(invalid(at, "two channels move the same thing"));
            }
            let next = id(targets.len());
            let target = *targets.entry(planned).or_insert_with(|| {
                plan.targets.push(planned);
                next
            });
            out.push(ChannelPlan { target, path, interpolation, input: *input, input_id, output: *output, output_id });
        }
        if out.is_empty() {
            warnings.ignored(at, "animation");
            continue;
        }
        let name = animation.get("name").and_then(Value::as_str).unwrap_or_default().chars().take(NAME_CHARS).collect();
        plan.clips.push(ClipPlan { name, channels: out });
    }
    Ok(())
}

// ---- decoding ----

/// Component `c` of element `i`, as the number the accessor means.
fn component(bin: &[u8], a: &Accessor, i: u64, c: u64) -> Option<f32> {
    let size: u64 = match a.component {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT => 2,
        _ => 4,
    };
    let at = i.checked_mul(a.stride)?.checked_add(a.offset)?.checked_add(c.checked_mul(size)?)?;
    let at = usize::try_from(at).ok()?;
    let bytes = bin.get(at..at.checked_add(size as usize)?)?;
    Some(match (a.component, bytes) {
        (BYTE, &[b]) => (f32::from(i8::from_le_bytes([b])) / 127.0).max(-1.0),
        (UNSIGNED_BYTE, &[b]) if a.normalized => f32::from(b) / 255.0,
        (UNSIGNED_BYTE, &[b]) => f32::from(b),
        (SHORT, &[x, y]) => (f32::from(i16::from_le_bytes([x, y])) / 32767.0).max(-1.0),
        (UNSIGNED_SHORT, &[x, y]) if a.normalized => f32::from(u16::from_le_bytes([x, y])) / 65535.0,
        (UNSIGNED_SHORT, &[x, y]) => f32::from(u16::from_le_bytes([x, y])),
        (FLOAT, &[x, y, z, w]) => f32::from_le_bytes([x, y, z, w]),
        _ => return None,
    })
}

fn element<const N: usize>(bin: &[u8], a: &Accessor, i: u64, at: Location) -> Result<[f32; N]> {
    let mut out = [0.0; N];
    for (c, v) in (0u64..).zip(&mut out) {
        *v = component(bin, a, i, c).ok_or_else(|| invalid(at, "outside the buffer"))?;
    }
    Ok(out)
}

/// Every element, each value finite and bounded.
fn elements<const N: usize>(bin: &[u8], a: &Accessor, count: u64, at: Location) -> Result<Vec<[f32; N]>> {
    let mut out = super::accessors::reserve(usize::try_from(count).map_err(|_| invalid(at, "too many values"))?, at)?;
    for i in 0..count {
        let v: [f32; N] = element(bin, a, i, at)?;
        if !v.iter().all(|v| v.is_finite() && v.abs() <= MAX_VALUE) {
            return Err(invalid(at, "value is not finite or too large"));
        }
        out.push(v);
    }
    Ok(out)
}

/// The second vertex stream of a skinned primitive: weights scaled to sum 1, indices within
/// `joint_count` (an index with no weight becomes 0).
pub(super) fn skin_vertices(
    bin: &[u8],
    joints: &Accessor,
    weights: &Accessor,
    vertices: usize,
    joint_count: usize,
    at: Location,
    warnings: &mut Warnings,
) -> Result<Vec<SkinVertex>> {
    let mut out = super::accessors::reserve(vertices, at)?;
    for i in 0..vertices as u64 {
        let indices: [f32; 4] = element(bin, joints, i, at)?;
        let mut w: [f32; 4] = element(bin, weights, i, at)?;
        if !w.iter().all(|w| w.is_finite() && *w >= 0.0 && *w <= 1e6) {
            return Err(invalid(at, "weight is negative or not finite"));
        }
        let mut sum: f32 = w.iter().sum();
        if sum <= 1e-6 {
            warnings.ignored(at, "a vertex without weights (bound to its first joint)");
            (w, sum) = ([1.0, 0.0, 0.0, 0.0], 1.0);
        }
        let mut vertex = SkinVertex::default();
        for k in 0..4 {
            let (Some(&j), Some(&w)) = (indices.get(k), w.get(k)) else { continue };
            if w > 0.0 && j as usize >= joint_count {
                return Err(invalid(at, "joint index is not a joint of the skin"));
            }
            if let (Some(joint), Some(weight)) = (vertex.joints.get_mut(k), vertex.weights.get_mut(k)) {
                *joint = if w > 0.0 { j as u16 } else { 0 };
                *weight = w / sum;
            }
        }
        out.push(vertex);
    }
    Ok(out)
}

fn unit(q: [f32; 4], at: Location) -> Result<[f32; 4]> {
    let q = Quat::from_array(q);
    let length = q.length();
    if !(length.is_finite() && length > 1e-6) {
        return Err(invalid(at, "rotation is not a quaternion"));
    }
    // unit ones stay bit for bit
    Ok(if (length * length - 1.0).abs() <= 1e-6 { q.to_array() } else { (q * length.recip()).to_array() })
}

fn channel(bin: &[u8], plan: &ChannelPlan) -> Result<Channel> {
    let at = Location::Accessor(plan.input_id);
    let times = elements::<1>(bin, &plan.input, plan.input.count, at)?;
    let times: Vec<f32> = times.into_iter().map(|[t]| t).collect();
    let increasing = times.windows(2).all(|w| matches!(w, [a, b] if a < b));
    if !(increasing && times.first().is_some_and(|&t| t >= 0.0) && times.last().is_some_and(|&t| t <= MAX_TIME)) {
        return Err(invalid(at, "key times are not increasing from 0 or above"));
    }
    let at = Location::Accessor(plan.output_id);
    let count = plan.output.count;
    let values = match plan.path {
        Path::Translation => ChannelValues::Translation(elements(bin, &plan.output, count, at)?),
        Path::Scale => ChannelValues::Scale(elements(bin, &plan.output, count, at)?),
        Path::Rotation => {
            let mut values = elements::<4>(bin, &plan.output, count, at)?;
            // tangents of a spline are not quaternions of their own
            let cubic = plan.interpolation == Interpolation::CubicSpline;
            for (i, v) in values.iter_mut().enumerate() {
                if !cubic || i % 3 == 1 {
                    *v = unit(*v, at)?;
                }
            }
            ChannelValues::Rotation(values)
        }
    };
    Ok(Channel { target: plan.target, times, interpolation: plan.interpolation, values })
}

/// The rest pose of an animated node.
fn rest(node: &gltf::Node<'_>, at: Location) -> Result<Trs> {
    let gltf::scene::Transform::Decomposed { translation, rotation, scale } = node.transform() else {
        return Err(invalid(at, "an animated node has a matrix"));
    };
    Ok(Trs { translation, rotation: unit(rotation, at)?, scale })
}

pub(super) fn decode(document: &gltf::Document, bin: &[u8], plan: &RigPlan, scene: &[SceneNode]) -> Result<Rig> {
    let mut rig = Rig { skinned_nodes: plan.skinned_nodes.clone(), ..Rig::default() };
    for skin in &plan.skins {
        let at = Location::Skin(skin.source);
        let inverse_bind = match &skin.inverse_bind {
            None => vec![Mat4::IDENTITY.to_cols_array_2d(); skin.joints.len()],
            Some(a) => {
                let matrices = elements::<16>(bin, a, skin.joints.len() as u64, at)?;
                let mut out = Vec::with_capacity(matrices.len());
                for m in matrices {
                    let m = Mat4::from_cols_array(&m);
                    if !m.row(3).abs_diff_eq(efeengine_core::glam::Vec4::W, 1e-4) {
                        return Err(invalid(at, "inverse bind matrix is not affine"));
                    }
                    out.push(m.to_cols_array_2d());
                }
                out
            }
        };
        rig.skins.push(Skin { joints: skin.joints.clone(), inverse_bind });
    }
    if !plan.targets.is_empty() {
        let file: Vec<_> = document.nodes().collect();
        for &node in &plan.targets {
            let at = Location::Node(node);
            let source = scene.get(node as usize).and_then(|n| file.get(n.source));
            let source = source.ok_or_else(|| invalid(at, "node index is out of range"))?;
            rig.targets.push(Target { node, rest: rest(source, at)? });
        }
    }
    for clip in &plan.clips {
        let channels = clip.channels.iter().map(|c| channel(bin, c)).collect::<Result<Vec<_>>>()?;
        let duration = channels.iter().filter_map(|c| c.times.last().copied()).fold(0.0, f32::max);
        rig.clips.push(Clip { name: clip.name.clone(), duration, channels });
    }
    Ok(rig)
}

//! Clips -> poses: sample the channels, chain the nodes parents first, and fill joint palettes and
//! culling bounds. CPU only, deterministic, and free of heap allocation once warm.

use std::collections::HashMap;

use efeengine_core::glam::{Mat3, Mat4, Quat, Vec3};
use efeengine_core::hecs::Entity;

use super::cull::max_stretch;
use crate::components::AnimationPlayer;
use crate::contract::{
    AnimationLayer, AnimationLayers, BoneMask, Channel, ChannelValues, Clip, Interpolation, JointGpu, MAX_ANIM_LAYERS, MAX_JOINTS,
    Mat4Cols, ModelAsset, PALETTE_ALIGN, Palette, Pose, Poses, PublishedModel, Rig, Sphere, Trs,
};

/// Room for the rounding of weights that sum to 1.
const SKIN_SLACK: f32 = 1.001;

/// Where in a clip of `duration` seconds a time of `time` is.
pub fn clip_time(time: f32, duration: f32, looping: bool) -> f32 {
    if !(time.is_finite() && duration > 0.0) {
        return 0.0;
    }
    if looping && !(0.0..=duration).contains(&time) { time.rem_euclid(duration) } else { time.clamp(0.0, duration) }
}

/// What makes two entities stand exactly alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Id {
    model: u32,
    revision: u64,
    /// Clip, time, blend clip, blend time, blend weight; `None` for the rest pose.
    clips: Option<[u32; 5]>,
}

/// One active override layer packed for pose-sharing comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LayerKey {
    /// Clip, time, blend clip, blend time, blend weight, layer weight.
    clips: [u32; 6],
    mask: BoneMask,
}

/// What makes two layered entities stand exactly alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LayeredId {
    model: u32,
    revision: u64,
    base: Option<[u32; 5]>,
    layers: [Option<LayerKey>; MAX_ANIM_LAYERS],
}

fn pack_track(
    rig: &Rig,
    clip: u32,
    time: f32,
    looping: bool,
    blend_clip: u32,
    blend_time: f32,
    blend: f32,
    blend_looping: bool,
) -> Option<[u32; 5]> {
    let main = rig.clips.get(clip as usize)?;
    let blend = if blend > 0.0 { blend.min(1.0) } else { 0.0 };
    let other = rig.clips.get(blend_clip as usize).filter(|_| blend > 0.0);
    let bits = match other {
        Some(other) => [blend_clip, clip_time(blend_time, other.duration, blend_looping).to_bits(), blend.to_bits()],
        None => [0; 3],
    };
    Some([clip, clip_time(time, main.duration, looping).to_bits(), bits[0], bits[1], bits[2]])
}

fn pack_player(rig: &Rig, p: &AnimationPlayer) -> Option<[u32; 5]> {
    let looping = p.looping != 0;
    let blend_looping = if p.is_crossfading() { p.blend_looping != 0 } else { looping };
    pack_track(rig, p.clip, p.time, looping, p.blend_clip, p.blend_time, p.blend, blend_looping)
}

fn pack_layer(rig: &Rig, l: &AnimationLayer) -> Option<LayerKey> {
    let weight = if l.weight.is_finite() && l.weight > 0.0 { l.weight.min(1.0) } else { 0.0 };
    if weight <= 0.0 || l.mask == BoneMask::EMPTY {
        return None;
    }
    let blend_looping = if l.is_crossfading() { l.blend_looping } else { l.looping };
    let [c, t, bc, bt, b] = pack_track(rig, l.clip, l.time, l.looping, l.blend_clip, l.blend_time, l.blend, blend_looping)?;
    Some(LayerKey { clips: [c, t, bc, bt, b, weight.to_bits()], mask: l.mask })
}

fn pack_layers(rig: &Rig, layers: Option<&AnimationLayers>) -> ([Option<LayerKey>; MAX_ANIM_LAYERS], bool) {
    let mut out = [None; MAX_ANIM_LAYERS];
    let mut any = false;
    if let Some(layers) = layers {
        for (slot, layer) in out.iter_mut().zip(layers.layers.iter().take(MAX_ANIM_LAYERS)) {
            *slot = pack_layer(rig, layer);
            any |= slot.is_some();
        }
    }
    (out, any)
}

/// Evaluates model-space global matrices for `published` under `player` and optional `layers`.
/// Returns `false` when the model is in its rest pose (caller reads `published.node_globals`), or
/// `true` after writing all posed node globals into `out`.
pub(crate) fn evaluate_node_globals(
    published: &PublishedModel,
    player: Option<&AnimationPlayer>,
    layers: Option<&AnimationLayers>,
    first: &mut Vec<Trs>,
    second: &mut Vec<Trs>,
    third: &mut Vec<Trs>,
    out: &mut Vec<Mat4Cols>,
) -> bool {
    let rig = &published.model.rig;
    let base = player.and_then(|p| pack_player(rig, p));
    let (packed_layers, has_layer) = pack_layers(rig, layers);
    if base.is_none() && !has_layer {
        return false;
    }
    out.clear();
    sample_targets(&published.model, base, &packed_layers, first, second, third);
    chain_node_globals(&published.model, first, out);
    true
}

/// Fills a [`Poses`]: `begin`, `add` (or `add_layered`) each entity once, `finish`. Kept between
/// frames, so that neither allocates once warm.
#[derive(Debug, Default)]
pub struct PoseBuilder {
    shared: HashMap<Id, u32>,
    shared_layered: HashMap<LayeredId, u32>,
    first: Vec<Trs>,
    second: Vec<Trs>,
    third: Vec<Trs>,
    /// The joint matrices of one skin at a time, and their spheres.
    matrices: Vec<Mat4>,
    spheres: Vec<(Vec3, f32)>,
}

impl PoseBuilder {
    pub fn begin(&mut self, out: &mut Poses) {
        self.shared.clear();
        self.shared_layered.clear();
        out.clear();
    }

    /// The pose of `entity`, whose mesh is `published` under the handle `model`. Nothing to do for
    /// a model without skins that is not being animated.
    pub fn add(&mut self, out: &mut Poses, entity: Entity, model: u32, published: &PublishedModel, player: Option<&AnimationPlayer>) {
        let rig = &published.model.rig;
        let played = player.and_then(|p| pack_player(rig, p));
        if played.is_none() && published.skin.skinned_parts == 0 {
            return;
        }
        let id = Id { model, revision: published.revision, clips: played };
        let pose = match self.shared.get(&id) {
            Some(&pose) => pose,
            None => {
                let pose = out.poses.len() as u32;
                let built = self.build(out, id, published);
                out.poses.push(built);
                self.shared.insert(id, pose);
                pose
            }
        };
        out.entities.push((entity, pose));
    }

    /// Like [`add`](Self::add), but also applies up to [`MAX_ANIM_LAYERS`] bone-masked override
    /// layers. When no layer is active, delegates straight to [`add`](Self::add) so unlayered
    /// entities share poses with zero extra overhead.
    pub fn add_layered(
        &mut self,
        out: &mut Poses,
        entity: Entity,
        model: u32,
        published: &PublishedModel,
        player: Option<&AnimationPlayer>,
        layers: Option<&AnimationLayers>,
    ) {
        let rig = &published.model.rig;
        let (packed_layers, has_layer) = pack_layers(rig, layers);
        if !has_layer {
            self.add(out, entity, model, published, player);
            return;
        }
        let base = player.and_then(|p| pack_player(rig, p));
        let id = LayeredId { model, revision: published.revision, base, layers: packed_layers };
        let pose = match self.shared_layered.get(&id) {
            Some(&pose) => pose,
            None => {
                let pose = out.poses.len() as u32;
                sample_targets(&published.model, base, &packed_layers, &mut self.first, &mut self.second, &mut self.third);
                let nodes = Some(chain_node_globals(&published.model, &self.first, &mut out.node_globals));
                let built = self.finish_pose(out, model, published, nodes);
                out.poses.push(built);
                self.shared_layered.insert(id, pose);
                pose
            }
        };
        out.entities.push((entity, pose));
    }

    pub fn finish(&mut self, out: &mut Poses) {
        out.entities.sort_unstable_by_key(|(e, _)| e.id());
        // a binding covers MAX_JOINTS from any palette's start
        if let Some(last) = out.skins.iter().map(|p| p.start).max() {
            out.joints.resize(out.joints.len().max(last as usize + MAX_JOINTS), JointGpu::default());
        }
    }

    fn build(&mut self, out: &mut Poses, id: Id, published: &PublishedModel) -> Pose {
        let nodes = id.clips.map(|clips| {
            sample_targets(&published.model, Some(clips), &[None; MAX_ANIM_LAYERS], &mut self.first, &mut self.second, &mut self.third);
            chain_node_globals(&published.model, &self.first, &mut out.node_globals)
        });
        self.finish_pose(out, id.model, published, nodes)
    }

    fn finish_pose(&mut self, out: &mut Poses, model_id: u32, published: &PublishedModel, nodes: Option<u32>) -> Pose {
        let model = &published.model;
        let skins = out.skins.len() as u32;
        let bounds = out.bounds.len() as u32;
        out.bounds.resize(out.bounds.len() + published.skin.skinned_parts as usize, Sphere::default());
        if published.skin.skinned_parts == 0 {
            return Pose { model: model_id, revision: published.revision, nodes, skins, bounds };
        }
        for (skin_index, skin) in model.rig.skins.iter().enumerate() {
            let globals = match nodes {
                Some(start) => &out.node_globals[start as usize..],
                None => &published.node_globals[..],
            };
            self.matrices.clear();
            self.matrices.extend(skin.joints.iter().zip(&skin.inverse_bind).take(MAX_JOINTS).map(|(&joint, inverse)| {
                let global = globals.get(joint as usize).map_or(Mat4::IDENTITY, Mat4::from_cols_array_2d);
                global * Mat4::from_cols_array_2d(inverse)
            }));
            let start = out.joints.len().next_multiple_of(PALETTE_ALIGN);
            out.joints.resize(start, JointGpu::default());
            out.joints
                .extend(self.matrices.iter().map(|m| JointGpu { rows: [m.row(0).to_array(), m.row(1).to_array(), m.row(2).to_array()] }));
            let finite = self.matrices.iter().all(Mat4::is_finite);
            out.skins.push(Palette { start: start as u32, finite });

            // the bounds of the parts this skin draws
            for part in published.skin.parts.iter().flatten().filter(|p| p.skin == skin_index as u32) {
                let joints = published.skin.bounds.get(part.bounds as usize).map_or(&[][..], Vec::as_slice);
                if let Some(slot) = out.bounds.get_mut((bounds + part.ordinal) as usize) {
                    *slot = self.posed_bounds(joints);
                }
            }
        }
        Pose { model: model_id, revision: published.revision, nodes, skins, bounds }
    }

    /// Around every joint's vertices as that joint moves them. A skinned vertex is a weighted mean
    /// of those, so it lies inside too.
    fn posed_bounds(&mut self, joints: &[(u16, Sphere)]) -> Sphere {
        self.spheres.clear();
        let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for &(joint, sphere) in joints {
            let Some(m) = self.matrices.get(usize::from(joint)) else { continue };
            let center = m.transform_point3(Vec3::from_array(sphere.center));
            let radius = sphere.radius * max_stretch(&Mat3::from_mat4(*m)) * SKIN_SLACK;
            (min, max) = (min.min(center - radius), max.max(center + radius));
            self.spheres.push((center, radius));
        }
        if self.spheres.is_empty() {
            return Sphere::default();
        }
        let center = (min + max) * 0.5;
        let radius = self.spheres.iter().map(|&(c, r)| c.distance(center) + r).fold(0.0, f32::max);
        Sphere { center: center.to_array(), radius }
    }
}

/// Set what the clip's channels move, at `time`.
fn sample_targets(
    model: &ModelAsset,
    base: Option<[u32; 5]>,
    layers: &[Option<LayerKey>; MAX_ANIM_LAYERS],
    first: &mut Vec<Trs>,
    second: &mut Vec<Trs>,
    third: &mut Vec<Trs>,
) {
    let rest = || model.rig.targets.iter().map(|t| t.rest);
    first.clear();
    first.extend(rest());
    if let Some([clip, time, other, other_time, blend]) = base {
        if let Some(clip) = model.rig.clips.get(clip as usize) {
            sample(clip, f32::from_bits(time), first);
        }
        let blend = f32::from_bits(blend);
        if let Some(clip) = model.rig.clips.get(other as usize).filter(|_| blend > 0.0) {
            second.clear();
            second.extend(rest());
            sample(clip, f32::from_bits(other_time), second);
            for (a, b) in first.iter_mut().zip(second.iter()) {
                mix(a, b, blend);
            }
        }
    }
    for layer in layers.iter().flatten() {
        let [clip, time, other, other_time, blend, weight] = layer.clips;
        second.clear();
        second.extend(rest());
        if let Some(clip) = model.rig.clips.get(clip as usize) {
            sample(clip, f32::from_bits(time), second);
        }
        let blend = f32::from_bits(blend);
        if let Some(clip) = model.rig.clips.get(other as usize).filter(|_| blend > 0.0) {
            third.clear();
            third.extend(rest());
            sample(clip, f32::from_bits(other_time), third);
            for (a, b) in second.iter_mut().zip(third.iter()) {
                mix(a, b, blend);
            }
        }
        let weight = f32::from_bits(weight);
        for ((target, base_trs), layer_trs) in model.rig.targets.iter().zip(first.iter_mut()).zip(second.iter()) {
            if layer.mask.contains(target.node) {
                mix(base_trs, layer_trs, weight);
            }
        }
    }
}

fn chain_node_globals(model: &ModelAsset, targets: &[Trs], out: &mut Vec<Mat4Cols>) -> u32 {
    let start = out.len();
    out.extend(model.nodes.iter().map(|n| n.local));
    let locals = &mut out[start..];
    for (target, trs) in model.rig.targets.iter().zip(targets) {
        if let Some(local) = locals.get_mut(target.node as usize) {
            *local = trs.matrix().to_cols_array_2d();
        }
    }
    // a parent comes before its children
    for (i, node) in model.nodes.iter().enumerate() {
        if let Some(parent) = node.parent.map(|p| p as usize).filter(|&p| p < i) {
            let global = Mat4::from_cols_array_2d(&locals[parent]) * Mat4::from_cols_array_2d(&locals[i]);
            locals[i] = global.to_cols_array_2d();
        }
    }
    start as u32
}

fn sample(clip: &Clip, time: f32, targets: &mut [Trs]) {
    for channel in &clip.channels {
        let Some(trs) = targets.get_mut(channel.target as usize) else { continue };
        match &channel.values {
            ChannelValues::Translation(values) => {
                if let Some(v) = at(channel, values, time) {
                    trs.translation = v;
                }
            }
            ChannelValues::Scale(values) => {
                if let Some(v) = at(channel, values, time) {
                    trs.scale = v;
                }
            }
            ChannelValues::Rotation(values) => {
                if let Some(v) = rotation_at(channel, values, time) {
                    trs.rotation = v.to_array();
                }
            }
        }
    }
}

/// The keys around `time` and how far between them it is; `dt` is 0 outside the keys.
struct Span {
    from: usize,
    to: usize,
    u: f32,
    dt: f32,
}

fn span(times: &[f32], time: f32) -> Option<Span> {
    let last = times.len().checked_sub(1)?;
    let after = times.partition_point(|&k| k <= time);
    if after == 0 || after > last {
        let key = after.min(last);
        return Some(Span { from: key, to: key, u: 0.0, dt: 0.0 });
    }
    let (a, b) = (times[after - 1], times[after]);
    Some(Span { from: after - 1, to: after, u: (time - a) / (b - a), dt: b - a })
}

/// The cubic Hermite spline of glTF, per component.
fn hermite<const N: usize>(values: &[[f32; N]], s: &Span) -> Option<[f32; N]> {
    let (p0, m0) = (values.get(3 * s.from + 1)?, values.get(3 * s.from + 2)?);
    let (m1, p1) = (values.get(3 * s.to)?, values.get(3 * s.to + 1)?);
    let (u, u2, u3) = (s.u, s.u * s.u, s.u * s.u * s.u);
    Some(std::array::from_fn(|i| {
        (2.0 * u3 - 3.0 * u2 + 1.0) * p0[i] + s.dt * (u3 - 2.0 * u2 + u) * m0[i] + (-2.0 * u3 + 3.0 * u2) * p1[i] + s.dt * (u3 - u2) * m1[i]
    }))
}

fn at(channel: &Channel, values: &[[f32; 3]], time: f32) -> Option<[f32; 3]> {
    let s = span(&channel.times, time)?;
    match channel.interpolation {
        Interpolation::Step => values.get(s.from).copied(),
        Interpolation::Linear => {
            let (a, b) = (Vec3::from_array(*values.get(s.from)?), Vec3::from_array(*values.get(s.to)?));
            Some(a.lerp(b, s.u).to_array())
        }
        Interpolation::CubicSpline if s.dt == 0.0 => values.get(3 * s.from + 1).copied(),
        Interpolation::CubicSpline => hermite(values, &s),
    }
}

fn rotation_at(channel: &Channel, values: &[[f32; 4]], time: f32) -> Option<Quat> {
    let s = span(&channel.times, time)?;
    let key = |i: usize| values.get(i).map(|&v| Quat::from_array(v));
    match channel.interpolation {
        Interpolation::Step => key(s.from),
        Interpolation::Linear => Some(short_way(key(s.from)?, key(s.to)?, s.u)),
        Interpolation::CubicSpline if s.dt == 0.0 => key(3 * s.from + 1),
        Interpolation::CubicSpline => {
            let q = Quat::from_array(hermite(values, &s)?);
            let length = q.length();
            if length > 1e-6 { Some(q * length.recip()) } else { key(3 * s.from + 1) }
        }
    }
}

/// Spherical interpolation between unit quaternions, along the shorter arc.
fn short_way(a: Quat, b: Quat, u: f32) -> Quat {
    let b = if a.dot(b) < 0.0 { -b } else { b };
    a.slerp(b, u).normalize()
}

fn mix(a: &mut Trs, b: &Trs, weight: f32) {
    let lerp = |a: [f32; 3], b: [f32; 3]| Vec3::from_array(a).lerp(Vec3::from_array(b), weight).to_array();
    a.translation = lerp(a.translation, b.translation);
    a.scale = lerp(a.scale, b.scale);
    a.rotation = short_way(Quat::from_array(a.rotation), Quat::from_array(b.rotation), weight).to_array();
}

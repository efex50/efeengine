//! Clips -> poses: sample the channels, chain the nodes parents first, and fill joint palettes and
//! culling bounds. CPU only, deterministic, and free of heap allocation once warm.

use std::collections::HashMap;

use efeengine_core::glam::{Mat3, Mat4, Quat, Vec3};
use efeengine_core::hecs::Entity;

use super::cull::max_stretch;
use crate::components::AnimationPlayer;
use crate::contract::{
    Channel, ChannelValues, Clip, Interpolation, JointGpu, MAX_JOINTS, PALETTE_ALIGN, Palette, Pose, Poses, PublishedModel, Sphere, Trs,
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

/// Fills a [`Poses`]: `begin`, `add` each entity once, `finish`. Kept between frames, so that
/// neither allocates once warm.
#[derive(Debug, Default)]
pub struct PoseBuilder {
    shared: HashMap<Id, u32>,
    first: Vec<Trs>,
    second: Vec<Trs>,
    /// The joint matrices of one skin at a time, and their spheres.
    matrices: Vec<Mat4>,
    spheres: Vec<(Vec3, f32)>,
}

impl PoseBuilder {
    pub fn begin(&mut self, out: &mut Poses) {
        self.shared.clear();
        out.clear();
    }

    /// The pose of `entity`, whose mesh is `published` under the handle `model`. Nothing to do for
    /// a model without skins that is not being animated.
    pub fn add(&mut self, out: &mut Poses, entity: Entity, model: u32, published: &PublishedModel, player: Option<&AnimationPlayer>) {
        let rig = &published.model.rig;
        let played = player.and_then(|p| {
            let clip = rig.clips.get(p.clip as usize)?;
            let looping = p.looping != 0;
            let blend = if p.blend > 0.0 { p.blend.min(1.0) } else { 0.0 };
            let other = rig.clips.get(p.blend_clip as usize).filter(|_| blend > 0.0);
            let bits = match other {
                Some(other) => [p.blend_clip, clip_time(p.blend_time, other.duration, looping).to_bits(), blend.to_bits()],
                None => [0; 3],
            };
            Some([p.clip, clip_time(p.time, clip.duration, looping).to_bits(), bits[0], bits[1], bits[2]])
        });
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

    pub fn finish(&mut self, out: &mut Poses) {
        out.entities.sort_unstable_by_key(|(e, _)| e.id());
        // a binding covers MAX_JOINTS from any palette's start
        if let Some(last) = out.skins.iter().map(|p| p.start).max() {
            out.joints.resize(out.joints.len().max(last as usize + MAX_JOINTS), JointGpu::default());
        }
    }

    fn build(&mut self, out: &mut Poses, id: Id, published: &PublishedModel) -> Pose {
        let model = &published.model;
        let nodes = id.clips.map(|[clip, time, other, other_time, blend]| {
            let rest = || model.rig.targets.iter().map(|t| t.rest);
            self.first.clear();
            self.first.extend(rest());
            if let Some(clip) = model.rig.clips.get(clip as usize) {
                sample(clip, f32::from_bits(time), &mut self.first);
            }
            let blend = f32::from_bits(blend);
            if let Some(clip) = model.rig.clips.get(other as usize).filter(|_| blend > 0.0) {
                self.second.clear();
                self.second.extend(rest());
                sample(clip, f32::from_bits(other_time), &mut self.second);
                for (a, b) in self.first.iter_mut().zip(&self.second) {
                    mix(a, b, blend);
                }
            }
            let start = out.node_globals.len();
            out.node_globals.extend(model.nodes.iter().map(|n| n.local));
            let locals = &mut out.node_globals[start..];
            for (target, trs) in model.rig.targets.iter().zip(&self.first) {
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
        });

        let skins = out.skins.len() as u32;
        let bounds = out.bounds.len() as u32;
        out.bounds.resize(out.bounds.len() + published.skin.skinned_parts as usize, Sphere::default());
        if published.skin.skinned_parts == 0 {
            return Pose { model: id.model, revision: id.revision, nodes, skins, bounds };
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
        Pose { model: id.model, revision: id.revision, nodes, skins, bounds }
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

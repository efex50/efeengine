//! Bone sockets and world-space joint transform queries.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use efeengine_core::glam::{Affine3A, Mat4, Quat, Vec3};
use efeengine_core::prelude::*;

use crate::assets::Assets3D;
use crate::components::{AnimationPlayer, BoneSocket};
use crate::contract::{AnimationLayers, AssetSnapshot, Mat4Cols, Trs};
use crate::prepare::evaluate_node_globals;

/// Maximum `Parent` depth walked when reconstructing an entity's world transform.
const MAX_PARENT_DEPTH: usize = 64;
/// Shortest quaternion that still has a direction.
const MIN_ROTATION: f32 = 1e-6;

/// Buffer set reused across frames by [`socket_system`].
#[derive(Default)]
struct SocketScratch {
    pending: Vec<(Entity, Entity, BoneSocket)>,
    index: HashMap<Entity, usize>,
    in_degree: Vec<usize>,
    head: Vec<usize>,
    next: Vec<usize>,
    to: Vec<usize>,
    seen_stamp: Vec<u32>,
    ready: BinaryHeap<Reverse<usize>>,
    done: Vec<bool>,
    order: Vec<usize>,
    first: Vec<Trs>,
    second: Vec<Trs>,
    third: Vec<Trs>,
    globals: Vec<Mat4Cols>,
}

/// Runs in `PostUpdate` at `order::TRANSFORM - 10`, right before core `propagate_transforms`
/// (`order::TRANSFORM = 900`).
///
/// For targets carrying [`PreviousTransform3D`], unparented (and cross-parented) sockets evaluate
/// the target's interpolated world transform using `Time::alpha` so they match the pose core
/// transform propagation produces on the very same frame.
///
/// Pending sockets are topologically ordered after their target and parent ancestor chains (cycles
/// broken deterministically by entity id) and written immediately so chained and cross-parented
/// sockets see the same frame's transforms.
pub(super) fn socket_system() -> impl FnMut(&mut Ctx<'_>) + 'static {
    let mut scratch = SocketScratch::default();
    move |cx| {
        scratch.pending.clear();
        for (entity, socket) in &mut cx.world.query::<(Entity, &BoneSocket)>() {
            if socket.enabled == 0 {
                continue;
            }
            let Some(target) = socket.target_entity() else { continue };
            if target == entity {
                continue;
            }
            scratch.pending.push((entity, target, *socket));
        }
        if scratch.pending.is_empty() {
            return;
        }
        let Some(snapshot) = cx.resources.get::<Assets3D>().map(|a| a.snapshot()) else {
            return;
        };
        // Sort by entity id first so heap indices break ties and cycles deterministically.
        scratch.pending.sort_unstable_by_key(|(entity, _, _)| entity.id());
        topo_order(cx.world, &mut scratch);
        let alpha = Some(cx.time.alpha());

        for pos in 0..scratch.order.len() {
            let (entity, target, socket) = scratch.pending[scratch.order[pos]];
            let Some(node_model) = node_model_transform(
                cx.world,
                &snapshot,
                target,
                socket.node,
                &mut scratch.first,
                &mut scratch.second,
                &mut scratch.third,
                &mut scratch.globals,
            ) else {
                continue;
            };
            let Some(offset) = offset_matrix(&socket) else { continue };
            let local_to_target = node_model * offset;
            let socket_parent = effective_parent_3d(cx.world, entity);

            let desired_local = if socket_parent == Some(target) {
                local_to_target
            } else {
                let desired_world = world_transform_at(cx.world, target, alpha) * local_to_target;
                match socket_parent {
                    None => desired_world,
                    Some(other_parent) => {
                        let parent_world = world_transform_at(cx.world, other_parent, alpha);
                        if !invertible(&parent_world) {
                            continue;
                        }
                        parent_world.inverse() * desired_world
                    }
                }
            };

            if let Some(transform) = decompose(desired_local) {
                if let Ok(mut slot) = cx.world.get::<&mut Transform3D>(entity) {
                    *slot = transform;
                } else {
                    let _ = cx.world.insert_one(entity, transform);
                }
            }
        }
    }
}

/// Topologically order `scratch.pending` (already sorted by entity id) after each socket's
/// `target` and `Parent` ancestor chains, breaking cycles deterministically by lowest entity id.
fn topo_order(world: &World, scratch: &mut SocketScratch) {
    let n = scratch.pending.len();
    scratch.index.clear();
    scratch.index.reserve(n);
    for (i, &(entity, _, _)) in scratch.pending.iter().enumerate() {
        scratch.index.insert(entity, i);
    }
    scratch.in_degree.clear();
    scratch.in_degree.resize(n, 0);
    scratch.head.clear();
    scratch.head.resize(n, usize::MAX);
    scratch.next.clear();
    scratch.to.clear();
    scratch.seen_stamp.clear();
    scratch.seen_stamp.resize(n, 0);

    for i in 0..n {
        let (entity, target, _) = scratch.pending[i];
        let stamp = (i + 1) as u32;
        add_chain_deps(
            world,
            &scratch.index,
            target,
            i,
            stamp,
            &mut scratch.seen_stamp,
            &mut scratch.in_degree,
            &mut scratch.head,
            &mut scratch.next,
            &mut scratch.to,
        );
        if let Some(parent) = world.get::<&Parent>(entity).ok().and_then(|p| p.entity()) {
            add_chain_deps(
                world,
                &scratch.index,
                parent,
                i,
                stamp,
                &mut scratch.seen_stamp,
                &mut scratch.in_degree,
                &mut scratch.head,
                &mut scratch.next,
                &mut scratch.to,
            );
        }
    }

    scratch.ready.clear();
    for (i, &deg) in scratch.in_degree.iter().enumerate() {
        if deg == 0 {
            scratch.ready.push(Reverse(i));
        }
    }
    scratch.done.clear();
    scratch.done.resize(n, false);
    scratch.order.clear();
    scratch.order.reserve(n);
    let mut next_unplaced = 0usize;
    while scratch.order.len() < n {
        let u = loop {
            match scratch.ready.pop() {
                Some(Reverse(i)) if !scratch.done[i] => break i,
                Some(_) => {}
                None => {
                    while scratch.done[next_unplaced] {
                        next_unplaced += 1;
                    }
                    break next_unplaced;
                }
            }
        };
        scratch.done[u] = true;
        scratch.order.push(u);
        let mut edge = scratch.head[u];
        while edge != usize::MAX {
            let v = scratch.to[edge];
            if !scratch.done[v] {
                scratch.in_degree[v] -= 1;
                if scratch.in_degree[v] == 0 {
                    scratch.ready.push(Reverse(v));
                }
            }
            edge = scratch.next[edge];
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn add_chain_deps(
    world: &World,
    index: &HashMap<Entity, usize>,
    start: Entity,
    dependent: usize,
    stamp: u32,
    seen_stamp: &mut [u32],
    in_degree: &mut [usize],
    head: &mut [usize],
    next: &mut Vec<usize>,
    to: &mut Vec<usize>,
) {
    let mut visited = [start; MAX_PARENT_DEPTH];
    let mut len = 0usize;
    let mut cur = Some(start);
    while let Some(e) = cur {
        if len >= MAX_PARENT_DEPTH || visited[..len].contains(&e) {
            break;
        }
        visited[len] = e;
        len += 1;
        let socket_idx = index.get(&e).copied();
        if let Some(dep) = socket_idx
            && dep != dependent
            && seen_stamp[dep] != stamp
        {
            seen_stamp[dep] = stamp;
            in_degree[dependent] += 1;
            next.push(head[dep]);
            to.push(dependent);
            head[dep] = to.len() - 1;
        }
        // Stop where `propagate_transforms` stops, except keep walking through pending sockets
        // whose `Transform3D` will be inserted on this frame.
        if socket_idx.is_none() && world.get::<&Transform3D>(e).is_err() {
            break;
        }
        cur = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
    }
}

/// Query the exact world-space 4x4 transform of `node` on `entity` at any time (in `Update`,
/// `PostUpdate`, etc.), evaluating [`AnimationPlayer`] and optional [`AnimationLayers`].
///
/// Walks `entity`'s authoritative `Transform3D` and `Parent` chain (depth cap 64, cycle-safe).
/// Returns `None` if `entity` lacks a ready `MeshHandle` or `node` is out of range.
pub fn query_joint_transform(world: &World, assets: &Assets3D, entity: Entity, node: u32) -> Option<Mat4> {
    let snapshot = assets.snapshot();
    let (mut first, mut second, mut third, mut globals) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let local = node_model_transform(world, &snapshot, entity, node, &mut first, &mut second, &mut third, &mut globals)?;
    Some(world_transform_at(world, entity, None) * local)
}

/// Like [`query_joint_transform`], resolving `name` as a joint (falling back to any named node).
pub fn query_joint_transform_by_name(world: &World, assets: &Assets3D, entity: Entity, name: &str) -> Option<Mat4> {
    let mesh = *world.get::<&MeshHandle>(entity).ok()?;
    let node = assets.find_joint(mesh, name).or_else(|| assets.find_node(mesh, name))?;
    query_joint_transform(world, assets, entity, node)
}

fn node_model_transform(
    world: &World,
    snapshot: &AssetSnapshot,
    entity: Entity,
    node: u32,
    first: &mut Vec<Trs>,
    second: &mut Vec<Trs>,
    third: &mut Vec<Trs>,
    globals: &mut Vec<Mat4Cols>,
) -> Option<Mat4> {
    let mesh = *world.get::<&MeshHandle>(entity).ok()?;
    let published = snapshot.models.get(&mesh.id)?;
    if (node as usize) >= published.model.nodes.len() {
        return None;
    }
    let player = world.get::<&AnimationPlayer>(entity).ok();
    let layers = world.get::<&AnimationLayers>(entity).ok();
    let cols = if evaluate_node_globals(published, player.as_deref(), layers.as_deref(), first, second, third, globals) {
        globals.get(node as usize)?
    } else {
        published.node_globals.get(node as usize)?
    };
    Some(Mat4::from_cols_array_2d(cols))
}

fn effective_parent_3d(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<&Parent>(entity).ok().and_then(|p| p.entity()).filter(|&p| world.get::<&Transform3D>(p).is_ok())
}

fn local_transform_at(world: &World, entity: Entity, alpha: Option<f32>) -> Option<(Affine3A, Option<Entity>)> {
    let raw = *world.get::<&Transform3D>(entity).ok()?;
    let parent = effective_parent_3d(world, entity);
    if let Some(alpha) = alpha
        && let Ok(prev) = world.get::<&PreviousTransform3D>(entity)
        && prev.valid
        && prev.parent() == parent
    {
        let within_snap = prev.snap_distance.is_none_or(|max| {
            let dist = Vec3::from_array(prev.previous.position).distance(Vec3::from_array(raw.position));
            dist.is_finite() && dist <= max
        });
        if within_snap {
            return Some((interpolate_transform_3d(prev.previous, raw, alpha).affine(), parent));
        }
    }
    Some((raw.affine(), parent))
}

fn world_transform_at(world: &World, entity: Entity, alpha: Option<f32>) -> Mat4 {
    let mut visited = [entity; MAX_PARENT_DEPTH];
    let mut len = 0usize;
    let mut world_mat = Affine3A::IDENTITY;
    let mut cur = Some(entity);
    while let Some(e) = cur {
        if len >= MAX_PARENT_DEPTH || visited[..len].contains(&e) {
            break;
        }
        visited[len] = e;
        len += 1;
        let Some((local, parent)) = local_transform_at(world, e, alpha) else {
            break;
        };
        world_mat = local * world_mat;
        cur = parent;
    }
    Mat4::from(world_mat)
}

fn offset_matrix(socket: &BoneSocket) -> Option<Mat4> {
    let pos = Vec3::from_array(socket.offset_position);
    let scale = Vec3::from_array(socket.offset_scale);
    let rot = Quat::from_array(socket.offset_rotation);
    let len = rot.length();
    if !(pos.is_finite() && scale.is_finite() && len.is_finite() && len > MIN_ROTATION) {
        return None;
    }
    Some(Mat4::from_scale_rotation_translation(scale, rot * len.recip(), pos))
}

/// Whether `m` can be inverted and decomposed. No threshold on the size: the determinant is the
/// cube of the scale, 1e-6 for a centimetre model drawn in metres.
fn invertible(m: &Mat4) -> bool {
    m.is_finite() && m.determinant().is_normal()
}

fn decompose(m: Mat4) -> Option<Transform3D> {
    if !invertible(&m) {
        return None;
    }
    let (scale, rotation, translation) = m.to_scale_rotation_translation();
    let len = rotation.length();
    if !(scale.is_finite() && rotation.is_finite() && translation.is_finite() && len.is_finite() && len > MIN_ROTATION) {
        return None;
    }
    Some(Transform3D { position: translation.to_array(), rotation: (rotation * len.recip()).to_array(), scale: scale.to_array() })
}

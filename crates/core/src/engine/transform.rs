//! Built-in motion and hierarchy systems: velocity integration (`FixedUpdate`) and transform
//! propagation of both dimensions (`PostUpdate`). Registered by `Engine::with_config`.

use glam::{Affine2, Affine3A};
use hecs::Entity;

use crate::engine::components::{Children, GlobalTransform, GlobalTransform3D, Parent, Transform, Transform3D, Velocity};
use crate::engine::schedule::{Access, ParCtx};

mod hierarchy;

/// Latched "already warned" flags of the hierarchy: each problem is logged once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HierarchyWarnings {
    /// A `Parent` cycle was found (and broken).
    pub cycle: bool,
    /// A `Transform3D` had a zero or non-finite rotation quaternion.
    pub rotation: bool,
}

/// Registered name of [`velocity_system`].
pub(crate) const VELOCITY_SYSTEM: &str = "velocity";
/// Registered name of [`propagate_transforms`].
pub(crate) const PROPAGATE_SYSTEM: &str = "propagate_transforms";

/// What [`velocity_system`] declares.
pub(crate) fn velocity_access() -> Access {
    Access::new().named(VELOCITY_SYSTEM).read::<Velocity>().write::<Transform>()
}

/// `FixedUpdate` (parallel): `position += linear * dt`, `rotation += angular * dt` with the fixed delta.
pub fn velocity_system(cx: &ParCtx<'_>) {
    let dt = cx.time.fixed_delta();
    cx.par_for_each::<(&mut Transform, &Velocity), _>(1024, move |(t, v)| {
        t.position += v.linear * dt;
        t.rotation += v.angular * dt;
    });
}

/// What [`propagate_transforms`] declares.
pub(crate) fn propagate_access() -> Access {
    Access::new()
        .named(PROPAGATE_SYSTEM)
        .read::<Transform>()
        .read::<Transform3D>()
        .read::<Parent>()
        .write::<GlobalTransform>()
        .write::<GlobalTransform3D>()
        .write::<Children>()
        .res_mut::<HierarchyWarnings>()
}

/// `PostUpdate` (parallel): compute every `GlobalTransform` from `Transform` and every
/// `GlobalTransform3D` from `Transform3D`, along the `Parent` chain (`global = parent_global *
/// local`), inserting the derived component where it is missing and removing it where its local
/// one is gone, and rebuild `Children` from the edges of both dimensions.
///
/// In each dimension a parent counts only if the entity is alive and has that transform;
/// otherwise the child is a root there. A cycle is broken by making the entity the walk meets
/// first (lowest id order) a root; it is logged once ([`HierarchyWarnings::cycle`]).
pub fn propagate_transforms(cx: &ParCtx<'_>) {
    let mut edges = Vec::new();
    // The archetype list says whether there is 3D work or a left-over 2D global: one pass over
    // it costs less than the queries it saves in a game that has neither.
    let (mut spatial, mut stale_2d) = (false, false);
    for a in cx.archetypes() {
        spatial |= a.has::<Transform3D>() || a.has::<GlobalTransform3D>();
        stale_2d |= a.has::<GlobalTransform>() && !a.has::<Transform>();
    }
    let mut cycle = propagate_2d(cx, stale_2d, &mut edges);
    let flat = edges.len();
    if spatial {
        cycle |= propagate_3d(cx, &mut edges);
    }
    if flat > 0 && edges.len() > flat {
        cycle |= hierarchy::merge(&mut edges);
    }
    if cycle {
        let mut warn = cx.res_mut::<HierarchyWarnings>();
        if !warn.cycle {
            warn.cycle = true;
            crate::global_warn("a Parent cycle was found; it was broken by treating one entity of it as a root");
        }
    }
    hierarchy::write_children(cx, &mut edges);
}

/// The 2D dimension. Appends its effective edges; returns whether a cycle was broken.
fn propagate_2d(cx: &ParCtx<'_>, stale: bool, edges: &mut Vec<hierarchy::Edge>) -> bool {
    // nodes: every entity with a Transform, sorted by id for a deterministic result
    let mut nodes: Vec<(Entity, Affine2, Option<Entity>)> =
        cx.query::<(Entity, &Transform, Option<&Parent>)>().iter().map(|(e, t, p)| (e, t.affine(), p.and_then(|p| p.entity()))).collect();
    nodes.sort_by_key(|(e, _, _)| e.id());
    let mut parent = hierarchy::parent_indices(&nodes);
    let mut global: Vec<Affine2> = vec![Affine2::IDENTITY; nodes.len()];
    let cycle = hierarchy::walk(&mut parent, |i, p| global[i] = p.map_or(nodes[i].1, |p| global[p] * nodes[i].1));

    // write GlobalTransform: update in place, insert (through commands) where missing
    for (i, (e, _, _)) in nodes.iter().enumerate() {
        let g = GlobalTransform::from_affine(global[i]);
        match cx.query_one::<&mut GlobalTransform>(*e).get() {
            Ok(slot) => *slot = g,
            Err(_) => cx.commands().insert(*e, g),
        }
    }
    if stale {
        let gone: Vec<Entity> = cx.query::<Entity>().with::<&GlobalTransform>().without::<&Transform>().iter().collect();
        for e in gone {
            cx.commands().remove::<GlobalTransform>(e);
        }
    }
    edges.extend(parent.iter().enumerate().filter_map(|(i, p)| p.map(|p| (nodes[p].0, nodes[i].0))));
    cycle
}

/// The 3D dimension, the same steps.
fn propagate_3d(cx: &ParCtx<'_>, edges: &mut Vec<hierarchy::Edge>) -> bool {
    let mut bad_rotation = false;
    let mut nodes: Vec<(Entity, Affine3A, Option<Entity>)> = cx
        .query::<(Entity, &Transform3D, Option<&Parent>)>()
        .iter()
        .map(|(e, t, p)| {
            let (local, valid) = t.checked_affine();
            bad_rotation |= !valid;
            (e, local, p.and_then(|p| p.entity()))
        })
        .collect();
    nodes.sort_by_key(|(e, _, _)| e.id());
    let mut parent = hierarchy::parent_indices(&nodes);
    let mut global: Vec<Affine3A> = vec![Affine3A::IDENTITY; nodes.len()];
    let cycle = hierarchy::walk(&mut parent, |i, p| global[i] = p.map_or(nodes[i].1, |p| global[p] * nodes[i].1));
    if bad_rotation {
        let mut warn = cx.res_mut::<HierarchyWarnings>();
        if !warn.rotation {
            warn.rotation = true;
            crate::global_warn("a Transform3D has a zero or non-finite rotation quaternion; it counts as no rotation");
        }
    }

    for (i, (e, _, _)) in nodes.iter().enumerate() {
        let g = GlobalTransform3D::from_affine(global[i]);
        match cx.query_one::<&mut GlobalTransform3D>(*e).get() {
            Ok(slot) => *slot = g,
            Err(_) => cx.commands().insert(*e, g),
        }
    }
    let stale: Vec<Entity> = cx.query::<Entity>().with::<&GlobalTransform3D>().without::<&Transform3D>().iter().collect();
    for e in stale {
        cx.commands().remove::<GlobalTransform3D>(e);
    }
    edges.extend(parent.iter().enumerate().filter_map(|(i, p)| p.map(|p| (nodes[p].0, nodes[i].0))));
    cycle
}

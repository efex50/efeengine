//! Impact event types, contact query snapshots, and internal impact-tracking state.

use std::collections::{HashMap, HashSet};

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec3;
use rapier3d::dynamics::RigidBodySet;
use rapier3d::geometry::{ColliderHandle, ColliderSet, ContactPair, NarrowPhase};
use rapier3d::math::Pose;
use rapier3d::pipeline::ActiveEvents;

use crate::components::Collider3D;
use crate::convert::vec3_from_rapier;

/// Solid collision impact event emitted at most once per contact onset when the pair's solver
/// impulse exceeds the minimum `impact_threshold` of participating colliders that opted in via
/// [`Collider3D::impact_events`].
///
/// Entities are ordered canonically by `entity_to_bits(a) <= entity_to_bits(b)` so event ordering
/// does not depend on internal solver order. `normal` is a unit world-space vector pointing
/// **from `a` toward `b`** (the direction that separates `b` away from `a`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact3D {
    /// First collider entity (`entity_to_bits(a) <= entity_to_bits(b)`).
    pub a: Entity,
    /// Second collider entity.
    pub b: Entity,
    /// Owning rigid-body entity of `a`, if attached to one.
    pub body_a: Option<Entity>,
    /// Owning rigid-body entity of `b`, if attached to one.
    pub body_b: Option<Entity>,
    /// World-space contact point (midpoint between the two deepest surface points).
    pub point: Vec3,
    /// Unit world-space contact normal pointing **from `a` toward `b`**.
    pub normal: Vec3,
    /// Total solver contact impulse magnitude applied to resolve the impact (N*s).
    ///
    /// Equal to the linear momentum transferred across the contact (roughly `m * v` for a
    /// non-bouncing drop onto a fixed floor, or `(1 + e) * m * v` with restitution `e`).
    pub impulse: f32,
}

/// Snapshot of an active contact touching a queried collider or rigid body.
///
/// Returned by [`Physics3D::contacts`](crate::Physics3D::contacts). `normal` is a unit world-space
/// vector pointing **from `self_entity` toward `other`** (the direction that separates `other`
/// away from `self_entity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact3D {
    /// Collider entity on the queried side (equals the queried entity, or one of its child
    /// colliders when querying a compound rigid body).
    pub self_entity: Entity,
    /// The other collider entity currently in contact.
    pub other: Entity,
    /// Owning rigid-body entity of `other`, if attached to one.
    pub other_body: Option<Entity>,
    /// World-space contact point (midpoint between the two surface points).
    pub point: Vec3,
    /// Unit world-space contact normal pointing **from `self_entity` toward `other`**.
    pub normal: Vec3,
    /// Penetration depth in meters (`>= 0.0`; `0.0` when just touching).
    pub depth: f32,
}

/// Internal opt-in impact tracking state stored on [`Physics3D`](crate::Physics3D).
///
/// Remains completely empty (zero per-step cost) unless at least one solid collider enables
/// [`Collider3D::impact_events`].
#[derive(Default)]
pub(crate) struct ImpactState {
    /// Minimum impulse threshold (N*s) for each solid collider that opted into impact events.
    pub(crate) thresholds: HashMap<ColliderHandle, f32>,
    /// Canonical handle pairs that have already emitted an [`Impact3D`] during their current
    /// contact span (cleared when they stop touching or either collider is removed).
    pub(crate) emitted_pairs: HashSet<(ColliderHandle, ColliderHandle)>,
    /// Subset of `emitted_pairs` where neither collider has `ActiveEvents::COLLISION_EVENTS`, so
    /// separation must be polled in `retain_live_impacts` (empty whenever `events` stays enabled).
    pub(crate) polled_pairs: Vec<(ColliderHandle, ColliderHandle)>,
    /// Impacts emitted by the most recent `step_raw` call.
    pub(crate) last_impacts: Vec<Impact3D>,
}

/// Canonical handle order matching `(min, max)` on `(index, generation)` so deduplication never
/// depends on which collider Rapier placed in `collider1`.
#[inline]
pub(crate) fn canonical_handle_pair(h1: ColliderHandle, h2: ColliderHandle) -> (ColliderHandle, ColliderHandle) {
    let k1 = (h1.0.into_raw_parts().0, h1.0.into_raw_parts().1);
    let k2 = (h2.0.into_raw_parts().0, h2.0.into_raw_parts().1);
    if k1 <= k2 { (h1, h2) } else { (h2, h1) }
}

/// Keep [`ImpactState::thresholds`] synchronized with a collider's opted-in settings.
#[inline]
pub(crate) fn sync_collider_impact(state: &mut ImpactState, handle: ColliderHandle, spec: &Collider3D) {
    if spec.impact_events && !spec.sensor && spec.impact_threshold.is_finite() && spec.impact_threshold >= 0.0 {
        state.thresholds.insert(handle, spec.impact_threshold);
    } else {
        state.thresholds.remove(&handle);
    }
}

/// Drop a removed collider from [`ImpactState::thresholds`].
#[inline]
pub(crate) fn remove_collider_impact(state: &mut ImpactState, handle: ColliderHandle) {
    state.thresholds.remove(&handle);
}

/// After `step_raw`, drop removed colliders from `thresholds` and clear pairs that are no longer
/// live. Pairs with `ActiveEvents::COLLISION_EVENTS` are cleared on `CollisionEvent::Stopped`,
/// avoiding per-step narrow-phase graph lookups (which matter when many boxes rest on one floor).
/// Only pairs where neither collider has `COLLISION_EVENTS` are polled via `contact_pairs_with`.
pub(crate) fn retain_live_impacts(
    state: &mut ImpactState,
    collider_entities: &HashMap<ColliderHandle, (Entity, Option<Entity>, bool)>,
    bodies: &RigidBodySet,
    colliders: &ColliderSet,
    narrow_phase: &NarrowPhase,
) {
    if !state.thresholds.is_empty() {
        state.thresholds.retain(|h, _| collider_entities.contains_key(h) && colliders.get(*h).is_some_and(|c| !c.is_sensor()));
    }
    if !state.emitted_pairs.is_empty() {
        state.emitted_pairs.retain(|&(h1, h2)| {
            collider_entities.contains_key(&h1)
                && collider_entities.contains_key(&h2)
                && colliders.get(h1).is_some_and(|c| !c.is_sensor())
                && colliders.get(h2).is_some_and(|c| !c.is_sensor())
        });
    }
    if !state.polled_pairs.is_empty() {
        let emitted = &mut state.emitted_pairs;
        state.polled_pairs.retain(|&(h1, h2)| {
            if !emitted.contains(&(h1, h2)) {
                return false;
            }
            let (Some(c1), Some(c2)) = (colliders.get(h1), colliders.get(h2)) else {
                emitted.remove(&(h1, h2));
                return false;
            };
            // If both colliders now emit `COLLISION_EVENTS`, `Stopped` will maintain the pair.
            if (c1.active_events() | c2.active_events()).contains(ActiveEvents::COLLISION_EVENTS) {
                return false;
            }
            let b1_active = c1.parent().and_then(|bh| bodies.get(bh)).is_some_and(|rb| rb.is_dynamic() && !rb.is_sleeping());
            let b2_active = c2.parent().and_then(|bh| bodies.get(bh)).is_some_and(|rb| rb.is_dynamic() && !rb.is_sleeping());
            if !b1_active && !b2_active {
                return true;
            }
            // Query from a dynamic side so a floor with 1000 resting boxes is never linearly scanned.
            let probe = if b1_active { h1 } else { h2 };
            let other = if b1_active { h2 } else { h1 };
            let touching = narrow_phase
                .contact_pairs_with(probe)
                .any(|p| (p.collider1 == other || p.collider2 == other) && p.has_any_active_contact());
            if !touching {
                emitted.remove(&(h1, h2));
            }
            touching
        });
    }
}

/// Compute the world-space contact point and unit normal (pointing from `pair.collider1` toward
/// `pair.collider2`) for a contact pair's deepest contact.
pub(crate) fn deepest_contact_geometry(pair: &ContactPair, colliders: &ColliderSet) -> Option<(Vec3, Vec3)> {
    let co1 = colliders.get(pair.collider1)?;
    let co2 = colliders.get(pair.collider2)?;
    if let Some((manifold, contact)) = pair.find_deepest_contact() {
        let wp1 = match manifold.subshape_pos1() {
            Some(sub) => *co1.position() * sub,
            None => *co1.position(),
        };
        let wp2 = match manifold.subshape_pos2() {
            Some(sub) => *co2.position() * sub,
            None => *co2.position(),
        };
        let p1 = wp1 * contact.local_p1;
        let p2 = wp2 * contact.local_p2;
        let point = vec3_from_rapier((p1 + p2) * 0.5);
        let raw_n = vec3_from_rapier(manifold.data.normal);
        let normal = normalize_or_zero(raw_n);
        if point.is_finite() && normal.is_finite() {
            return Some((point, normal));
        }
    }
    let midpoint = vec3_from_rapier((co1.position().translation + co2.position().translation) * 0.5);
    let fallback_n = normalize_or_zero(vec3_from_rapier(pair.total_impulse()));
    if midpoint.is_finite() && fallback_n.is_finite() { Some((midpoint, fallback_n)) } else { None }
}

/// Normalize a vector safely without producing NaNs.
#[inline]
pub(crate) fn normalize_or_zero(v: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq.is_finite() && len_sq > 1e-12 { v * len_sq.sqrt().recip() } else { Vec3::ZERO }
}

/// Build an [`Impact3D`] in canonical entity order (`entity_to_bits(a) <= entity_to_bits(b)`),
/// flipping the contact normal when `e1` and `e2` are swapped so `normal` always points from `a`
/// toward `b`.
pub(crate) fn build_impact_event(
    e1: Entity,
    b1: Option<Entity>,
    e2: Entity,
    b2: Option<Entity>,
    pair: &ContactPair,
    colliders: &ColliderSet,
    impulse: f32,
) -> Option<Impact3D> {
    let (point, n1_to_2) = deepest_contact_geometry(pair, colliders)?;
    let (a, b, body_a, body_b, normal) =
        if entity_to_bits(e1) <= entity_to_bits(e2) { (e1, e2, b1, b2, n1_to_2) } else { (e2, e1, b2, b1, -n1_to_2) };
    Some(Impact3D { a, b, body_a, body_b, point, normal, impulse })
}

/// Collect active solid contact points touching `handles` in deterministic order.
pub(crate) fn collect_contacts(
    handles: &[ColliderHandle],
    collider_entities: &HashMap<ColliderHandle, (Entity, Option<Entity>, bool)>,
    colliders: &ColliderSet,
    narrow_phase: &NarrowPhase,
    prediction_distance: f32,
) -> Vec<Contact3D> {
    let mut out = Vec::new();
    let max_dist = if prediction_distance.is_finite() && prediction_distance >= 0.0 { prediction_distance } else { 0.0 };
    for &ch in handles {
        let Some(self_co) = colliders.get(ch) else { continue };
        if self_co.is_sensor() {
            continue;
        }
        let Some(&(self_entity, _, _)) = collider_entities.get(&ch) else { continue };
        for pair in narrow_phase.contact_pairs_with(ch) {
            if !pair.has_any_active_contact() {
                continue;
            }
            let self_is_first = pair.collider1 == ch;
            let other_handle = if self_is_first { pair.collider2 } else { pair.collider1 };
            let (Some(co1), Some(co2)) = (colliders.get(pair.collider1), colliders.get(pair.collider2)) else { continue };
            if co1.is_sensor() || co2.is_sensor() {
                continue;
            }
            let Some(&(other, other_body, _)) = collider_entities.get(&other_handle) else { continue };
            for manifold in pair.manifolds() {
                let wp1: Pose = match manifold.subshape_pos1() {
                    Some(sub) => *co1.position() * sub,
                    None => *co1.position(),
                };
                let wp2: Pose = match manifold.subshape_pos2() {
                    Some(sub) => *co2.position() * sub,
                    None => *co2.position(),
                };
                let raw_n = normalize_or_zero(vec3_from_rapier(manifold.data.normal));
                let normal = if self_is_first { raw_n } else { -raw_n };
                if !normal.is_finite() {
                    continue;
                }
                for pt in &manifold.points {
                    if !pt.dist.is_finite() || pt.dist > max_dist {
                        continue;
                    }
                    let p1 = wp1 * pt.local_p1;
                    let p2 = wp2 * pt.local_p2;
                    let point = vec3_from_rapier((p1 + p2) * 0.5);
                    let depth = (-pt.dist).max(0.0);
                    if !point.is_finite() || !depth.is_finite() {
                        continue;
                    }
                    out.push(Contact3D { self_entity, other, other_body, point, normal, depth });
                }
            }
        }
    }
    out.sort_by(|a, b| {
        entity_to_bits(a.self_entity)
            .cmp(&entity_to_bits(b.self_entity))
            .then_with(|| entity_to_bits(a.other).cmp(&entity_to_bits(b.other)))
            .then_with(|| a.point.x.total_cmp(&b.point.x))
            .then_with(|| a.point.y.total_cmp(&b.point.y))
            .then_with(|| a.point.z.total_cmp(&b.point.z))
            .then_with(|| a.depth.total_cmp(&b.depth))
    });
    out
}

/// Canonical deterministic sort key for [`Impact3D`] events.
pub(crate) fn sort_impacts(impacts: &mut [Impact3D]) {
    impacts.sort_by(|x, y| {
        entity_to_bits(x.a)
            .cmp(&entity_to_bits(y.a))
            .then_with(|| entity_to_bits(x.b).cmp(&entity_to_bits(y.b)))
            .then_with(|| y.impulse.total_cmp(&x.impulse))
    });
}

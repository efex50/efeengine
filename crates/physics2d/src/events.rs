//! Collision and sensor events emitted as engine `Events<T>` after each physics step, plus the
//! internal `PhysicsHooks` implementation for one-way platforms.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use rapier2d::dynamics::{RigidBodySet, SoftBodySet, SoftBodyTearEvent};
use rapier2d::geometry::{ColliderHandle, ColliderSet, CollisionEvent, CollisionEventFlags, ContactPair};
use rapier2d::math::{Real, Vector};
use rapier2d::pipeline::{ContactModificationContext, EventHandler, PhysicsHooks};

/// Mapping from Rapier collider handle to `(collider_entity, owning_body_entity, pre_step_is_sensor)`.
///
/// The cached `is_sensor` flag keeps the pre-step role intact until after `step_raw` finishes, so
/// `SensorEvent2D::Exited` fired by removal or toggling `sensor` `true -> false` still reports the
/// sensor in `sensor`.
pub(crate) type ColliderEntityMap = HashMap<ColliderHandle, (Entity, Option<Entity>, bool)>;

/// Solid collision transition between two colliders, emitted exactly once per start or stop.
///
/// Entities are ordered canonically by `entity_to_bits(a) <= entity_to_bits(b)` so the event
/// shape does not depend on internal solver order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollisionEvent2D {
    /// Two non-sensor colliders started touching.
    Started { a: Entity, b: Entity, body_a: Option<Entity>, body_b: Option<Entity> },
    /// Two non-sensor colliders stopped touching (including when either collider was removed).
    Stopped { a: Entity, b: Entity, body_a: Option<Entity>, body_b: Option<Entity> },
}

/// Sensor (trigger) transition involving at least one sensor collider, emitted exactly once per
/// enter or exit.
///
/// If only one collider is a sensor, it is always placed in `sensor`. If both are sensors, they
/// are ordered canonically by `entity_to_bits(sensor) <= entity_to_bits(other)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SensorEvent2D {
    /// `other` began overlapping `sensor`.
    Entered { sensor: Entity, other: Entity, sensor_body: Option<Entity>, other_body: Option<Entity> },
    /// `other` stopped overlapping `sensor` (including when either collider was removed).
    Exited { sensor: Entity, other: Entity, sensor_body: Option<Entity>, other_body: Option<Entity> },
}

/// Internal Rapier [`EventHandler`] collecting collision and sensor transitions during a step.
pub(crate) struct EventCollector<'a> {
    entities: &'a ColliderEntityMap,
    collisions: Mutex<Vec<CollisionEvent2D>>,
    sensors: Mutex<Vec<SensorEvent2D>>,
}

impl<'a> EventCollector<'a> {
    pub(crate) fn new(entities: &'a ColliderEntityMap) -> Self {
        Self { entities, collisions: Mutex::new(Vec::new()), sensors: Mutex::new(Vec::new()) }
    }

    pub(crate) fn into_events(self) -> (Vec<CollisionEvent2D>, Vec<SensorEvent2D>) {
        let collisions = self.collisions.into_inner().unwrap_or_else(|e| e.into_inner());
        let sensors = self.sensors.into_inner().unwrap_or_else(|e| e.into_inner());
        (collisions, sensors)
    }
}

impl EventHandler for EventCollector<'_> {
    fn handle_collision_event(
        &self,
        _bodies: &RigidBodySet,
        colliders: &ColliderSet,
        event: CollisionEvent,
        _contact_pair: Option<&ContactPair>,
    ) {
        let (h1, h2, started, flags) = match event {
            CollisionEvent::Started(h1, h2, flags) => (h1, h2, true, flags),
            CollisionEvent::Stopped(h1, h2, flags) => (h1, h2, false, flags),
        };
        let (Some(&(e1, b1, cached_s1)), Some(&(e2, b2, cached_s2))) = (self.entities.get(&h1), self.entities.get(&h2)) else {
            return;
        };
        if flags.contains(CollisionEventFlags::SENSOR) {
            let live_s1 = colliders.get(h1).map(|c| c.is_sensor());
            let live_s2 = colliders.get(h2).map(|c| c.is_sensor());
            let (s1, s2) = if started {
                (live_s1.unwrap_or(cached_s1), live_s2.unwrap_or(cached_s2))
            } else if cached_s1 || cached_s2 {
                (cached_s1, cached_s2)
            } else {
                (live_s1.unwrap_or(false), live_s2.unwrap_or(false))
            };
            let (sensor, other, sensor_body, other_body) = if s1 && !s2 {
                (e1, e2, b1, b2)
            } else if s2 && !s1 {
                (e2, e1, b2, b1)
            } else if entity_to_bits(e1) <= entity_to_bits(e2) {
                (e1, e2, b1, b2)
            } else {
                (e2, e1, b2, b1)
            };
            let ev = if started {
                SensorEvent2D::Entered { sensor, other, sensor_body, other_body }
            } else {
                SensorEvent2D::Exited { sensor, other, sensor_body, other_body }
            };
            self.sensors.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
        } else {
            let (a, b, body_a, body_b) = if entity_to_bits(e1) <= entity_to_bits(e2) { (e1, e2, b1, b2) } else { (e2, e1, b2, b1) };
            let ev = if started {
                CollisionEvent2D::Started { a, b, body_a, body_b }
            } else {
                CollisionEvent2D::Stopped { a, b, body_a, body_b }
            };
            self.collisions.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
        }
    }

    fn handle_contact_force_event(
        &self,
        _dt: Real,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        _contact_pair: &ContactPair,
        _total_force_magnitude: Real,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _soft_bodies: &SoftBodySet, _event: &SoftBodyTearEvent) {}
}

/// Half-angle cone (radians) around a one-way platform's local `+Y` axis that counts as a top landing.
pub(crate) const ONE_WAY_ALLOWED_ANGLE: Real = std::f32::consts::FRAC_PI_4;

/// Rapier [`PhysicsHooks`] implementing one-way platforms for both `collider1` and `collider2`.
///
/// Mirrors `ContactModificationContext::update_as_oneway_platform` using separate 2-bit slots in
/// `manifold.user_data` so a pair of two one-way colliders cannot overwrite each other's state.
pub(crate) struct OneWayHooks<'a> {
    pub(crate) one_way: &'a HashSet<ColliderHandle>,
}

const STATE_UNKNOWN: u32 = 0;
const STATE_ALLOWED: u32 = 1;
const STATE_FORBIDDEN: u32 = 2;

fn update_one_way_slot(state: u32, local_normal: Vector, all_non_penetrating: bool, cang: Real) -> (u32, bool) {
    let ok = local_normal.dot(Vector::Y) >= cang;
    match state {
        STATE_UNKNOWN => {
            if ok {
                (STATE_ALLOWED, true)
            } else if local_normal.length_squared() > 0.1 {
                (STATE_FORBIDDEN, false)
            } else {
                (STATE_UNKNOWN, false)
            }
        }
        STATE_FORBIDDEN => {
            if ok && all_non_penetrating {
                (STATE_ALLOWED, true)
            } else {
                (STATE_FORBIDDEN, false)
            }
        }
        STATE_ALLOWED => (STATE_ALLOWED, true),
        _ => (STATE_UNKNOWN, ok),
    }
}

impl PhysicsHooks for OneWayHooks<'_> {
    fn modify_solver_contacts(&self, context: &mut ContactModificationContext) {
        let ow1 = self.one_way.contains(&context.collider1);
        let ow2 = self.one_way.contains(&context.collider2);
        if !ow1 && !ow2 {
            return;
        }
        let Some(rigid) = context.rigid_mut() else {
            return;
        };
        let cang = libm::cosf(ONE_WAY_ALLOWED_ANGLE);
        let all_non_penetrating = rigid.solver_contacts.iter().all(|c| c.dist > 0.0);
        let mut s1 = *rigid.user_data & 0b11;
        let mut s2 = (*rigid.user_data >> 2) & 0b11;
        let mut allow = true;

        if ow1 {
            if s1 == STATE_ALLOWED && rigid.solver_contacts.is_empty() {
                s1 = STATE_UNKNOWN;
            } else {
                let (next, ok) = update_one_way_slot(s1, rigid.manifold.local_n1, all_non_penetrating, cang);
                s1 = next;
                allow &= ok;
            }
        }
        if ow2 {
            if s2 == STATE_ALLOWED && rigid.solver_contacts.is_empty() {
                s2 = STATE_UNKNOWN;
            } else {
                let (next, ok) = update_one_way_slot(s2, rigid.manifold.local_n2, all_non_penetrating, cang);
                s2 = next;
                allow &= ok;
            }
        }
        *rigid.user_data = (s2 << 2) | s1;
        if !allow {
            rigid.solver_contacts.clear();
        }
    }
}

//! Collision and sensor events emitted as engine `Events<T>` after each physics step.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use rapier3d::dynamics::{RigidBodySet, SoftBodySet, SoftBodyTearEvent};
use rapier3d::geometry::{ColliderHandle, ColliderSet, CollisionEvent, CollisionEventFlags, ContactPair};
use rapier3d::math::Real;
use rapier3d::pipeline::{ActiveEvents, EventHandler};

use crate::contacts::{Impact3D, build_impact_event, canonical_handle_pair, sort_impacts};

/// Mapping from Rapier collider handle to `(collider_entity, owning_body_entity, pre_step_is_sensor)`.
///
/// The cached `is_sensor` flag keeps the pre-step role intact until after `step_raw` finishes, so
/// `SensorEvent3D::Exited` fired by removal or toggling `sensor` `true -> false` still reports the
/// sensor in `sensor`.
pub(crate) type ColliderEntityMap = HashMap<ColliderHandle, (Entity, Option<Entity>, bool)>;

/// Solid collision transition between two colliders, emitted exactly once per start or stop.
///
/// Entities are ordered canonically by `entity_to_bits(a) <= entity_to_bits(b)` so the event
/// shape does not depend on internal solver order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollisionEvent3D {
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
pub enum SensorEvent3D {
    /// `other` began overlapping `sensor`.
    Entered { sensor: Entity, other: Entity, sensor_body: Option<Entity>, other_body: Option<Entity> },
    /// `other` stopped overlapping `sensor` (including when either collider was removed).
    Exited { sensor: Entity, other: Entity, sensor_body: Option<Entity>, other_body: Option<Entity> },
}

/// Internal Rapier [`EventHandler`] collecting collision and sensor transitions during a step.
///
/// Holds a borrowed entity map that keeps removed handles (and their pre-step `is_sensor` flag)
/// alive until after the step finishes, so `Stopped`/`Exited` events fired by collider removal or
/// sensor toggling still resolve both entities and their roles accurately.
pub(crate) struct EventCollector<'a> {
    entities: &'a ColliderEntityMap,
    impact_thresholds: &'a HashMap<ColliderHandle, f32>,
    emitted_impacts: Mutex<&'a mut HashSet<(ColliderHandle, ColliderHandle)>>,
    polled_impacts: Mutex<&'a mut Vec<(ColliderHandle, ColliderHandle)>>,
    collisions: Mutex<Vec<CollisionEvent3D>>,
    sensors: Mutex<Vec<SensorEvent3D>>,
    impacts: Mutex<Vec<Impact3D>>,
}

impl<'a> EventCollector<'a> {
    pub(crate) fn new(
        entities: &'a ColliderEntityMap,
        impact_thresholds: &'a HashMap<ColliderHandle, f32>,
        emitted_impacts: &'a mut HashSet<(ColliderHandle, ColliderHandle)>,
        polled_impacts: &'a mut Vec<(ColliderHandle, ColliderHandle)>,
    ) -> Self {
        Self {
            entities,
            impact_thresholds,
            emitted_impacts: Mutex::new(emitted_impacts),
            polled_impacts: Mutex::new(polled_impacts),
            collisions: Mutex::new(Vec::new()),
            sensors: Mutex::new(Vec::new()),
            impacts: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn into_events(self) -> (Vec<CollisionEvent3D>, Vec<SensorEvent3D>, Vec<Impact3D>) {
        let collisions = self.collisions.into_inner().unwrap_or_else(|e| e.into_inner());
        let sensors = self.sensors.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut impacts = self.impacts.into_inner().unwrap_or_else(|e| e.into_inner());
        if impacts.len() > 1 {
            sort_impacts(&mut impacts);
        }
        (collisions, sensors, impacts)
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
            // Started events reflect the live collider flags (including false -> true toggles).
            // Stopped events reflect the pre-step cached flags (preserving role across removal or
            // true -> false toggles), falling back to live flags only if neither was cached true.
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
                SensorEvent3D::Entered { sensor, other, sensor_body, other_body }
            } else {
                SensorEvent3D::Exited { sensor, other, sensor_body, other_body }
            };
            self.sensors.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
        } else {
            if !started && !self.impact_thresholds.is_empty() {
                self.emitted_impacts.lock().unwrap_or_else(|e| e.into_inner()).remove(&canonical_handle_pair(h1, h2));
            }
            let (a, b, body_a, body_b) = if entity_to_bits(e1) <= entity_to_bits(e2) { (e1, e2, b1, b2) } else { (e2, e1, b2, b1) };
            let ev = if started {
                CollisionEvent3D::Started { a, b, body_a, body_b }
            } else {
                CollisionEvent3D::Stopped { a, b, body_a, body_b }
            };
            self.collisions.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
        }
    }

    fn handle_contact_force_event(
        &self,
        _dt: Real,
        _bodies: &RigidBodySet,
        colliders: &ColliderSet,
        contact_pair: &ContactPair,
        _total_force_magnitude: Real,
    ) {
        if self.impact_thresholds.is_empty() {
            return;
        }
        let h1 = contact_pair.collider1;
        let h2 = contact_pair.collider2;
        let min_threshold = match (self.impact_thresholds.get(&h1), self.impact_thresholds.get(&h2)) {
            (Some(&a), Some(&b)) => a.min(b),
            (Some(&a), None) => a,
            (None, Some(&b)) => b,
            (None, None) => return,
        };
        let (Some(&(e1, b1, _)), Some(&(e2, b2, _))) = (self.entities.get(&h1), self.entities.get(&h2)) else {
            return;
        };
        let (Some(co1), Some(co2)) = (colliders.get(h1), colliders.get(h2)) else {
            return;
        };
        if co1.is_sensor() || co2.is_sensor() {
            return;
        }
        let impulse = contact_pair.total_impulse_magnitude();
        if !impulse.is_finite() || impulse <= min_threshold {
            return;
        }
        let key = canonical_handle_pair(h1, h2);
        {
            let mut emitted = self.emitted_impacts.lock().unwrap_or_else(|e| e.into_inner());
            if !emitted.insert(key) {
                return;
            }
        }
        if !(co1.active_events() | co2.active_events()).contains(ActiveEvents::COLLISION_EVENTS) {
            self.polled_impacts.lock().unwrap_or_else(|e| e.into_inner()).push(key);
        }
        if let Some(ev) = build_impact_event(e1, b1, e2, b2, contact_pair, colliders, impulse) {
            self.impacts.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
        }
    }

    fn handle_soft_body_tear_event(&self, _soft_bodies: &SoftBodySet, _event: &SoftBodyTearEvent) {}
}

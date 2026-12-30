//! Collision and sensor events emitted as engine `Events<T>` after each physics step.

use std::collections::HashMap;
use std::sync::Mutex;

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::hecs::Entity;
use rapier3d::dynamics::{RigidBodySet, SoftBodySet, SoftBodyTearEvent};
use rapier3d::geometry::{ColliderHandle, ColliderSet, CollisionEvent, CollisionEventFlags, ContactPair};
use rapier3d::math::Real;
use rapier3d::pipeline::EventHandler;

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
    collisions: Mutex<Vec<CollisionEvent3D>>,
    sensors: Mutex<Vec<SensorEvent3D>>,
}

impl<'a> EventCollector<'a> {
    pub(crate) fn new(entities: &'a ColliderEntityMap) -> Self {
        Self { entities, collisions: Mutex::new(Vec::new()), sensors: Mutex::new(Vec::new()) }
    }

    pub(crate) fn into_events(self) -> (Vec<CollisionEvent3D>, Vec<SensorEvent3D>) {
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
        _colliders: &ColliderSet,
        _contact_pair: &ContactPair,
        _total_force_magnitude: Real,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _soft_bodies: &SoftBodySet, _event: &SoftBodyTearEvent) {}
}

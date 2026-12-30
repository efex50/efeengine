//! Impact event accessors and active contact queries implemented on [`Physics3D`].

use efeengine_core::hecs::Entity;
use rapier3d::geometry::ColliderHandle;

use crate::contacts::{Contact3D, Impact3D, collect_contacts};
use crate::world::Physics3D;

impl Physics3D {
    /// Impact events produced by the single most recent [`step_raw`](Self::step_raw) call.
    ///
    /// Cleared at the start of `PreUpdate` (so 0-step frames expose an empty slice) and when
    /// `step_raw` skips on a non-positive or non-finite `dt`. On multi-step frames, prefer
    /// `cx.events::<Impact3D>()` in `Update`/`PostUpdate` (which accumulates every substep), and
    /// use this slice inside `FixedUpdate` after `order::PHYSICS` to read only the step that just
    /// ran.
    pub fn last_impact_events(&self) -> &[Impact3D] {
        &self.impacts.last_impacts
    }

    /// Return all active solid contacts currently touching `entity` (sorted deterministically).
    ///
    /// Accepts either a collider entity or a rigid-body entity (for compound bodies, contacts from
    /// all attached child colliders are returned with each child reported in `self_entity`).
    /// Sensors, raw non-ECS colliders, and unknown or despawned entities return empty results.
    /// Each contact's `normal` points **from `self_entity` toward `other`**.
    pub fn contacts(&self, entity: Entity) -> Vec<Contact3D> {
        let mut handles: Vec<ColliderHandle> = Vec::new();
        if let Some(rec) = self.collider_records.get(&entity) {
            handles.push(rec.handle);
        }
        if let Some(rec) = self.body_records.get(&entity)
            && let Some(rb) = self.bodies.get(rec.handle)
        {
            for &ch in rb.colliders() {
                if !handles.contains(&ch) {
                    handles.push(ch);
                }
            }
        }
        if handles.is_empty() {
            return Vec::new();
        }
        collect_contacts(
            &handles,
            &self.collider_entities,
            &self.colliders,
            &self.narrow_phase,
            self.integration_parameters.prediction_distance(),
        )
    }
}

//! Per-entity and world-level warning latch table so invalid inputs log once per entity and
//! kind of problem, re-arm after becoming valid in between, and clear when no longer visited.

use std::collections::HashMap;

use efeengine_core::hecs::Entity;
use efeengine_core::prelude::global_warn;

/// Category of per-entity validation or sync failure tracked for warn-once deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WarnKind {
    Transform,
    Body,
    BodyPose,
    Collider,
    ColliderShape,
    ColliderPose,
    WritebackPose,
    ConstantForce,
    Joint,
    JointBodies,
}

/// Latched "already warned" flags stamped with the sync generation in which they were last active.
#[derive(Clone, Debug, Default)]
pub(crate) struct PhysicsWarnings {
    pub(crate) parent_cycle: bool,
    active: HashMap<(Entity, WarnKind), u64>,
}

impl PhysicsWarnings {
    /// Emit `msg` if `(entity, kind)` is not currently latched, and stamp it with `pass_gen`.
    pub(crate) fn warn_once(&mut self, entity: Entity, kind: WarnKind, msg: &str, pass_gen: u64) {
        if self.active.insert((entity, kind), pass_gen).is_none() {
            global_warn(msg);
        }
    }

    /// Refresh the generation stamp for an already-latched `(entity, kind)` warning.
    pub(crate) fn refresh(&mut self, entity: Entity, kind: WarnKind, pass_gen: u64) {
        if let Some(stamp) = self.active.get_mut(&(entity, kind)) {
            *stamp = pass_gen;
        }
    }

    /// Clear the latch for `(entity, kind)` after validation succeeds or the entity is removed.
    pub(crate) fn clear(&mut self, entity: Entity, kind: WarnKind) {
        self.active.remove(&(entity, kind));
    }

    /// Drop any sync-owned warning latches that were not refreshed in generation `pass_gen`.
    pub(crate) fn prune(&mut self, pass_gen: u64) {
        if !self.active.is_empty() {
            self.active.retain(|(_, kind), last_gen| *kind == WarnKind::WritebackPose || *last_gen == pass_gen);
        }
    }

    /// Update the world-level `Parent` cycle warning latch (re-arms once cycles are resolved).
    pub(crate) fn set_parent_cycle(&mut self, has_cycle: bool) {
        if has_cycle {
            if !self.parent_cycle {
                self.parent_cycle = true;
                global_warn("Physics3D detected a Parent cycle; broke it deterministically by treating one entity as a root");
            }
        } else {
            self.parent_cycle = false;
        }
    }

    #[cfg(test)]
    pub(crate) fn active_len(&self) -> usize {
        self.active.len()
    }
}

//! Per-entity and world-level warning latch table so invalid inputs log once per entity and
//! kind of problem, and re-arm only after becoming valid in between (or after removal).

use std::collections::HashSet;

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
}

/// Latched "already warned" flags so repeated ticks with unchanged invalid inputs stay quiet.
#[derive(Clone, Debug, Default)]
pub(crate) struct PhysicsWarnings {
    pub(crate) parent_cycle: bool,
    active: HashSet<(Entity, WarnKind)>,
}

impl PhysicsWarnings {
    /// Emit `msg` if `(entity, kind)` is not currently latched, then latch it.
    pub(crate) fn warn_once(&mut self, entity: Entity, kind: WarnKind, msg: &str) {
        if self.active.insert((entity, kind)) {
            global_warn(msg);
        }
    }

    /// Clear the latch for `(entity, kind)` after validation succeeds so a future failure warns again.
    pub(crate) fn clear(&mut self, entity: Entity, kind: WarnKind) {
        self.active.remove(&(entity, kind));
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

    /// Clear warnings owned by a removed/despawned rigid body component.
    pub(crate) fn clear_body(&mut self, entity: Entity, keep_transform: bool) {
        self.active.remove(&(entity, WarnKind::Body));
        self.active.remove(&(entity, WarnKind::BodyPose));
        self.active.remove(&(entity, WarnKind::WritebackPose));
        if !keep_transform {
            self.active.remove(&(entity, WarnKind::Transform));
        }
    }

    /// Clear warnings owned by a removed/despawned collider component.
    pub(crate) fn clear_collider(&mut self, entity: Entity, keep_transform: bool) {
        self.active.remove(&(entity, WarnKind::Collider));
        self.active.remove(&(entity, WarnKind::ColliderShape));
        self.active.remove(&(entity, WarnKind::ColliderPose));
        if !keep_transform {
            self.active.remove(&(entity, WarnKind::Transform));
        }
    }
}

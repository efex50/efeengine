//! Targeted, single-pass `Parent` hierarchy resolution for physics entities only.
//!
//! Never scans unrelated `Transform3D` entities in the world. Cycle breaking matches
//! `efeengine_core`'s `propagate_transforms` exactly: nodes are sorted by `entity.id()`, and a
//! cycle is broken by clearing the parent of the node the walk meets first.
//!
//! Buffers are kept on [`LocalHierarchy`] and reused across sync passes so warm passes allocate
//! nothing.

use std::collections::HashMap;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Affine3A;
use efeengine_core::prelude::{Parent, Transform3D};

use crate::convert::transform_to_local_affine;
use crate::error::Physics3DError;

/// Resolved local transform data for one node in a targeted hierarchy slice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeLocal {
    pub(crate) local: Affine3A,
    pub(crate) parent: Option<Entity>,
    pub(crate) has_transform: bool,
}

/// Reusable memo of local and world transforms for parented physics entities and their ancestors.
#[derive(Default)]
pub(crate) struct LocalHierarchy {
    nodes: HashMap<Entity, NodeLocal>,
    world: HashMap<Entity, Affine3A>,
    effective_parent: HashMap<Entity, Option<Entity>>,
    invalid: HashMap<Entity, Physics3DError>,
    topo_order: Vec<Entity>,
    stack: Vec<Entity>,
    valid_entities: Vec<Entity>,
    parent_idx: Vec<Option<usize>>,
    state: Vec<u8>,
    walk_stack: Vec<usize>,
    world_affines: Vec<Affine3A>,
    pub(crate) parent_cycle: bool,
}

impl LocalHierarchy {
    /// Clear all cached maps and vectors while retaining their heap capacity.
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.world.clear();
        self.effective_parent.clear();
        self.invalid.clear();
        self.topo_order.clear();
        self.stack.clear();
        self.valid_entities.clear();
        self.parent_idx.clear();
        self.state.clear();
        self.walk_stack.clear();
        self.world_affines.clear();
        self.parent_cycle = false;
    }

    /// Resolve world transforms for `seeds` and all their reachable ancestors with `Transform3D`.
    ///
    /// Entities without a valid `Transform3D` are excluded from `world` (treating children of
    /// missing or invalid parents as roots, matching `core`'s `propagate_transforms`).
    pub(crate) fn resolve(&mut self, world: &World, seeds: impl IntoIterator<Item = Entity>) {
        self.clear();
        self.stack.extend(seeds);

        while let Some(e) = self.stack.pop() {
            if self.nodes.contains_key(&e) || self.invalid.contains_key(&e) {
                continue;
            }
            let parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
            let (local, has_transform) = match world.get::<&Transform3D>(e) {
                Ok(t) => match transform_to_local_affine(&t) {
                    Ok((l, _)) => (l, true),
                    Err(err) => {
                        self.invalid.insert(e, err);
                        continue;
                    }
                },
                Err(_) => (Affine3A::IDENTITY, false),
            };
            self.nodes.insert(e, NodeLocal { local, parent, has_transform });
            if has_transform && let Some(p) = parent {
                self.stack.push(p);
            }
        }

        // Only entities with valid `Transform3D` participate in propagation and cycle breaking.
        self.valid_entities.extend(self.nodes.iter().filter(|(_, n)| n.has_transform).map(|(&e, _)| e));
        self.valid_entities.sort_by_key(|e| e.id());
        let n = self.valid_entities.len();

        let valid = &self.valid_entities;
        let index = |e: Entity| valid.binary_search_by_key(&e.id(), |x| x.id()).ok().filter(|&i| valid[i] == e);
        self.parent_idx.extend(valid.iter().map(|e| self.nodes.get(e).and_then(|d| d.parent).and_then(index)));

        // Exact copy of `crates/core/src/engine/transform/hierarchy.rs::walk` so cycle breaking
        // produces the exact same roots as `GlobalTransform3D`.
        self.state.resize(n, 0); // 0 = new, 1 = on current walk, 2 = done
        self.world_affines.resize(n, Affine3A::IDENTITY);

        for start in 0..n {
            if self.state[start] == 2 {
                continue;
            }
            self.walk_stack.clear();
            let mut cur = Some(start);
            while let Some(i) = cur {
                match self.state[i] {
                    2 => break,
                    1 => {
                        self.parent_idx[i] = None;
                        self.parent_cycle = true;
                        if let Some(pos) = self.walk_stack.iter().position(|&x| x == i) {
                            self.walk_stack.remove(pos);
                            self.walk_stack.push(i);
                        }
                        break;
                    }
                    _ => {
                        self.state[i] = 1;
                        self.walk_stack.push(i);
                        cur = self.parent_idx[i];
                    }
                }
            }
            while let Some(i) = self.walk_stack.pop() {
                let local = self.nodes[&self.valid_entities[i]].local;
                self.world_affines[i] = match self.parent_idx[i] {
                    Some(p) => self.world_affines[p] * local,
                    None => local,
                };
                self.topo_order.push(self.valid_entities[i]);
                self.state[i] = 2;
            }
        }

        for (i, &e) in self.valid_entities.iter().enumerate() {
            self.world.insert(e, self.world_affines[i]);
            self.effective_parent.insert(e, self.parent_idx[i].map(|p| self.valid_entities[p]));
        }
    }

    pub(crate) fn topo_order(&self) -> &[Entity] {
        &self.topo_order
    }

    pub(crate) fn is_invalid(&self, entity: Entity) -> bool {
        self.invalid.contains_key(&entity)
    }

    pub(crate) fn world_affine(&self, entity: Entity) -> Affine3A {
        self.world.get(&entity).copied().unwrap_or(Affine3A::IDENTITY)
    }

    pub(crate) fn set_world_affine(&mut self, entity: Entity, affine: Affine3A) {
        self.world.insert(entity, affine);
    }

    pub(crate) fn local_affine(&self, entity: Entity) -> Affine3A {
        self.nodes.get(&entity).map_or(Affine3A::IDENTITY, |n| n.local)
    }

    pub(crate) fn effective_parent(&self, entity: Entity) -> Option<Entity> {
        self.effective_parent.get(&entity).copied().flatten()
    }

    pub(crate) fn parent_world(&self, entity: Entity) -> Option<Affine3A> {
        let p = self.effective_parent(entity)?;
        self.world.get(&p).copied()
    }

    /// Walk up the acyclic effective `Parent` chain for the nearest ancestor (or self) carrying a
    /// synced rigid body.
    pub(crate) fn find_owning_body(&self, entity: Entity, has_body: impl Fn(Entity) -> bool) -> Option<Entity> {
        let mut cur = entity;
        // `effective_parent` is guaranteed acyclic after cycle breaking; bound steps defensively.
        for _ in 0..=self.world.len() {
            if has_body(cur) {
                return Some(cur);
            }
            cur = self.effective_parent(cur)?;
        }
        None
    }

    /// Compose local affines strictly below `ancestor` down to `entity`:
    /// `local(child_of_ancestor) * ... * local(entity)`.
    ///
    /// Using this chain (left-multiplied by `body_scale`) keeps compound child poses invariant to
    /// the owning body's simulated position and rotation, avoiding floating-point roundtrip drift.
    pub(crate) fn relative_affine_to_ancestor(&self, entity: Entity, ancestor: Entity) -> Affine3A {
        let mut rel = Affine3A::IDENTITY;
        let mut cur = entity;
        for _ in 0..=self.world.len() {
            if cur == ancestor {
                break;
            }
            rel = self.local_affine(cur) * rel;
            cur = match self.effective_parent(cur) {
                Some(p) => p,
                None => break,
            };
        }
        rel
    }

    /// Populate `out` with invalid entities sorted deterministically by `entity.id()`.
    pub(crate) fn fill_invalid_entries(&self, out: &mut Vec<(Entity, String)>) {
        out.clear();
        if self.invalid.is_empty() {
            return;
        }
        out.extend(self.invalid.iter().map(|(&e, err)| (e, err.to_string())));
        out.sort_by_key(|(e, _)| e.id());
    }
}

//! Targeted, lazy `Parent` hierarchy resolution for physics entities only.
//!
//! Never scans unrelated `Transform3D` entities in the world. Cycle breaking matches
//! `efeengine_core`'s `propagate_transforms` exactly: nodes are sorted by `entity.id()`, and a
//! cycle is broken by clearing the parent of the node the walk meets first.

use std::collections::{HashMap, HashSet};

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

/// Resolved local and world transforms for a subset of entities and their ancestors.
pub(crate) struct LocalHierarchy {
    nodes: HashMap<Entity, NodeLocal>,
    world: HashMap<Entity, Affine3A>,
    effective_parent: HashMap<Entity, Option<Entity>>,
    invalid: HashMap<Entity, Physics3DError>,
    topo_order: Vec<Entity>,
    pub(crate) parent_cycle: bool,
}

impl LocalHierarchy {
    /// Resolve world transforms for `seeds` and all their reachable ancestors with `Transform3D`.
    ///
    /// Entities without a valid `Transform3D` are excluded from `world` (treating children of
    /// missing or invalid parents as roots, matching `core`'s `propagate_transforms`).
    pub(crate) fn resolve(world: &World, seeds: impl IntoIterator<Item = Entity>) -> Self {
        let mut nodes: HashMap<Entity, NodeLocal> = HashMap::new();
        let mut invalid: HashMap<Entity, Physics3DError> = HashMap::new();
        let mut stack: Vec<Entity> = seeds.into_iter().collect();

        while let Some(e) = stack.pop() {
            if nodes.contains_key(&e) || invalid.contains_key(&e) {
                continue;
            }
            let parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
            let (local, has_transform) = match world.get::<&Transform3D>(e) {
                Ok(t) => match transform_to_local_affine(&t) {
                    Ok((l, _)) => (l, true),
                    Err(err) => {
                        invalid.insert(e, err);
                        // Still walk upward only if we need to detect cycles? No, invalid nodes
                        // are not valid hierarchy parents in physics3d.
                        continue;
                    }
                },
                Err(_) => (Affine3A::IDENTITY, false),
            };
            nodes.insert(e, NodeLocal { local, parent, has_transform });
            if has_transform && let Some(p) = parent {
                stack.push(p);
            }
        }

        // Only entities with valid `Transform3D` participate in propagation and cycle breaking.
        let mut valid_entities: Vec<Entity> = nodes.iter().filter(|(_, n)| n.has_transform).map(|(&e, _)| e).collect();
        valid_entities.sort_by_key(|e| e.id());
        let n = valid_entities.len();
        let index = |e: Entity| valid_entities.binary_search_by_key(&e.id(), |x| x.id()).ok().filter(|&i| valid_entities[i] == e);

        let mut parent_idx: Vec<Option<usize>> =
            valid_entities.iter().map(|e| nodes.get(e).and_then(|d| d.parent).and_then(index)).collect();

        // Exact copy of `crates/core/src/engine/transform/hierarchy.rs::walk` so cycle breaking
        // produces the exact same roots as `GlobalTransform3D`.
        let mut state = vec![0u8; n]; // 0 = new, 1 = on current walk, 2 = done
        let mut topo_order = Vec::with_capacity(n);
        let mut walk_stack: Vec<usize> = Vec::new();
        let mut parent_cycle = false;
        let mut world_affines = vec![Affine3A::IDENTITY; n];

        for start in 0..n {
            if state[start] == 2 {
                continue;
            }
            walk_stack.clear();
            let mut cur = Some(start);
            while let Some(i) = cur {
                match state[i] {
                    2 => break,
                    1 => {
                        parent_idx[i] = None;
                        parent_cycle = true;
                        if let Some(pos) = walk_stack.iter().position(|&x| x == i) {
                            walk_stack.remove(pos);
                            walk_stack.push(i);
                        }
                        break;
                    }
                    _ => {
                        state[i] = 1;
                        walk_stack.push(i);
                        cur = parent_idx[i];
                    }
                }
            }
            while let Some(i) = walk_stack.pop() {
                world_affines[i] = match parent_idx[i] {
                    Some(p) => world_affines[p] * nodes[&valid_entities[i]].local,
                    None => nodes[&valid_entities[i]].local,
                };
                topo_order.push(valid_entities[i]);
                state[i] = 2;
            }
        }

        let mut world_map = HashMap::with_capacity(n);
        let mut effective_parent = HashMap::with_capacity(n);
        for (i, &e) in valid_entities.iter().enumerate() {
            world_map.insert(e, world_affines[i]);
            effective_parent.insert(e, parent_idx[i].map(|p| valid_entities[p]));
        }

        Self { nodes, world: world_map, effective_parent, invalid, topo_order, parent_cycle }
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

    /// Walk up the effective `Parent` chain for the nearest ancestor (or self) carrying a synced
    /// rigid body. Returns that body entity if found.
    pub(crate) fn find_owning_body(&self, entity: Entity, has_body: impl Fn(Entity) -> bool) -> Option<Entity> {
        let mut cur = entity;
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            if has_body(cur) {
                return Some(cur);
            }
            cur = self.effective_parent(cur)?;
        }
        None
    }

    /// Return invalid entities sorted deterministically by `entity.id()`.
    pub(crate) fn invalid_entries(&self) -> Vec<(Entity, String)> {
        let mut out: Vec<(Entity, String)> = self.invalid.iter().map(|(&e, err)| (e, err.to_string())).collect();
        out.sort_by_key(|(e, _)| e.id());
        out
    }
}

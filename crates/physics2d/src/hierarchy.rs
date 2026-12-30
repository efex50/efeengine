//! Targeted, single-pass `Parent` hierarchy resolution for 2D physics entities only.
//!
//! Never scans unrelated `Transform` entities in the world. Cycle breaking matches
//! `efeengine_core`'s `propagate_transforms` exactly: nodes are sorted by `entity.id()`, and a
//! cycle is broken by clearing the parent of the node the walk meets first.
//!
//! Buffers are kept on [`LocalHierarchy`] and reused across sync passes so warm passes allocate
//! nothing.

use std::collections::HashMap;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Affine2;
use efeengine_core::prelude::{Parent, Transform};

use crate::convert::transform_to_local_affine;
use crate::error::Physics2DError;

/// Resolved local transform data for one node in a targeted hierarchy slice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeLocal {
    pub(crate) local: Affine2,
    pub(crate) parent: Option<Entity>,
    pub(crate) has_transform: bool,
}

/// Reusable memo of local and world transforms for parented physics entities and their ancestors.
#[derive(Default)]
pub(crate) struct LocalHierarchy {
    nodes: HashMap<Entity, NodeLocal>,
    world: HashMap<Entity, Affine2>,
    effective_parent: HashMap<Entity, Option<Entity>>,
    invalid: HashMap<Entity, Physics2DError>,
    topo_order: Vec<Entity>,
    stack: Vec<Entity>,
    valid_entities: Vec<Entity>,
    parent_idx: Vec<Option<usize>>,
    state: Vec<u8>,
    walk_stack: Vec<usize>,
    world_affines: Vec<Affine2>,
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

    /// Resolve world transforms for `seeds` and all their reachable ancestors with `Transform`.
    pub(crate) fn resolve(&mut self, world: &World, seeds: impl IntoIterator<Item = Entity>) {
        self.clear();
        self.stack.extend(seeds);

        while let Some(e) = self.stack.pop() {
            if self.nodes.contains_key(&e) || self.invalid.contains_key(&e) {
                continue;
            }
            let parent = world.get::<&Parent>(e).ok().and_then(|p| p.entity());
            let (local, has_transform) = match world.get::<&Transform>(e) {
                Ok(t) => match transform_to_local_affine(&t) {
                    Ok((l, _)) => (l, true),
                    Err(err) => {
                        self.invalid.insert(e, err);
                        continue;
                    }
                },
                Err(_) => (Affine2::IDENTITY, false),
            };
            self.nodes.insert(e, NodeLocal { local, parent, has_transform });
            if has_transform && let Some(p) = parent {
                self.stack.push(p);
            }
        }

        self.valid_entities.extend(self.nodes.iter().filter(|(_, n)| n.has_transform).map(|(&e, _)| e));
        self.valid_entities.sort_by_key(|e| e.id());
        let n = self.valid_entities.len();

        let valid = &self.valid_entities;
        let index = |e: Entity| valid.binary_search_by_key(&e.id(), |x| x.id()).ok().filter(|&i| valid[i] == e);
        self.parent_idx.extend(valid.iter().map(|e| self.nodes.get(e).and_then(|d| d.parent).and_then(index)));

        self.state.resize(n, 0);
        self.world_affines.resize(n, Affine2::IDENTITY);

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

    pub(crate) fn world_affine(&self, entity: Entity) -> Affine2 {
        self.world.get(&entity).copied().unwrap_or(Affine2::IDENTITY)
    }

    pub(crate) fn set_world_affine(&mut self, entity: Entity, affine: Affine2) {
        self.world.insert(entity, affine);
    }

    pub(crate) fn local_affine(&self, entity: Entity) -> Affine2 {
        self.nodes.get(&entity).map_or(Affine2::IDENTITY, |n| n.local)
    }

    pub(crate) fn effective_parent(&self, entity: Entity) -> Option<Entity> {
        self.effective_parent.get(&entity).copied().flatten()
    }

    pub(crate) fn parent_world(&self, entity: Entity) -> Option<Affine2> {
        let p = self.effective_parent(entity)?;
        self.world.get(&p).copied()
    }

    /// Walk up the acyclic effective `Parent` chain for the nearest ancestor (or self) carrying a
    /// synced rigid body.
    pub(crate) fn find_owning_body(&self, entity: Entity, has_body: impl Fn(Entity) -> bool) -> Option<Entity> {
        let mut cur = entity;
        for _ in 0..=self.world.len() {
            if has_body(cur) {
                return Some(cur);
            }
            cur = self.effective_parent(cur)?;
        }
        None
    }

    /// Compose local affines strictly below `ancestor` down to `entity`.
    pub(crate) fn relative_affine_to_ancestor(&self, entity: Entity, ancestor: Entity) -> Affine2 {
        let mut rel = Affine2::IDENTITY;
        let mut cur = entity;
        for _ in 0..=self.world.len() {
            if cur == ancestor {
                break;
            }
            rel = self.local_affine(cur) * rel;
            match self.effective_parent(cur) {
                Some(p) => cur = p,
                None => break,
            }
        }
        rel
    }

    /// Copy `(entity, error_message)` pairs for every invalid node encountered in `resolve`.
    pub(crate) fn fill_invalid_entries(&self, out: &mut Vec<(Entity, String)>) {
        out.clear();
        out.extend(self.invalid.iter().map(|(&e, err)| (e, err.to_string())));
        out.sort_by_key(|(e, _)| e.id());
    }
}

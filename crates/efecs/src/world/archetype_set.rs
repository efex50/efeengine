//! Archetype table, change-tracking registration, and cached insert transition metadata.

use core::any::TypeId;
use core::borrow::Borrow;
use core::hash::{BuildHasherDefault, Hasher};

use hashbrown::hash_map::{Entry, HashMap};

use crate::alloc::boxed::Box;
use crate::alloc::collections::BTreeSet;
use crate::alloc::{vec, vec::Vec};
use crate::archetype::{Archetype, ComponentId, TypeInfo};
use crate::tick::Tick;
use crate::DynamicBundle;

pub(crate) struct ArchetypeSet {
    /// Maps sorted component type sets to archetypes
    index: HashMap<Box<[ComponentId]>, u32>,
    /// Length must never exceed `u32::MAX`
    pub(crate) archetypes: Vec<Archetype>,
    /// Components whose columns carry change ticks, in every archetype
    pub(crate) tracked: BTreeSet<ComponentId>,
}

impl ArchetypeSet {
    pub(super) fn new() -> Self {
        // `flush` assumes archetype 0 always exists, representing entities with no components.
        Self {
            index: Some((Box::default(), 0)).into_iter().collect(),
            archetypes: vec![Archetype::new(Vec::new())],
            tracked: BTreeSet::new(),
        }
    }

    /// Find the archetype ID that has exactly `components`
    pub(crate) fn get<T: Borrow<[ComponentId]> + Into<Box<[ComponentId]>>>(
        &mut self,
        components: T,
        info: impl FnOnce() -> Vec<TypeInfo>,
    ) -> u32 {
        self.index.get(components.borrow()).copied().unwrap_or_else(|| self.insert(components.into(), info()))
    }

    fn insert(&mut self, components: Box<[ComponentId]>, info: Vec<TypeInfo>) -> u32 {
        let x = self.archetypes.len() as u32;
        if x == u32::MAX {
            panic!("too many archetypes");
        }
        let mut archetype = Archetype::new(info);
        Self::track_new(&self.tracked, &mut archetype, Tick::default());
        self.archetypes.push(archetype);
        let old = self.index.insert(components, x);
        debug_assert!(old.is_none(), "inserted duplicate archetype");
        x
    }

    /// Returns archetype ID and starting location index
    pub(super) fn insert_batch(&mut self, mut archetype: Archetype, now: Tick) -> (u32, u32) {
        let ids = archetype.types().iter().map(|info| info.id()).collect::<Box<_>>();

        match self.index.entry(ids) {
            Entry::Occupied(x) => {
                // Duplicate of existing archetype
                let existing = &mut self.archetypes[*x.get() as usize];
                let base = existing.len();
                unsafe {
                    existing.merge(archetype, now);
                }
                (*x.get(), base)
            }
            Entry::Vacant(x) => {
                // Brand new archetype
                let id = self.archetypes.len() as u32;
                if id == u32::MAX {
                    panic!("too many archetypes");
                }
                Self::track_new(&self.tracked, &mut archetype, now);
                self.archetypes.push(archetype);
                x.insert(id);
                (id, 0)
            }
        }
    }

    /// Give `archetype` tick arrays for every tracked component it has, stamping existing rows
    /// with `now`
    fn track_new(tracked: &BTreeSet<ComponentId>, archetype: &mut Archetype, now: Tick) {
        if tracked.is_empty() {
            return;
        }
        for id in archetype.type_ids().to_vec() {
            if tracked.contains(&id) {
                archetype.track_id(id, now);
            }
        }
    }

    pub(super) fn generation(&self) -> u32 {
        self.archetypes.len() as u32
    }

    pub(super) fn get_insert_target(&mut self, src: u32, components: &impl DynamicBundle) -> InsertTarget {
        // Assemble Vec<TypeInfo> for the final entity
        let arch = &mut self.archetypes[src as usize];
        let mut info = arch.types().to_vec();
        let mut replaced = Vec::new(); // Elements in both archetype.types() and components.type_info()
        let mut retained = Vec::new(); // Elements in archetype.types() but not components.type_info()

        // Because both `components.type_info()` and `arch.types()` are
        // ordered, we can identify elements in one but not the other efficiently with parallel
        // iteration.
        let mut src_ty = 0;
        for ty in components.type_info() {
            while src_ty < arch.types().len() && arch.types()[src_ty] <= ty {
                if arch.types()[src_ty] != ty {
                    retained.push(arch.types()[src_ty]);
                }
                src_ty += 1;
            }
            if arch.has_component(ty.id()) {
                replaced.push(ty);
            } else {
                info.push(ty);
            }
        }
        info.sort_unstable();
        retained.extend_from_slice(&arch.types()[src_ty..]);

        // Find the archetype it'll live in
        let elements = info.iter().map(|x| x.id()).collect::<Box<_>>();
        let index = self.get(elements, move || info);
        InsertTarget { replaced, retained, index }
    }
}

/// Metadata cached for inserting components into entities from this archetype
pub(super) struct InsertTarget {
    /// Components from the current archetype that are replaced by the insert
    pub(super) replaced: Vec<TypeInfo>,
    /// Components from the current archetype that are moved by the insert
    pub(super) retained: Vec<TypeInfo>,
    /// ID of the target archetype
    pub(super) index: u32,
}

pub(super) type IndexTypeIdMap<V> = HashMap<(u32, TypeId), V, BuildHasherDefault<IndexTypeIdHasher>>;

#[derive(Default)]
pub(super) struct IndexTypeIdHasher(u64);

impl Hasher for IndexTypeIdHasher {
    fn write_u32(&mut self, index: u32) {
        self.0 ^= u64::from(index);
    }

    fn write_u64(&mut self, type_id: u64) {
        self.0 ^= type_id;
    }

    fn write(&mut self, _bytes: &[u8]) {
        unreachable!()
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

//! Component identifiers, type metadata, and `TypeId` maps.

use crate::alloc::alloc::Layout;
use crate::alloc::boxed::Box;
use core::any::TypeId;
use core::hash::{BuildHasher, BuildHasherDefault, Hasher};

use hashbrown::HashMap;

/// A hasher optimized for hashing a single TypeId.
///
/// TypeId is already thoroughly hashed, so there's no reason to hash it again.
/// Just leave the bits unchanged.
#[derive(Default)]
pub struct TypeIdHasher {
    hash: u64,
}

impl Hasher for TypeIdHasher {
    fn write_u64(&mut self, n: u64) {
        // Only a single value can be hashed, so the old hash should be zero.
        debug_assert_eq!(self.hash, 0);
        self.hash = n;
    }

    // Tolerate TypeId being either u64 or u128.
    fn write_u128(&mut self, n: u128) {
        debug_assert_eq!(self.hash, 0);
        self.hash = n as u64;
    }

    fn write(&mut self, bytes: &[u8]) {
        debug_assert_eq!(self.hash, 0);

        // This will only be called if TypeId is neither u64 nor u128, which is not anticipated.
        // In that case we'll just fall back to using a different hash implementation.
        let mut hasher = foldhash::fast::FixedState::with_seed(0xb334867b740a29a5).build_hasher();
        hasher.write(bytes);
        self.hash = hasher.finish();
    }

    fn finish(&self) -> u64 {
        self.hash
    }
}

/// A HashMap with TypeId keys
///
/// Because TypeId is already a fully-hashed u64 (including data in the high seven bits,
/// which hashbrown needs), there is no need to hash it again. Instead, this uses the much
/// faster no-op hash.
pub type TypeIdMap<V> = HashMap<TypeId, V, BuildHasherDefault<TypeIdHasher>>;

pub(super) struct OrderedTypeIdMap<K, V>(Box<[(K, V)]>);

impl<K: Ord + Copy, V> OrderedTypeIdMap<K, V> {
    pub(super) fn new(iter: impl Iterator<Item = (K, V)>) -> Self {
        let mut vals = iter.collect::<Box<[_]>>();
        vals.sort_unstable_by_key(|(id, _)| *id);
        Self(vals)
    }

    fn search(&self, id: &K) -> Option<usize> {
        self.0.binary_search_by_key(id, |(id, _)| *id).ok()
    }

    pub(super) fn contains_key(&self, id: &K) -> bool {
        self.search(id).is_some()
    }

    pub(super) fn get(&self, id: &K) -> Option<&V> {
        self.search(id).map(move |idx| &self.0[idx].1)
    }
}

/// Identifies a kind of component: either a Rust type, or a runtime-registered dynamic component
///
/// Ordering is `Rust(_)` before `Dynamic(_)`, then by the contained id; it is only meaningful for
/// determinism, not for any semantic purpose.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComponentId {
    /// A component backed by a Rust type
    Rust(TypeId),
    /// A component whose layout was registered at runtime, see
    /// [`World::register_dynamic`](crate::World::register_dynamic)
    Dynamic(DynamicId),
}

impl ComponentId {
    /// The id of the Rust component type `T`
    pub fn of<T: 'static>() -> Self {
        ComponentId::Rust(TypeId::of::<T>())
    }
}

impl From<TypeId> for ComponentId {
    fn from(id: TypeId) -> Self {
        ComponentId::Rust(id)
    }
}

/// Identifies a dynamic component: the user's `id`, plus a generation that changes every time the
/// same `id` is registered again, so storage built for an old layout is never reused
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DynamicId {
    /// The id chosen by the user at registration
    pub id: u32,
    /// Bumped on every re-registration of `id`
    pub generation: u32,
}

/// Metadata required to store a component.
///
/// All told, this means a [`ComponentId`], to be able to dynamically name/check the component type; a
/// [`Layout`], so that we know how to allocate memory for this component type; and a drop function
/// which internally calls [`core::ptr::drop_in_place`] with the correct type parameter.
#[derive(Debug, Copy, Clone)]
pub struct TypeInfo {
    pub(super) id: ComponentId,
    pub(super) layout: Layout,
    pub(super) drop: unsafe fn(*mut u8),
    #[cfg(debug_assertions)]
    pub(super) type_name: &'static str,
}

impl TypeInfo {
    /// Construct a `TypeInfo` directly from the static type.
    pub fn of<T: 'static>() -> Self {
        unsafe fn drop_ptr<T>(x: *mut u8) {
            x.cast::<T>().drop_in_place()
        }

        Self {
            id: ComponentId::of::<T>(),
            layout: Layout::new::<T>(),
            drop: drop_ptr::<T>,
            #[cfg(debug_assertions)]
            type_name: core::any::type_name::<T>(),
        }
    }

    /// Construct a `TypeInfo` from its components. This is useful in the rare case that you have
    /// some kind of pointer to raw bytes/erased memory holding a component type, coming from a
    /// source unrelated to hecs, and you want to treat it as an insertable component by
    /// implementing the `DynamicBundle` API.
    pub fn from_parts(id: impl Into<ComponentId>, layout: Layout, drop: unsafe fn(*mut u8)) -> Self {
        Self {
            id: id.into(),
            layout,
            drop,
            #[cfg(debug_assertions)]
            type_name: "<unknown> (TypeInfo constructed from parts)",
        }
    }

    /// Construct a `TypeInfo` for a runtime-defined (dynamic) component of `size` bytes aligned to
    /// `align`.
    ///
    /// Dynamic components are plain bytes: dropping them is a no-op.
    pub(crate) fn dynamic(id: DynamicId, size: usize, align: usize) -> Self {
        unsafe fn drop_noop(_: *mut u8) {}

        Self {
            id: ComponentId::Dynamic(id),
            layout: Layout::from_size_align(size, align).expect("invalid dynamic component layout"),
            drop: drop_noop,
            #[cfg(debug_assertions)]
            type_name: "<dynamic component>",
        }
    }

    /// Access the [`ComponentId`] for this component type.
    pub fn id(&self) -> ComponentId {
        self.id
    }

    /// Access the `Layout` of this component type.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Directly call the destructor on a pointer to data of this component type.
    ///
    /// # Safety
    ///
    /// All of the caveats of [`core::ptr::drop_in_place`] apply, with the additional requirement
    /// that this method is being called on a pointer to an object of the correct component type.
    pub unsafe fn drop(&self, data: *mut u8) {
        (self.drop)(data)
    }

    /// Get the function pointer encoding the destructor for the component type this `TypeInfo`
    /// represents.
    pub fn drop_shim(&self) -> unsafe fn(*mut u8) {
        self.drop
    }
}

impl PartialOrd for TypeInfo {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TypeInfo {
    /// Order by alignment, descending. Ties broken with TypeId.
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.layout.align().cmp(&other.layout.align()).reverse().then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialEq for TypeInfo {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for TypeInfo {}

//! Opaque generational handles and stable mesh-local region/transition identifiers.

use std::fmt;

/// Initial generation assigned to newly allocated runtime handles (`0` is reserved as invalid).
pub const FIRST_GENERATION: u32 = 1;

macro_rules! define_generational_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name {
            slot: u32,
            generation: u32,
        }

        impl $name {
            /// Construct a handle from a slot index and a non-zero generation.
            ///
            /// Returns `None` if `generation == 0`.
            pub const fn from_parts(slot: u32, generation: u32) -> Option<Self> {
                if generation == 0 {
                    None
                } else {
                    Some(Self { slot, generation })
                }
            }

            /// Slot index inside the owning table.
            pub const fn slot(self) -> u32 {
                self.slot
            }

            /// Generation number guarding against stale-handle reuse.
            pub const fn generation(self) -> u32 {
                self.generation
            }

            /// Advance to the next generation without wrapping.
            ///
            /// Returns `None` when the generation reaches `u32::MAX`, meaning the slot must be retired.
            pub const fn next_generation(self) -> Option<Self> {
                match self.generation.checked_add(1) {
                    Some(next) => Some(Self { slot: self.slot, generation: next }),
                    None => None,
                }
            }

            /// A sentinel handle with zero generation used for detached low-level queries.
            pub const INVALID: Self = Self { slot: u32::MAX, generation: 0 };

            /// Returns `true` when this handle has a valid non-zero generation.
            pub const fn is_valid(self) -> bool {
                self.generation != 0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({}:g{})", stringify!($name), self.slot, self.generation)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}:{}", self.slot, self.generation)
            }
        }
    };
}

define_generational_id!(
    /// Opaque generational handle referencing a loaded navigation map.
    MapId
);
define_generational_id!(
    /// Opaque generational handle referencing an in-flight or retained query request.
    RequestId
);
define_generational_id!(
    /// Opaque generational handle referencing an asynchronous bake or load job.
    BakeId
);
define_generational_id!(
    /// Opaque generational handle referencing a dynamic obstacle.
    ObstacleId
);
define_generational_id!(
    /// Opaque generational handle referencing a registered query filter.
    FilterId
);

/// Stable index of a region inside a single [`NavMesh`](crate::NavMesh).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RegionId(pub u32);

/// Stable index of a directed transition inside a single [`NavMesh`](crate::NavMesh).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransitionId(pub u32);

/// Reference to a region qualified by map handle, tile index and tile revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegionRef {
    /// Owning map handle (`MapId::INVALID` for standalone low-level mesh queries).
    pub map: MapId,
    /// Tile index within the map (`0` for single-tile authored graphs).
    pub tile: u32,
    /// Revision of the tile when this reference was produced.
    pub tile_revision: u32,
    /// Region index inside the map/tile.
    pub region: u32,
}

impl RegionRef {
    /// Build a reference for a standalone mesh without a runtime map handle.
    pub const fn local(region: u32) -> Self {
        Self { map: MapId::INVALID, tile: 0, tile_revision: 0, region }
    }

    /// Build a reference scoped to a specific map, tile and revision.
    pub const fn new(map: MapId, tile: u32, tile_revision: u32, region: u32) -> Self {
        Self { map, tile, tile_revision, region }
    }
}

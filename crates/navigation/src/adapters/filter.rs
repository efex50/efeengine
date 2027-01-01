use efeengine_core::hecs::Entity;

/// Game metadata for a selected source. Supply a stable ID when the game names a source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceSelection {
    /// Navigation area in `0..32`.
    pub area: u8,
    /// Explicit stable ID. With `None`, the adapter derives an ID from geometry.
    pub stable_id: Option<u64>,
    /// Fail extraction if this source is missing, disabled or invalid.
    pub required: bool,
}

/// Optional decision for each candidate entity. Raw colliders without an entity receive `None`.
pub type SourcePredicate<'a> = dyn Fn(Option<Entity>) -> Option<SourceSelection> + 'a;

/// Selects physics colliders using mutual collision groups, body state and game metadata.
#[derive(Clone, Copy)]
pub struct SourceFilter<'a> {
    /// Agent membership bits.
    pub memberships: u32,
    /// Collider membership bits the agent accepts.
    pub mask: u32,
    /// Include sensors.
    pub include_sensors: bool,
    /// Include dynamic bodies at the captured pose.
    pub include_dynamic: bool,
    /// Include kinematic bodies at the captured pose.
    pub include_kinematic: bool,
    /// Include colliders with one-way contacts.
    pub include_one_way: bool,
    /// Include disabled colliders if they are optional.
    pub include_disabled: bool,
    /// Entities that must resolve to valid, enabled sources, including absent entities.
    pub required: &'a [Entity],
    /// Return `None` to exclude a candidate, or assign its area and ID.
    pub select: Option<&'a SourcePredicate<'a>>,
}

impl Default for SourceFilter<'_> {
    fn default() -> Self {
        Self {
            memberships: u32::MAX,
            mask: u32::MAX,
            include_sensors: false,
            include_dynamic: false,
            include_kinematic: false,
            include_one_way: false,
            include_disabled: false,
            required: &[],
            select: None,
        }
    }
}

#[cfg(any(feature = "physics2d", feature = "physics3d"))]
impl SourceFilter<'_> {
    pub(super) fn selection(self, entity: Option<Entity>, required: bool) -> Option<SourceSelection> {
        let mut selection = self.select.map_or(Some(SourceSelection::default()), |select| select(entity));
        if required {
            selection.get_or_insert_default().required = true;
        }
        selection
    }
}

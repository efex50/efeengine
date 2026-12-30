//! What the renderer draws, written by the game: the only thing the two share.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::map::MapData;

/// [`ProvinceLook::occupier`] of a province that nobody occupies.
pub const NO_COUNTRY: u16 = u16::MAX;

/// How one province looks. Countries are indices into [`MapData::countries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvinceLook {
    /// Fills the province and decides where country borders are.
    pub owner: u16,
    /// Drawn as stripes over the owner's colour: conquered, but not (yet) annexed.
    pub occupier: u16,
    pub hovered: bool,
    pub selected: bool,
}

/// The map and the current look of its provinces.
#[derive(Debug)]
pub struct MapView {
    pub map: Arc<MapData>,
    looks: Vec<ProvinceLook>,
    revision: u64,
}

impl MapView {
    pub fn new(map: Arc<MapData>) -> Self {
        let look = |owner| ProvinceLook { owner, occupier: NO_COUNTRY, hovered: false, selected: false };
        Self { looks: map.provinces.iter().map(|p| look(p.country)).collect(), map, revision: 1 }
    }

    /// One per province.
    pub fn looks(&self) -> &[ProvinceLook] {
        &self.looks
    }

    /// Grows with every change of a look: upload the looks again when it differs from the last one.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set(&mut self, province: u16, look: ProvinceLook) {
        let old = &mut self.looks[province as usize];
        if *old != look {
            *old = look;
            self.revision += 1;
        }
    }
}

/// Resource, and the renderer's handle to the same data. Do not hold the lock across a frame.
#[derive(Debug, Clone)]
pub struct SharedMapView(Arc<Mutex<MapView>>);

impl SharedMapView {
    pub fn new(view: MapView) -> Self {
        Self(Arc::new(Mutex::new(view)))
    }

    pub fn lock(&self) -> MutexGuard<'_, MapView> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Deferred handle shared between the async map loader and [`MapRenderer`](crate::render::MapRenderer).
/// Starts empty while the map downloads and is populated once the bytes have been decoded.
#[derive(Debug, Clone, Default)]
pub struct MapSlot(Arc<Mutex<Option<SharedMapView>>>);

impl MapSlot {
    /// Creates an empty slot waiting for a map to finish loading.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates a slot already holding `view`.
    pub fn filled(view: SharedMapView) -> Self {
        Self(Arc::new(Mutex::new(Some(view))))
    }

    /// Replaces the current map view.
    pub fn set(&self, view: SharedMapView) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(view);
    }

    /// Clears the current map view (for example while returning to the map selector).
    pub fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Returns a clone of the current [`SharedMapView`], if one is loaded.
    pub fn get(&self) -> Option<SharedMapView> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

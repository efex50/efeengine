//! Immutable dynamic overlay attached to a [`NavSnapshot`](crate::NavSnapshot).
//!
//! Stores precomputed bitsets and optional Q8 cost multipliers for blocked regions, blocked or
//! switched transitions, and cost-multiplier obstacles. When no obstacles or link switches are
//! active on a map, [`NavSnapshot`](crate::NavSnapshot) stores `None` so searches incur zero
//! overhead and produce identical work counts and hashes.

use crate::error::NavError;
use crate::graph::region::Transition;

/// Immutable per-region and per-transition dynamic overlay shared via `Arc` across searches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NavOverlay {
    /// Bitset of regions blocked by at least one [`ObstacleEffect::Block`](crate::ObstacleEffect::Block).
    /// Empty when no regions are blocked.
    pub(crate) blocked_regions: Box<[u64]>,
    /// Bitset of transitions blocked by at least one blocking obstacle.
    /// Empty when no transitions are obstacle-blocked.
    pub(crate) blocked_transitions: Box<[u64]>,
    /// Bitset of transitions whose `link_id` has an explicit runtime switch override.
    /// Empty when no link switches are active.
    pub(crate) switched_transitions: Box<[u64]>,
    /// Target enabled bit for transitions marked in `switched_transitions`.
    /// Empty when no link switches are active.
    pub(crate) switched_enabled: Box<[u64]>,
    /// Per-region Q8 cost multiplier (`>= 256`, where `256 = 1.0`).
    /// Empty when no cost obstacles affect regions.
    pub(crate) region_cost_q8: Box<[u16]>,
    /// Per-transition Q8 cost multiplier (`>= 256`, where `256 = 1.0`).
    /// Empty when no cost obstacles affect transitions.
    pub(crate) transition_cost_q8: Box<[u16]>,
}

#[inline]
fn bit_get(bits: &[u64], idx: usize) -> bool {
    let word = idx >> 6;
    word < bits.len() && (bits[word] & (1u64 << (idx & 63))) != 0
}

impl NavOverlay {
    /// Construct an overlay directly from precomputed bitsets and cost tables.
    pub(crate) fn from_parts(
        blocked_regions: Box<[u64]>,
        blocked_transitions: Box<[u64]>,
        switched_transitions: Box<[u64]>,
        switched_enabled: Box<[u64]>,
        region_cost_q8: Box<[u16]>,
        transition_cost_q8: Box<[u16]>,
    ) -> Self {
        Self { blocked_regions, blocked_transitions, switched_transitions, switched_enabled, region_cost_q8, transition_cost_q8 }
    }

    /// Returns `true` when this overlay contains no blocks, switches or cost overrides.
    pub fn is_empty(&self) -> bool {
        self.blocked_regions.is_empty()
            && self.blocked_transitions.is_empty()
            && self.switched_transitions.is_empty()
            && self.region_cost_q8.is_empty()
            && self.transition_cost_q8.is_empty()
    }

    /// Returns `true` when `region` is blocked by a dynamic obstacle.
    #[inline]
    pub fn is_region_blocked(&self, region: u32) -> bool {
        !self.blocked_regions.is_empty() && bit_get(&self.blocked_regions, region as usize)
    }

    /// Returns `true` when `transition` is blocked by a dynamic obstacle.
    #[inline]
    pub fn is_transition_blocked(&self, transition: u32) -> bool {
        !self.blocked_transitions.is_empty() && bit_get(&self.blocked_transitions, transition as usize)
    }

    /// Returns `true` when `transition` is enabled after applying link switches and obstacle blocks.
    #[inline]
    pub fn is_transition_enabled(&self, transition: &Transition) -> bool {
        let idx = transition.id as usize;
        if !self.blocked_transitions.is_empty() && bit_get(&self.blocked_transitions, idx) {
            return false;
        }
        if !self.switched_transitions.is_empty() && bit_get(&self.switched_transitions, idx) {
            return bit_get(&self.switched_enabled, idx);
        }
        transition.enabled
    }

    /// Q8 cost multiplier (`>= 256`, `256 = 1.0`) imposed on `region` by dynamic obstacles.
    #[inline]
    pub fn region_cost_q8(&self, region: u32) -> u16 {
        self.region_cost_q8.get(region as usize).copied().unwrap_or(256)
    }

    /// Q8 cost multiplier (`>= 256`, `256 = 1.0`) imposed on `transition` by dynamic obstacles.
    #[inline]
    pub fn transition_cost_q8(&self, transition: u32) -> u16 {
        self.transition_cost_q8.get(transition as usize).copied().unwrap_or(256)
    }
}

/// Combine a filter's area cost multiplier with a dynamic region multiplier (`>= 256`),
/// rounding upward so the result is never below `area_cost_q8` (preserving A* admissibility).
#[inline]
pub fn effective_area_cost_q8(area_cost_q8: u64, overlay_cost_q8: u16) -> Result<u64, NavError> {
    if overlay_cost_q8 <= 256 {
        return Ok(area_cost_q8);
    }
    let prod = (area_cost_q8 as u128).checked_mul(u128::from(overlay_cost_q8)).ok_or(NavError::Limit)?;
    let rounded = prod.div_ceil(256);
    u64::try_from(rounded).map_err(|_| NavError::Limit)
}

/// Scale a transition's explicit `traversal_cost` by a dynamic multiplier (`>= 256`),
/// rounding upward so admissibility is preserved.
#[inline]
pub fn effective_transition_cost(base_cost: u64, overlay_cost_q8: u16) -> Result<u64, NavError> {
    if base_cost == 0 || overlay_cost_q8 <= 256 {
        return Ok(base_cost);
    }
    let prod = (base_cost as u128).checked_mul(u128::from(overlay_cost_q8)).ok_or(NavError::Limit)?;
    let rounded = prod.div_ceil(256);
    u64::try_from(rounded).map_err(|_| NavError::Limit)
}

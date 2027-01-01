//! Query filters controlling allowed areas, capability requirements and area traversal multipliers.

use crate::error::NavError;
use crate::graph::overlay::NavOverlay;
use crate::graph::region::{Transition, TransitionKind};
use crate::units::MAX_AREAS;

/// Q8 fixed-point multiplier representing traversal cost `1.0` (`256 = 1.0`, `512 = 2.0`).
pub const AREA_COST_ONE_Q8: u16 = 256;

/// Per-query area mask, capability requirements, cost weights and link cap.
///
/// Games assign their own meanings to area IDs `0..32` and capability bits. Suggested defaults:
/// `0` ordinary ground, `1` mud, `2` water, `3` hazard, `4` crouch-only, `5` restricted, `6..32`
/// game-defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavFilter {
    /// Bitmask of permitted area IDs (`bit a` enables area `a`).
    pub allowed_areas: u32,
    /// Bitmask of capabilities possessed by the querying agent.
    pub capabilities: u32,
    /// Positive Q8 cost multiplier per area (`256` represents `1.0`).
    ///
    /// A permitted area must have a non-zero multiplier; use `allowed_areas` to exclude an area.
    pub area_cost_q8: [u16; MAX_AREAS],
    /// Maximum allowed `traversal_cost` for explicit off-mesh links.
    pub max_link_cost: u64,
}

impl Default for NavFilter {
    fn default() -> Self {
        Self::all()
    }
}

impl NavFilter {
    /// Permit all 32 areas at cost `1.0`, all capabilities, and any link cost.
    pub const fn all() -> Self {
        Self { allowed_areas: u32::MAX, capabilities: u32::MAX, area_cost_q8: [AREA_COST_ONE_Q8; MAX_AREAS], max_link_cost: u64::MAX }
    }

    /// Permit all 32 areas at cost `1.0`, no link capabilities, and `max_link_cost = 0`.
    pub const fn walkable_only() -> Self {
        Self { allowed_areas: u32::MAX, capabilities: 0, area_cost_q8: [AREA_COST_ONE_Q8; MAX_AREAS], max_link_cost: 0 }
    }

    /// Validate that every permitted area has a strictly positive cost multiplier.
    pub fn validate(&self) -> Result<(), NavError> {
        for area in 0..MAX_AREAS {
            if (self.allowed_areas & (1u32 << area)) != 0 && self.area_cost_q8[area] == 0 {
                return Err(NavError::InvalidArgument);
            }
        }
        Ok(())
    }

    /// Returns `true` when `area` is in `0..32` and permitted by `allowed_areas`.
    pub const fn allows_area(&self, area: u8) -> bool {
        (area as usize) < MAX_AREAS && (self.allowed_areas & (1u32 << area)) != 0
    }

    /// Returns `true` when `transition` and its destination area are allowed by this filter.
    pub const fn allows_transition(&self, transition: &Transition, to_area: u8) -> bool {
        if !transition.enabled {
            return false;
        }
        if !self.allows_area(transition.area) || !self.allows_area(to_area) {
            return false;
        }
        if (self.capabilities & transition.required_capabilities) != transition.required_capabilities {
            return false;
        }
        if matches!(transition.kind, TransitionKind::Link) && transition.traversal_cost > self.max_link_cost {
            return false;
        }
        true
    }

    /// Minimum positive area cost among areas that are both permitted and present in `present_mask`.
    pub fn min_allowed_area_cost(&self, present_mask: u32) -> Option<u16> {
        let mask = self.allowed_areas & present_mask;
        let mut min_w: Option<u16> = None;
        for area in 0..MAX_AREAS {
            if (mask & (1u32 << area)) != 0 {
                let w = self.area_cost_q8[area];
                min_w = Some(match min_w {
                    None => w,
                    Some(prev) => prev.min(w),
                });
            }
        }
        min_w
    }

    /// Returns `true` when `transition` and its destination region are allowed under both this
    /// filter and an optional dynamic `overlay` (blocked destination regions may never be entered).
    #[inline]
    pub fn allows_transition_with_overlay(&self, transition: &Transition, to_area: u8, overlay: Option<&NavOverlay>) -> bool {
        if let Some(ov) = overlay {
            if ov.is_region_blocked(transition.to) || !ov.is_transition_enabled(transition) {
                return false;
            }
            if !self.allows_area(transition.area) || !self.allows_area(to_area) {
                return false;
            }
            if (self.capabilities & transition.required_capabilities) != transition.required_capabilities {
                return false;
            }
            if matches!(transition.kind, TransitionKind::Link) && transition.traversal_cost > self.max_link_cost {
                return false;
            }
            return true;
        }
        self.allows_transition(transition, to_area)
    }

    /// Area cost multiplier for `area`, assuming `allows_area(area)` was already verified.
    pub const fn area_cost(&self, area: u8) -> u64 {
        self.area_cost_q8[area as usize] as u64
    }
}

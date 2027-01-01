//! Capacity checks shared by ground bake phases.

use crate::bake::types::{BakeError, BakeLimits};

pub(super) fn check_scratch(value: u64, limits: BakeLimits) -> Result<(), BakeError> {
    let limit = limits.max_scratch_bytes;
    if value > limit {
        return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
    }
    Ok(())
}

//! Capacity checks shared by ground bake phases.

use crate::bake::types::{BakeError, BakeLimits};

pub(super) fn check_scratch(value: u64, limits: BakeLimits) -> Result<(), BakeError> {
    let limit = limits.max_scratch_bytes;
    if value > limit {
        return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
    }
    Ok(())
}

/// Reserve amortized growth and report the requested allocation before touching the allocator.
pub(super) fn reserve_growth<T>(vec: &mut Vec<T>, items: usize, scratch: u64, limits: BakeLimits) -> Result<(), BakeError> {
    let need = vec.len().saturating_add(items);
    if need <= vec.capacity() {
        return Ok(());
    }
    let capacity = need.max(vec.capacity().saturating_mul(2)).max(4);
    let extra = (capacity - vec.capacity()) as u64 * std::mem::size_of::<T>() as u64;
    let value = scratch.saturating_add(extra);
    check_scratch(value, limits)?;
    vec.try_reserve_exact(capacity - vec.len()).map_err(|_| BakeError::Limit {
        what: "scratch_bytes",
        value,
        limit: limits.max_scratch_bytes,
    })
}

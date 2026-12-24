//! Integer conversions between module, protocol and index numbers.

/// `n` as a `u32` (saturating): an LSP number, a source line.
pub fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// `n` as an index (saturating).
pub fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// The `i32` in the low half of a result register.
pub fn low_i32(v: u64) -> i32 {
    let [a, b, c, d, ..] = v.to_le_bytes();
    i32::from_le_bytes([a, b, c, d])
}

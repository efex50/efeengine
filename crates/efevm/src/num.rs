//! Every `as` conversion of the crate, in one place. Each function says why it cannot lose
//! information it should keep; the rest of the crate denies `clippy::as_conversions`.

const _: () = assert!(usize::BITS >= 32 && usize::BITS <= 64);

/// A `u32` index or count as `usize`.
#[inline(always)]
#[expect(clippy::as_conversions, reason = "usize has at least 32 bits (asserted above)")]
pub(crate) const fn index(v: u32) -> usize {
    v as usize
}

/// A length or index as `u64`.
#[inline(always)]
#[expect(clippy::as_conversions, reason = "usize has at most 64 bits (asserted above)")]
pub(crate) const fn wide(v: usize) -> u64 {
    v as u64
}

/// A length or index as `u32`, saturating. For values the decoder or the verifier already
/// bounded by `u32`; a module built in memory beyond that bound cannot be encoded either.
#[inline(always)]
pub(crate) fn narrow(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// The low 32 bits of a register: how the VM reads every 32-bit value (SPEC.md section 2).
#[inline(always)]
#[expect(clippy::as_conversions, reason = "truncation is the VM's defined semantics")]
pub(crate) const fn lo32(v: u64) -> u32 {
    v as u32
}

/// The low 16 bits (narrow stores).
#[inline(always)]
#[expect(clippy::as_conversions, reason = "truncation is the VM's defined semantics")]
pub(crate) const fn lo16(v: u64) -> u16 {
    v as u16
}

/// The low 8 bits (narrow stores, fill byte, LEB128 groups).
#[inline(always)]
#[expect(clippy::as_conversions, reason = "truncation is the VM's defined semantics")]
pub(crate) const fn lo8(v: u64) -> u8 {
    v as u8
}

/// A register from the two halves a 64-bit constant is stored in.
#[inline(always)]
#[expect(clippy::as_conversions, reason = "widening, usable in const context")]
pub(crate) const fn join(low: u32, high: u32) -> u64 {
    (low as u64) | ((high as u64) << 32)
}

/// Float/integer conversions, where Rust's `as` is exactly what SPEC.md section 5 defines:
/// round to nearest for int to float and `f64` to `f32`, saturate (NaN to 0) for float to int.
/// The trapping truncations check the range first (`interp.rs`).
macro_rules! convert {
    ($($name:ident: $from:ty => $to:ty;)*) => {$(
        #[inline(always)]
        #[allow(clippy::as_conversions, reason = "rounding and saturation are the VM's defined semantics")]
        pub(crate) fn $name(v: $from) -> $to {
            v as $to
        }
    )*};
}

convert! {
    i32_to_f32: i32 => f32;
    u32_to_f32: u32 => f32;
    i64_to_f32: i64 => f32;
    u64_to_f32: u64 => f32;
    i64_to_f64: i64 => f64;
    u64_to_f64: u64 => f64;
    f64_to_f32: f64 => f32;
    f32_to_i32: f32 => i32;
    f32_to_u32: f32 => u32;
    f32_to_i64: f32 => i64;
    f32_to_u64: f32 => u64;
    f64_to_i32: f64 => i32;
    f64_to_u32: f64 => u32;
    f64_to_i64: f64 => i64;
    f64_to_u64: f64 => u64;
}

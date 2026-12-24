//! Integer conversions that saturate instead of truncating. Every value that reaches bytecode
//! is range-checked by its caller or by `efevm`'s verifier, so saturation only ever turns an
//! oversized input into a rejected one.

pub(crate) fn u8_of(v: impl TryInto<u8>) -> u8 {
    v.try_into().unwrap_or(u8::MAX)
}

pub(crate) fn u32_of(v: impl TryInto<u32>) -> u32 {
    v.try_into().unwrap_or(u32::MAX)
}

pub(crate) fn u64_of(v: impl TryInto<u64>) -> u64 {
    v.try_into().unwrap_or(u64::MAX)
}

pub(crate) fn usize_of(v: impl TryInto<usize>) -> usize {
    v.try_into().unwrap_or(usize::MAX)
}

/// The low `N` bytes of `n`, little endian (two's complement), for values already range-checked.
pub(crate) fn low_bytes<const N: usize>(n: i128) -> [u8; N] {
    let mut out = [0; N];
    for (o, b) in out.iter_mut().zip(n.to_le_bytes()) {
        *o = b;
    }
    out
}

#[expect(clippy::as_conversions, clippy::cast_precision_loss, reason = "the language rounds integers used as floats")]
pub(crate) fn f32_of_int(v: i128) -> f32 {
    v as f32
}

#[expect(clippy::as_conversions, clippy::cast_precision_loss, reason = "the language rounds integers used as floats")]
pub(crate) fn f64_of_int(v: i128) -> f64 {
    v as f64
}

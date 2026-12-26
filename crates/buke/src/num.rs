//! Integer conversions that saturate instead of truncating. Every value that reaches bytecode
//! is range-checked by its caller or by `efevm`'s verifier, so saturation only ever turns an
//! oversized input into a rejected one.

pub(crate) fn u8_of(v: impl TryInto<u8>) -> u8 {
    v.try_into().unwrap_or(u8::MAX)
}

pub(crate) fn u16_of(v: impl TryInto<u16>) -> u16 {
    v.try_into().unwrap_or(u16::MAX)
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

pub(crate) fn i32_of(v: impl TryInto<i32>) -> i32 {
    v.try_into().unwrap_or(i32::MAX)
}

pub(crate) fn i64_of(v: impl TryInto<i64>) -> i64 {
    v.try_into().unwrap_or(i64::MAX)
}

#[expect(clippy::as_conversions, clippy::cast_precision_loss, reason = "the language rounds integers used as floats")]
pub(crate) fn f64_of_int(v: i64) -> f64 {
    v as f64
}

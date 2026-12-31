//! Immutable static collision query worlds shared identically by server and predicting client.

#[cfg(feature = "dim2")]
pub mod dim2;
#[cfg(feature = "dim3")]
pub mod dim3;

#[cfg(any(feature = "dim2", feature = "dim3"))]
use efeengine_multiplayer::protocol::fnv1a64;

#[cfg(any(feature = "dim2", feature = "dim3"))]
use crate::config::canon_finite;

/// Append a canonicalized little-endian `f32` to a hash buffer.
#[cfg(any(feature = "dim2", feature = "dim3"))]
#[inline]
pub(crate) fn push_f32(buf: &mut Vec<u8>, v: f32) {
    buf.extend_from_slice(&canon_finite(v).to_le_bytes());
}

/// Expand a serialized collider description into a deterministic 32-byte tie-breaker key.
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) fn expand_key32(buf: &mut Vec<u8>) -> [u8; 32] {
    let h1 = fnv1a64(buf);
    buf.push(0xA5);
    let h2 = fnv1a64(buf);
    buf.push(0x5A);
    let h3 = fnv1a64(buf);
    buf.push(0x3C);
    let h4 = fnv1a64(buf);
    let mut out = [0u8; 32];
    out[0..8].copy_from_slice(&h1.to_le_bytes());
    out[8..16].copy_from_slice(&h2.to_le_bytes());
    out[16..24].copy_from_slice(&h3.to_le_bytes());
    out[24..32].copy_from_slice(&h4.to_le_bytes());
    out
}

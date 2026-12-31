//! Bounded little-endian binary wire encoding for descriptors and call frames.
//!
//! No raw pointers cross the wire. Every offset, length, alignment, count, tag, reserved field,
//! layout hash, and signature hash is strictly validated during decoding.

mod call;
mod codec;
mod desc;

pub use call::{CallInput, CallOutput, CallValue, Writeback, decode_call_input, decode_call_output, encode_call_input, encode_call_output};
pub use codec::WireError;
pub use desc::{decode_descriptor, encode_descriptor};

//! The efeengine multiplayer wire format: message types, explicit field codecs, limits,
//! sequence arithmetic and fragmentation. No engine, ECS or network dependency.
//!
//! All integers and floats are little-endian. Every decoder treats its input as hostile: it
//! never panics and checks counts and lengths against [`Limits`] and the bytes that are really
//! there before it allocates.

#![forbid(unsafe_code)]
// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod fragment;
pub mod header;
pub mod limits;
pub mod message;
pub mod room;
pub mod schema;
pub mod seq;
pub mod wire;

pub use fragment::{Fragment, Reassembler, fragment};
pub use header::{HEADER_LEN, Header, Kind, MAGIC, PROTOCOL_VERSION};
pub use limits::Limits;
pub use message::{ComponentData, EntityDelta, Message, Reason, Snapshot, decode, encode};
pub use room::{JoinTarget, ROOM_ENVELOPE_LEN, ROOM_MAGIC, RoomReason, unwrap_room, wrap_room};
pub use schema::{FieldKind, FieldSpec, Schema};
pub use seq::{ReplayWindow, seq_diff, seq_newer};
pub use wire::{Reader, WireError, Writer};

/// FNV-1a 64, used for schema and game identity hashes (not a security primitive).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

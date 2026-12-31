//! Room messages and the envelope that keeps the packets of different rooms apart.
//!
//! Room messages are ordinary messages sent outside any room. A packet of a room's session is
//! prefixed with `EFER` and the `u32` membership epoch the server gave the client when it
//! joined, so that a late packet of a room that was left is dropped instead of being read as
//! the new room's.

use crate::limits::Limits;
use crate::wire::{Reader, WireError, Writer};

pub const ROOM_MAGIC: [u8; 4] = *b"EFER";
pub const ROOM_ENVELOPE_LEN: usize = 8;

pub fn wrap_room(epoch: u32, packet: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(ROOM_ENVELOPE_LEN + packet.len());
    v.extend_from_slice(&ROOM_MAGIC);
    v.extend_from_slice(&epoch.to_le_bytes());
    v.extend_from_slice(packet);
    v
}

/// The epoch and packet of an enveloped packet; `None` if it is not one.
pub fn unwrap_room(data: &[u8]) -> Option<(u32, &[u8])> {
    let rest = data.strip_prefix(&ROOM_MAGIC)?;
    let (epoch, packet) = rest.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*epoch), packet))
}

/// Which room a client asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinTarget {
    Id(u64),
    /// Any room of this kind with a free place.
    Any {
        kind: String,
    },
    /// A new room.
    Create {
        kind: String,
        scene: String,
    },
    /// A room of this kind with a free place, or else a new one with `scene`.
    AnyOrCreate {
        kind: String,
        scene: String,
    },
}

/// Why a room was refused or closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RoomReason {
    UnknownRoom = 1,
    /// No room of the kind has a free place.
    NoRoom = 2,
    Full = 3,
    UnknownScene = 4,
    /// The server has its maximum of rooms.
    RoomLimit = 5,
    RateLimit = 6,
    /// The client is another game.
    Game = 7,
    /// The server could not set the room up.
    Failed = 8,
    AlreadyThere = 9,
    /// The server closed the room.
    Closed = 10,
    Crashed = 11,
    /// The client left.
    Left = 12,
    Timeout = 13,
    /// The peer's admission does not permit joining or opening this room.
    Unauthorized = 14,
}

impl TryFrom<u8> for RoomReason {
    type Error = WireError;
    fn try_from(v: u8) -> Result<Self, WireError> {
        use RoomReason::*;
        [
            UnknownRoom,
            NoRoom,
            Full,
            UnknownScene,
            RoomLimit,
            RateLimit,
            Game,
            Failed,
            AlreadyThere,
            Closed,
            Crashed,
            Left,
            Timeout,
            Unauthorized,
        ]
        .into_iter()
        .find(|r| *r as u8 == v)
        .ok_or(WireError::Invalid("room reason"))
    }
}

impl JoinTarget {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Id(id) => {
                w.u8(1);
                w.u64(*id);
            }
            Self::Any { kind } => {
                w.u8(2);
                w.blob(kind.as_bytes());
            }
            Self::Create { kind, scene } | Self::AnyOrCreate { kind, scene } => {
                w.u8(if matches!(self, Self::Create { .. }) { 3 } else { 4 });
                w.blob(kind.as_bytes());
                w.blob(scene.as_bytes());
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>, limits: &Limits) -> Result<Self, WireError> {
        let tag = r.u8()?;
        if tag == 1 {
            return Ok(Self::Id(r.u64()?));
        }
        if !(2..=4).contains(&tag) {
            return Err(WireError::Invalid("join target"));
        }
        let kind = r.str(limits.max_room_kind, "room kind")?.to_owned();
        if tag == 2 {
            return Ok(Self::Any { kind });
        }
        let scene = r.str(limits.max_scene_name, "scene name")?.to_owned();
        Ok(if tag == 3 { Self::Create { kind, scene } } else { Self::AnyOrCreate { kind, scene } })
    }
}

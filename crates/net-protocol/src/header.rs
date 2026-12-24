//! The fixed packet header.
//!
//! | offset | size | field |
//! |---|---|---|
//! | 0 | 4 | magic `EFEN` |
//! | 4 | 2 | protocol version |
//! | 6 | 1 | kind |
//! | 7 | 1 | flags (0, reserved) |
//! | 8 | 8 | session id |
//! | 16 | 4 | sequence |
//! | 20 | 4 | acknowledged tick |
//! | 24 | 4 | tick |
//! | 28 | 4 | baseline tick |
//! | 32 | 4 | payload length |
//!
//! The session id only tells connections apart; it is not proof of identity.

use crate::wire::{Reader, WireError, Writer};

pub const MAGIC: [u8; 4] = *b"EFEN";
pub const PROTOCOL_VERSION: u16 = 1;
pub const HEADER_LEN: usize = 36;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 1,
    Welcome = 2,
    Reject = 3,
    Snapshot = 4,
    Delta = 5,
    Input = 6,
    Ack = 7,
    Disconnect = 8,
    Fragment = 9,
    RoomJoin = 10,
    RoomJoined = 11,
    RoomRefused = 12,
    RoomClosed = 13,
    RoomLeave = 14,
}

impl TryFrom<u8> for Kind {
    type Error = WireError;
    fn try_from(v: u8) -> Result<Self, WireError> {
        use Kind::*;
        [
            Hello,
            Welcome,
            Reject,
            Snapshot,
            Delta,
            Input,
            Ack,
            Disconnect,
            Fragment,
            RoomJoin,
            RoomJoined,
            RoomRefused,
            RoomClosed,
            RoomLeave,
        ]
        .into_iter()
        .find(|k| *k as u8 == v)
        .ok_or(WireError::UnknownKind(v))
    }
}

/// The per-packet values; magic, version, kind and length are handled by the codec.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Header {
    pub session: u64,
    pub sequence: u32,
    /// Newest snapshot tick the sender has applied.
    pub ack: u32,
    pub tick: u32,
    /// Delta messages: the tick the delta is relative to. Input messages: bit `i` set if
    /// snapshot `ack - 1 - i` was applied.
    pub baseline: u32,
}

impl Header {
    pub(crate) fn write(&self, kind: Kind, payload_len: usize, w: &mut Writer) {
        w.bytes(&MAGIC);
        w.u16(PROTOCOL_VERSION);
        w.u8(kind as u8);
        w.u8(0);
        w.u64(self.session);
        w.u32(self.sequence);
        w.u32(self.ack);
        w.u32(self.tick);
        w.u32(self.baseline);
        w.u32(payload_len as u32);
    }

    /// Header, kind and payload of a whole packet.
    pub(crate) fn read(packet: &[u8]) -> Result<(Header, Kind, &[u8]), WireError> {
        let mut r = Reader::new(packet);
        if r.array()? != MAGIC {
            return Err(WireError::BadMagic);
        }
        let version = r.u16()?;
        if version != PROTOCOL_VERSION {
            return Err(WireError::UnsupportedVersion(version));
        }
        let kind = Kind::try_from(r.u8()?)?;
        if r.u8()? != 0 {
            return Err(WireError::Invalid("flags"));
        }
        let header = Header { session: r.u64()?, sequence: r.u32()?, ack: r.u32()?, tick: r.u32()?, baseline: r.u32()? };
        let len = r.u32()? as usize;
        if len > r.remaining() {
            return Err(WireError::Truncated);
        }
        let payload = r.bytes(len)?;
        r.finish()?;
        Ok((header, kind, payload))
    }
}

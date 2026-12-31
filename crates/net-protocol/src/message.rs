//! Message types and their codecs.

use crate::fragment::Fragment;
use crate::header::{HEADER_LEN, Header, Kind};
use crate::limits::Limits;
use crate::room::{JoinTarget, RoomReason};
use crate::wire::{Reader, WireError, Writer};

/// Why a connection was refused or ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    Quit = 1,
    Version = 2,
    Schema = 3,
    TickRate = 4,
    Scene = 5,
    Content = 6,
    Full = 7,
    Timeout = 8,
    Protocol = 9,
    RateLimit = 10,
}

impl TryFrom<u8> for Reason {
    type Error = WireError;
    fn try_from(v: u8) -> Result<Self, WireError> {
        use Reason::*;
        [Quit, Version, Schema, TickRate, Scene, Content, Full, Timeout, Protocol, RateLimit]
            .into_iter()
            .find(|r| *r as u8 == v)
            .ok_or(WireError::Invalid("reason"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentData {
    /// Stable schema id of the component type.
    pub schema: u32,
    /// Field-encoded value (see [`crate::Schema`]).
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EntityDelta {
    pub id: u64,
    /// Schema ids of removed components.
    pub removed: Vec<u32>,
    pub components: Vec<ComponentData>,
}

/// World state: complete (`Message::Snapshot`) or changes since a baseline (`Message::Delta`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// Newest input tick of the receiving client that the server has.
    pub newest_input: u32,
    /// How many ticks ahead of the server that input was (negative: late).
    pub input_margin: i16,
    /// The receiving client's own entity, 0 for none.
    pub avatar: u64,
    pub despawned: Vec<u64>,
    pub entities: Vec<EntityDelta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello {
        schema_hash: u64,
        game: String,
    },
    Welcome {
        client: u64,
        schema_hash: u64,
        tick_rate: u16,
        scene: String,
        content: Vec<[u8; 32]>,
    },
    Reject {
        reason: Reason,
    },
    Snapshot(Snapshot),
    Delta(Snapshot),
    /// Inputs for consecutive ticks, newest first; the newest one is for `header.tick`.
    Input {
        inputs: Vec<Vec<u8>>,
    },
    Ack,
    Disconnect {
        reason: Reason,
    },
    Fragment(Fragment),
    /// Client, outside a room: ask for one.
    RoomJoin {
        game: String,
        target: JoinTarget,
    },
    /// The client is in `room`; packets of its session carry `epoch` (see [`crate::room`]).
    RoomJoined {
        epoch: u32,
        room: u64,
        kind: String,
        scene: String,
    },
    RoomRefused {
        reason: RoomReason,
    },
    /// The client is no longer in the room of `epoch`.
    RoomClosed {
        epoch: u32,
        reason: RoomReason,
    },
    /// Client: leave the room of `epoch`.
    RoomLeave {
        epoch: u32,
    },
}

impl Message {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Hello { .. } => Kind::Hello,
            Self::Welcome { .. } => Kind::Welcome,
            Self::Reject { .. } => Kind::Reject,
            Self::Snapshot(_) => Kind::Snapshot,
            Self::Delta(_) => Kind::Delta,
            Self::Input { .. } => Kind::Input,
            Self::Ack => Kind::Ack,
            Self::Disconnect { .. } => Kind::Disconnect,
            Self::Fragment(_) => Kind::Fragment,
            Self::RoomJoin { .. } => Kind::RoomJoin,
            Self::RoomJoined { .. } => Kind::RoomJoined,
            Self::RoomRefused { .. } => Kind::RoomRefused,
            Self::RoomClosed { .. } => Kind::RoomClosed,
            Self::RoomLeave { .. } => Kind::RoomLeave,
        }
    }
}

const GAME_NAME_MAX: usize = 64;

pub fn encode(header: &Header, message: &Message) -> Vec<u8> {
    let mut p = Writer::new();
    match message {
        Message::Hello { schema_hash, game } => {
            p.u64(*schema_hash);
            p.blob(game.as_bytes());
        }
        Message::Welcome { client, schema_hash, tick_rate, scene, content } => {
            p.u64(*client);
            p.u64(*schema_hash);
            p.u16(*tick_rate);
            p.blob(scene.as_bytes());
            p.count(content.len());
            content.iter().for_each(|h| p.bytes(h));
        }
        Message::Reject { reason } | Message::Disconnect { reason } => p.u8(*reason as u8),
        Message::Snapshot(s) | Message::Delta(s) => write_snapshot(s, &mut p),
        Message::Input { inputs } => {
            p.count(inputs.len());
            inputs.iter().for_each(|i| p.blob(i));
        }
        Message::Ack => {}
        Message::Fragment(f) => f.write(&mut p),
        Message::RoomJoin { game, target } => {
            p.blob(game.as_bytes());
            target.write(&mut p);
        }
        Message::RoomJoined { epoch, room, kind, scene } => {
            p.u32(*epoch);
            p.u64(*room);
            p.blob(kind.as_bytes());
            p.blob(scene.as_bytes());
        }
        Message::RoomRefused { reason } => p.u8(*reason as u8),
        Message::RoomClosed { epoch, reason } => {
            p.u32(*epoch);
            p.u8(*reason as u8);
        }
        Message::RoomLeave { epoch } => p.u32(*epoch),
    }
    let mut w = Writer { buf: Vec::with_capacity(HEADER_LEN + p.buf.len()) };
    header.write(message.kind(), p.buf.len(), &mut w);
    w.bytes(&p.buf);
    w.buf
}

/// Decode one whole packet or reassembled message. Enforces `limits.max_message` on fragments,
/// `limits.max_reassembled` on whole messages, and every inner bound in `limits`. Transport-specific
/// per-peer limits are enforced by the caller.
pub fn decode(packet: &[u8], limits: &Limits) -> Result<(Header, Message), WireError> {
    let (header, kind, payload) = Header::read(packet)?;
    let (max_len, label) =
        if kind == Kind::Fragment { (limits.max_message, "packet size") } else { (limits.max_reassembled, "reassembled size") };
    if packet.len() > max_len {
        return Err(WireError::Limit(label));
    }
    let mut r = Reader::new(payload);
    let message = match kind {
        Kind::Hello => Message::Hello { schema_hash: r.u64()?, game: r.str(GAME_NAME_MAX, "game name")?.to_owned() },
        Kind::Welcome => {
            let client = r.u64()?;
            let schema_hash = r.u64()?;
            let tick_rate = r.u16()?;
            let scene = r.str(limits.max_scene_name, "scene name")?.to_owned();
            let n = r.count(limits.max_content_hashes, 32, "content hashes")?;
            let content = (0..n).map(|_| r.array()).collect::<Result<_, _>>()?;
            Message::Welcome { client, schema_hash, tick_rate, scene, content }
        }
        Kind::Reject => Message::Reject { reason: Reason::try_from(r.u8()?)? },
        Kind::Disconnect => Message::Disconnect { reason: Reason::try_from(r.u8()?)? },
        Kind::Snapshot => Message::Snapshot(read_snapshot(&mut r, limits)?),
        Kind::Delta => Message::Delta(read_snapshot(&mut r, limits)?),
        Kind::Input => {
            let n = r.count(limits.max_inputs, 2, "inputs")?;
            let inputs = (0..n).map(|_| r.blob(limits.max_input_len, "input").map(<[u8]>::to_vec)).collect::<Result<_, _>>()?;
            Message::Input { inputs }
        }
        Kind::Ack => Message::Ack,
        Kind::Fragment => Message::Fragment(Fragment::read(&mut r, limits)?),
        Kind::RoomJoin => {
            let game = r.str(GAME_NAME_MAX, "game name")?.to_owned();
            Message::RoomJoin { game, target: JoinTarget::read(&mut r, limits)? }
        }
        Kind::RoomJoined => Message::RoomJoined {
            epoch: r.u32()?,
            room: r.u64()?,
            kind: r.str(limits.max_room_kind, "room kind")?.to_owned(),
            scene: r.str(limits.max_scene_name, "scene name")?.to_owned(),
        },
        Kind::RoomRefused => Message::RoomRefused { reason: RoomReason::try_from(r.u8()?)? },
        Kind::RoomClosed => Message::RoomClosed { epoch: r.u32()?, reason: RoomReason::try_from(r.u8()?)? },
        Kind::RoomLeave => Message::RoomLeave { epoch: r.u32()? },
    };
    r.finish()?;
    Ok((header, message))
}

fn write_snapshot(s: &Snapshot, p: &mut Writer) {
    p.u32(s.newest_input);
    p.i16(s.input_margin);
    p.u64(s.avatar);
    p.count(s.despawned.len());
    s.despawned.iter().for_each(|&id| p.u64(id));
    p.count(s.entities.len());
    for e in &s.entities {
        p.u64(e.id);
        p.count(e.removed.len());
        e.removed.iter().for_each(|&c| p.u32(c));
        p.count(e.components.len());
        for c in &e.components {
            p.u32(c.schema);
            p.blob(&c.data);
        }
    }
}

fn read_snapshot(r: &mut Reader<'_>, limits: &Limits) -> Result<Snapshot, WireError> {
    let newest_input = r.u32()?;
    let input_margin = r.i16()?;
    let avatar = r.u64()?;
    let n = r.count(limits.max_entities, 8, "despawns")?;
    let despawned = (0..n).map(|_| r.u64()).collect::<Result<_, _>>()?;
    let n = r.count(limits.max_entities, 12, "entities")?;
    let mut entities = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.u64()?;
        if id == 0 {
            return Err(WireError::Invalid("entity id 0"));
        }
        let n = r.count(limits.max_components, 4, "removed components")?;
        let removed = (0..n).map(|_| r.u32()).collect::<Result<_, _>>()?;
        let n = r.count(limits.max_components, 6, "components")?;
        let mut components = Vec::with_capacity(n);
        for _ in 0..n {
            components.push(ComponentData { schema: r.u32()?, data: r.blob(limits.max_component_len, "component")?.to_vec() });
        }
        entities.push(EntityDelta { id, removed, components });
    }
    Ok(Snapshot { newest_input, input_margin, avatar, despawned, entities })
}

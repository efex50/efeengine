//! Per-peer framing capability and checked message preparation.

use std::sync::Arc;

use efe_net_protocol::{HEADER_LEN, Header, Limits, Message, encode, fragment};

use super::Channel;

/// Unreliable messages requiring more fragments than this on a [`Framing::LinkFragments`]
/// transport are promoted to [`Channel::Control`] (`State`) or shrunk/rejected (`Input`).
pub(crate) const MAX_UNRELIABLE_FRAGMENTS: usize = 8;

/// How a transport carries messages for one peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    /// The session layer splits messages larger than `max_packet` into EFEN fragments.
    LinkFragments { max_packet: usize },
    /// The transport frames complete messages itself and guarantees reliable ordered delivery on
    /// [`Channel::Control`]. The session layer sends one complete encoded EFEN message per call
    /// and rejects inbound EFEN fragments from this peer.
    Whole {
        /// Largest complete encoded EFEN message (including the 36-byte header) accepted on
        /// [`Channel::Control`].
        max_message: usize,
        /// Largest complete encoded EFEN message accepted on [`Channel::State`] (unreliable; may
        /// be sliced by the transport). Larger `State` messages are promoted to `Control` when
        /// they fit in `max_message`.
        max_state: usize,
        /// Largest complete encoded EFEN message accepted on [`Channel::Input`] (unreliable,
        /// single datagram; never promoted).
        max_unreliable: usize,
    },
}

impl Framing {
    /// Whether the transport frames whole messages natively (no EFEN fragmentation).
    pub const fn is_whole(self) -> bool {
        matches!(self, Self::Whole { .. })
    }

    /// Reserve `overhead` bytes for an outer envelope (for example the room envelope) so the inner
    /// session accounts for that header exactly once.
    pub const fn without_overhead(self, overhead: usize) -> Self {
        match self {
            Self::LinkFragments { max_packet } => Self::LinkFragments { max_packet: max_packet.saturating_sub(overhead) },
            Self::Whole { max_message, max_state, max_unreliable } => Self::Whole {
                max_message: max_message.saturating_sub(overhead),
                max_state: max_state.saturating_sub(overhead),
                max_unreliable: max_unreliable.saturating_sub(overhead),
            },
        }
    }

    /// Clamp transport limits to the session's configured [`Limits`] and the protocol header's
    /// 32-bit payload length field.
    pub fn effective(self, limits: &Limits) -> Self {
        let max_wire = HEADER_LEN.saturating_add(u32::MAX as usize);
        match self {
            Self::LinkFragments { max_packet } => {
                Self::LinkFragments { max_packet: max_packet.min(limits.max_message).min(limits.max_reassembled).min(max_wire) }
            }
            Self::Whole { max_message, max_state, max_unreliable } => {
                let max_message = max_message.min(limits.max_reassembled).min(max_wire);
                let max_state = max_state.min(max_message);
                Self::Whole { max_message, max_state, max_unreliable: max_unreliable.min(max_state) }
            }
        }
    }

    /// Largest inbound packet/message accepted from this peer on `channel`.
    pub fn max_inbound(self, channel: Channel, limits: &Limits) -> usize {
        match self.effective(limits) {
            Self::LinkFragments { max_packet } => max_packet,
            Self::Whole { max_message, max_state, max_unreliable } => match channel {
                Channel::Control => max_message,
                Channel::State => max_state,
                Channel::Input => max_unreliable,
            },
        }
    }
}

/// Permanent framing or size error when preparing an outbound message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramingError {
    /// The encoded message exceeds the effective limit for its channel.
    TooLarge { channel: Channel, size: usize, limit: usize },
    /// Checked byte-length calculation overflowed `usize`.
    Overflow,
    /// `LinkFragments` cannot split the message within `max_packet` bytes.
    UnusablePacketLimit { max_packet: usize },
}

impl std::fmt::Display for FramingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { channel, size, limit } => {
                write!(f, "message of {size} bytes on {channel:?} exceeds limit of {limit} bytes")
            }
            Self::Overflow => f.write_str("message size calculation overflowed"),
            Self::UnusablePacketLimit { max_packet } => {
                write!(f, "message cannot be fragmented within packet limit of {max_packet} bytes")
            }
        }
    }
}

impl std::error::Error for FramingError {}

/// An encoded EFEN message ready to enqueue on a peer's outbox.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub channel: Channel,
    pub packets: Vec<Arc<[u8]>>,
    pub total_bytes: usize,
}

/// Encode `message` according to the peer's [`Framing`] and session [`Limits`].
///
/// - On [`Framing::Whole`], the encoded message is never EFEN-fragmented. `State` messages up to
///   `max_state` stay on `Channel::State` (and are promoted to `Control` only above `max_state`
///   when they fit in `max_message`); `Input` messages stay within `max_unreliable` and are never
///   promoted.
/// - On [`Framing::LinkFragments`], messages above `max_packet` are fragmented. `State` messages
///   above [`MAX_UNRELIABLE_FRAGMENTS`] fragments are promoted to `Control`; `Input` messages are
///   never promoted.
pub(crate) fn prepare(
    framing: Framing,
    channel: Channel,
    header: &Header,
    message: &Message,
    message_id: u32,
    limits: &Limits,
) -> Result<Prepared, FramingError> {
    let framing = framing.effective(limits);
    let encoded = encode(header, message);
    let _ = encoded.len().checked_sub(HEADER_LEN).and_then(|p| u32::try_from(p).ok()).ok_or(FramingError::Overflow)?;
    match framing {
        Framing::Whole { max_message, max_state, max_unreliable } => {
            if encoded.len() > max_message {
                return Err(FramingError::TooLarge { channel, size: encoded.len(), limit: max_message });
            }
            let channel = match channel {
                Channel::Control => Channel::Control,
                Channel::State if encoded.len() <= max_state => Channel::State,
                Channel::State => Channel::Control,
                Channel::Input if encoded.len() <= max_unreliable => Channel::Input,
                Channel::Input => {
                    return Err(FramingError::TooLarge { channel: Channel::Input, size: encoded.len(), limit: max_unreliable });
                }
            };
            let total_bytes = encoded.len();
            Ok(Prepared { channel, packets: vec![Arc::from(encoded)], total_bytes })
        }
        Framing::LinkFragments { max_packet } => {
            if encoded.len() > limits.max_reassembled {
                return Err(FramingError::TooLarge { channel, size: encoded.len(), limit: limits.max_reassembled });
            }
            let Some(packets) = fragment(encoded, header, message_id, max_packet, limits) else {
                return Err(FramingError::UnusablePacketLimit { max_packet });
            };
            let total_bytes = packets.iter().try_fold(0usize, |acc, p| acc.checked_add(p.len())).ok_or(FramingError::Overflow)?;
            let channel = match channel {
                Channel::Control => Channel::Control,
                Channel::State if packets.len() > MAX_UNRELIABLE_FRAGMENTS => Channel::Control,
                Channel::State => Channel::State,
                Channel::Input if packets.len() > MAX_UNRELIABLE_FRAGMENTS => {
                    return Err(FramingError::TooLarge {
                        channel: Channel::Input,
                        size: total_bytes,
                        limit: max_packet.saturating_mul(MAX_UNRELIABLE_FRAGMENTS),
                    });
                }
                Channel::Input => Channel::Input,
            };
            Ok(Prepared { channel, packets: packets.into_iter().map(Arc::from).collect(), total_bytes })
        }
    }
}

/// Encode an unreliable `Input` bundle, dropping oldest redundant entries until it fits without
/// becoming reliable. Fails explicitly if even a single input cannot fit.
pub(crate) fn prepare_input(
    framing: Framing,
    header: &Header,
    mut inputs: Vec<Vec<u8>>,
    message_id: u32,
    limits: &Limits,
) -> Result<Prepared, FramingError> {
    loop {
        match prepare(framing, Channel::Input, header, &Message::Input { inputs: inputs.clone() }, message_id, limits) {
            Ok(prepared) => return Ok(prepared),
            Err(FramingError::TooLarge { .. }) if inputs.len() > 1 => {
                inputs.pop();
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use efe_net_protocol::{ComponentData, EntityDelta, Snapshot, decode};

    fn snapshot_of_size(component_bytes: usize) -> Message {
        let mut remaining = component_bytes;
        let mut components = Vec::new();
        let mut schema = 1u32;
        while remaining > 0 {
            let take = remaining.min(1024);
            components.push(ComponentData { schema, data: vec![7; take] });
            remaining -= take;
            schema += 1;
        }
        Message::Snapshot(Snapshot { entities: vec![EntityDelta { id: 1, removed: vec![], components }], ..Default::default() })
    }

    #[test]
    fn whole_sends_single_unfragmented_message_and_promotes_only_state() {
        let limits = Limits::default();
        let framing = Framing::Whole { max_message: 4096, max_state: 500, max_unreliable: 120 };
        let header = Header { tick: 1, ..Header::default() };

        let small_state = prepare(framing, Channel::State, &header, &snapshot_of_size(20), 1, &limits).expect("small state");
        assert_eq!(small_state.channel, Channel::State);
        assert_eq!(small_state.packets.len(), 1);
        assert!(matches!(decode(&small_state.packets[0], &limits).expect("decode").1, Message::Snapshot(_)));

        let mid_state = prepare(framing, Channel::State, &header, &snapshot_of_size(300), 2, &limits).expect("mid state");
        assert_eq!(mid_state.channel, Channel::State, "state within max_state stays unreliable even above max_unreliable");
        assert_eq!(mid_state.packets.len(), 1, "whole framing must not EFEN-fragment");
        assert!(matches!(decode(&mid_state.packets[0], &limits).expect("decode").1, Message::Snapshot(_)));

        let large_state = prepare(framing, Channel::State, &header, &snapshot_of_size(600), 3, &limits).expect("large state");
        assert_eq!(large_state.channel, Channel::Control, "state above max_state is promoted to control");
        assert_eq!(large_state.packets.len(), 1, "whole framing must not EFEN-fragment");
        assert!(matches!(decode(&large_state.packets[0], &limits).expect("decode").1, Message::Snapshot(_)));

        let too_big = prepare(framing, Channel::Control, &header, &snapshot_of_size(5000), 4, &limits).unwrap_err();
        assert!(matches!(too_big, FramingError::TooLarge { channel: Channel::Control, limit: 4096, .. }));

        let big_input = Message::Input { inputs: vec![vec![1; 200]] };
        let input_err = prepare(framing, Channel::Input, &header, &big_input, 5, &limits).unwrap_err();
        assert!(matches!(input_err, FramingError::TooLarge { channel: Channel::Input, limit: 120, .. }));
    }

    #[test]
    fn prepare_input_shrinks_redundancy_and_rejects_oversized_single_input() {
        let limits = Limits::default();
        let framing = Framing::Whole { max_message: 4096, max_state: 4096, max_unreliable: 100 };
        let header = Header { tick: 5, ..Header::default() };

        // Each input is 20B + 2B length prefix = 22B; header(36) + count(2) = 38B; 2 fit (82B), 3 don't (104B).
        let inputs = vec![vec![1; 20], vec![2; 20], vec![3; 20], vec![4; 20]];
        let prepared = prepare_input(framing, &header, inputs, 1, &limits).expect("shrinks to fit");
        assert_eq!(prepared.channel, Channel::Input);
        assert_eq!(prepared.packets.len(), 1);
        let (_, Message::Input { inputs: decoded }) = decode(&prepared.packets[0], &limits).expect("decode") else {
            panic!("expected Input");
        };
        assert_eq!(decoded, vec![vec![1; 20], vec![2; 20]]);

        let err = prepare_input(framing, &header, vec![vec![9; 80]], 2, &limits).unwrap_err();
        assert!(matches!(err, FramingError::TooLarge { channel: Channel::Input, limit: 100, .. }));
    }

    #[test]
    fn link_fragments_never_promotes_input_to_control() {
        let limits = Limits::default();
        let framing = Framing::LinkFragments { max_packet: 100 };
        let header = Header { tick: 1, ..Header::default() };
        // 16 * 100 bytes needs > 8 fragments of 100 bytes.
        let inputs: Vec<Vec<u8>> = (0..16u8).map(|i| vec![i; 100]).collect();
        let err = prepare(framing, Channel::Input, &header, &Message::Input { inputs: inputs.clone() }, 1, &limits).unwrap_err();
        assert!(matches!(err, FramingError::TooLarge { channel: Channel::Input, .. }));

        let prepared = prepare_input(framing, &header, inputs, 2, &limits).expect("shrunk input");
        assert_eq!(prepared.channel, Channel::Input);
        assert!(prepared.packets.len() <= MAX_UNRELIABLE_FRAGMENTS);
    }

    #[test]
    fn effective_clamps_misconfigured_whole_limits() {
        let limits = Limits { max_reassembled: 500, ..Limits::default() };
        let f = Framing::Whole { max_message: 10_000, max_state: 9_500, max_unreliable: 9_000 }.effective(&limits);
        assert_eq!(f, Framing::Whole { max_message: 500, max_state: 500, max_unreliable: 500 });
        assert_eq!(f.max_inbound(Channel::Control, &limits), 500);
        assert_eq!(f.max_inbound(Channel::State, &limits), 500);
        assert_eq!(f.max_inbound(Channel::Input, &limits), 500);

        let f2 = Framing::Whole { max_message: 400, max_state: 300, max_unreliable: 900 }.effective(&limits);
        assert_eq!(f2, Framing::Whole { max_message: 400, max_state: 300, max_unreliable: 300 });
        assert_eq!(f2.max_inbound(Channel::State, &limits), 300);
        assert_eq!(f2.max_inbound(Channel::Input, &limits), 300);
    }

    #[test]
    fn without_overhead_subtracts_once_with_saturation() {
        assert_eq!(Framing::LinkFragments { max_packet: 1171 }.without_overhead(8), Framing::LinkFragments { max_packet: 1163 });
        assert_eq!(Framing::LinkFragments { max_packet: 4 }.without_overhead(8), Framing::LinkFragments { max_packet: 0 });
        assert_eq!(
            Framing::Whole { max_message: 4096, max_state: 2048, max_unreliable: 1200 }.without_overhead(8),
            Framing::Whole { max_message: 4088, max_state: 2040, max_unreliable: 1192 }
        );
        assert_eq!(
            Framing::Whole { max_message: 6, max_state: 5, max_unreliable: 3 }.without_overhead(8),
            Framing::Whole { max_message: 0, max_state: 0, max_unreliable: 0 }
        );
    }
}

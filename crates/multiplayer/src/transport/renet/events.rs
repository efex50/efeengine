//! Event queue accounting, bounded disconnect reasons and upstream reason mapping.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use renet::{ChannelError, DisconnectReason};
use renet_netcode::NetcodeDisconnectReason;

use crate::transport::{PeerId, TransportEvent};

use super::config::RenetDisconnectReason;

const MAX_RECORDED_REASONS: usize = 1024;

/// Added to the payload of each queued packet, so that a flood of empty or tiny messages counts
/// for the memory it really takes.
const PACKET_OVERHEAD: usize = 96;

/// FIFO event buffer tracking queued bytes, payload plus [`PACKET_OVERHEAD`].
#[derive(Default)]
pub(crate) struct EventQueue {
    items: VecDeque<TransportEvent>,
    bytes: usize,
}

impl EventQueue {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn push_control(&mut self, event: TransportEvent) {
        self.items.push_back(event);
    }

    pub fn push_packet(&mut self, peer: PeerId, channel: crate::transport::Channel, data: Arc<[u8]>) {
        self.bytes = self.bytes.saturating_add(data.len() + PACKET_OVERHEAD);
        self.items.push_back(TransportEvent::Packet(peer, channel, data));
    }

    pub fn pop(&mut self) -> Option<TransportEvent> {
        let event = self.items.pop_front()?;
        if let TransportEvent::Packet(_, _, ref data) = event {
            self.bytes = self.bytes.saturating_sub(data.len() + PACKET_OVERHEAD);
        }
        Some(event)
    }
}

/// Bounded map retaining the terminal reason for recently closed peers.
#[derive(Default)]
pub(crate) struct ReasonLog {
    map: BTreeMap<PeerId, RenetDisconnectReason>,
    order: VecDeque<PeerId>,
}

impl ReasonLog {
    pub fn record(&mut self, peer: PeerId, reason: RenetDisconnectReason) {
        if self.map.insert(peer, reason).is_none() {
            self.order.push_back(peer);
            while self.order.len() > MAX_RECORDED_REASONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                }
            }
        }
    }

    pub fn get(&self, peer: PeerId) -> Option<RenetDisconnectReason> {
        self.map.get(&peer).copied()
    }
}

pub(crate) const fn map_renet_reason(reason: DisconnectReason) -> RenetDisconnectReason {
    match reason {
        DisconnectReason::Transport => RenetDisconnectReason::Transport,
        DisconnectReason::DisconnectedByClient | DisconnectReason::DisconnectedByServer => RenetDisconnectReason::RemoteClose,
        DisconnectReason::SendChannelError { error: ChannelError::ReliableChannelMaxMemoryReached, .. }
        | DisconnectReason::ReceiveChannelError { error: ChannelError::ReliableChannelMaxMemoryReached, .. } => {
            RenetDisconnectReason::ChannelMemoryExhausted
        }
        DisconnectReason::PacketSerialization(_)
        | DisconnectReason::PacketDeserialization(_)
        | DisconnectReason::ReceivedInvalidChannelId(_)
        | DisconnectReason::SendChannelError { .. }
        | DisconnectReason::ReceiveChannelError { .. } => RenetDisconnectReason::ProtocolError,
    }
}

pub(crate) const fn map_netcode_reason(reason: NetcodeDisconnectReason) -> RenetDisconnectReason {
    match reason {
        NetcodeDisconnectReason::ConnectTokenExpired => RenetDisconnectReason::TokenExpired,
        NetcodeDisconnectReason::ConnectionTimedOut => RenetDisconnectReason::TimedOut,
        NetcodeDisconnectReason::ConnectionResponseTimedOut | NetcodeDisconnectReason::ConnectionRequestTimedOut => {
            RenetDisconnectReason::HandshakeTimedOut
        }
        NetcodeDisconnectReason::ConnectionDenied => RenetDisconnectReason::Denied,
        NetcodeDisconnectReason::DisconnectedByClient => RenetDisconnectReason::LocalClose,
        NetcodeDisconnectReason::DisconnectedByServer => RenetDisconnectReason::RemoteClose,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Channel;

    #[test]
    fn empty_messages_count_and_are_given_back() {
        let mut q = EventQueue::default();
        for _ in 0..1000 {
            q.push_packet(PeerId(1), Channel::Input, Arc::from([].as_slice()));
        }
        assert_eq!(q.bytes(), 1000 * PACKET_OVERHEAD);
        while q.pop().is_some() {}
        assert_eq!(q.bytes(), 0);
    }
}

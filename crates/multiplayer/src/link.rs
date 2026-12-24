//! One connection's packet layer: sequence numbers, fragmentation, the outbound queue and the
//! inbound rate limit.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use efe_net_protocol::{Header, Limits, Message, Reassembler, ReplayWindow, WireError, decode, encode, fragment};

use crate::transport::{Channel, PeerId, Transport, TransportError};

const MAX_UNRELIABLE_FRAGMENTS: usize = 8;

/// Token buckets refilled at the limits' rates, holding at most one second.
#[derive(Debug)]
struct Rate {
    messages: f64,
    bytes: f64,
    at: Duration,
}

pub(crate) enum Refused {
    RateLimit,
    Bad(WireError),
}

pub(crate) struct Link {
    pub peer: PeerId,
    pub session: u64,
    next_sequence: u32,
    next_message: u32,
    window: ReplayWindow,
    reliable: Reassembler,
    unreliable: Reassembler,
    outbox: VecDeque<(Channel, Arc<[u8]>)>,
    queued: usize,
    /// The peer fell too far behind to keep queueing for it.
    pub overflowed: bool,
    rate: Option<Rate>,
    pub last_heard: Duration,
}

impl Link {
    /// `limit_rate` is for traffic from untrusted clients.
    pub fn new(peer: PeerId, now: Duration, limit_rate: bool, limits: &Limits) -> Self {
        let rate = limit_rate.then(|| Rate {
            messages: f64::from(limits.max_messages_per_second),
            bytes: f64::from(limits.max_bytes_per_second),
            at: now,
        });
        Self {
            peer,
            session: 0,
            next_sequence: 0,
            next_message: 0,
            window: ReplayWindow::default(),
            reliable: Reassembler::default(),
            unreliable: Reassembler::default(),
            outbox: VecDeque::new(),
            queued: 0,
            overflowed: false,
            rate,
            last_heard: now,
        }
    }

    /// Queue a message. `header.session` and `header.sequence` are filled in here.
    pub fn send(&mut self, channel: Channel, mut header: Header, message: &Message, max_packet: usize, limits: &Limits) {
        header.session = self.session;
        header.sequence = self.next_sequence;
        self.next_message = self.next_message.wrapping_add(1);
        let max_packet = max_packet.min(limits.max_message);
        let mut channel = channel;
        let Some(packets) = fragment(encode(&header, message), &header, self.next_message, max_packet, limits) else {
            log::error!("message for peer {:?} is larger than the limits allow", self.peer);
            self.overflowed = true;
            return;
        };
        self.next_sequence = self.next_sequence.wrapping_add(packets.len() as u32);
        // losing any one of many fragments would lose the whole message
        if packets.len() > MAX_UNRELIABLE_FRAGMENTS {
            channel = Channel::Control;
        }
        let size: usize = packets.iter().map(Vec::len).sum();
        if self.queued + size > limits.max_queued_outbound + limits.max_reassembled {
            self.overflowed = true;
            return;
        }
        // Unreliable data that would wait behind a full queue is stale by the time it leaves.
        if !channel.reliable() && self.queued > limits.max_queued_outbound {
            return;
        }
        self.queued += size;
        self.outbox.extend(packets.into_iter().map(|p| (channel, Arc::from(p))));
    }

    /// Hand queued packets to the transport, at most `max_queued_outbound` bytes per call.
    pub fn flush(&mut self, transport: &mut dyn Transport, limits: &Limits) {
        let mut budget = limits.max_queued_outbound;
        while let Some((channel, data)) = self.outbox.front() {
            if data.len() > budget {
                return;
            }
            budget -= data.len();
            let len = data.len();
            match transport.send(self.peer, *channel, data.clone()) {
                Err(TransportError::WouldBlock) => return,
                Err(e) => log::debug!("send to {:?}: {e}", self.peer),
                Ok(()) => {}
            }
            self.queued -= len;
            self.outbox.pop_front();
        }
    }

    /// Check and decode one packet. `None`: a duplicate, or a fragment of an incomplete message.
    pub fn receive(
        &mut self,
        channel: Channel,
        data: &[u8],
        now: Duration,
        max_packet: usize,
        limits: &Limits,
    ) -> Result<Option<(Header, Message)>, Refused> {
        if let Some(r) = &mut self.rate {
            let dt = now.saturating_sub(r.at).as_secs_f64();
            r.at = now;
            let (m, b) = (f64::from(limits.max_messages_per_second), f64::from(limits.max_bytes_per_second));
            r.messages = (r.messages + dt * m).min(m);
            r.bytes = (r.bytes + dt * b).min(b);
            if r.messages < 1.0 || r.bytes < data.len() as f64 {
                return Err(Refused::RateLimit);
            }
            r.messages -= 1.0;
            r.bytes -= data.len() as f64;
        }
        if data.len() > max_packet.min(limits.max_message) {
            return Err(Refused::Bad(WireError::Limit("packet size")));
        }
        let (header, message) = decode(data, limits).map_err(Refused::Bad)?;
        if self.session != 0 && header.session != 0 && header.session != self.session {
            return Err(Refused::Bad(WireError::Invalid("session")));
        }
        if !channel.reliable() && !self.window.accept(header.sequence) {
            return Ok(None);
        }
        self.last_heard = now;
        let Message::Fragment(f) = message else { return Ok(Some((header, message))) };
        let reassembler = if channel.reliable() { &mut self.reliable } else { &mut self.unreliable };
        let Some(whole) = reassembler.push(f, now, limits).map_err(Refused::Bad)? else { return Ok(None) };
        let (header, message) = decode(&whole, limits).map_err(Refused::Bad)?;
        if matches!(message, Message::Fragment(_)) {
            return Err(Refused::Bad(WireError::Invalid("nested fragment")));
        }
        Ok(Some((header, message)))
    }
}

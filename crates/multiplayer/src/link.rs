//! One connection's packet layer: sequence numbers, per-peer framing, bounded outbound queues,
//! error reporting and the inbound rate limit.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use efe_net_protocol::{Header, Limits, Message, Reassembler, ReplayWindow, WireError, decode};

use crate::transport::framing::{self, Framing, FramingError, Prepared};
use crate::transport::{Channel, PeerId, Transport, TransportError};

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

/// Terminal failure on a peer's outbound link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    Framing(FramingError),
    QueueFull { channel: Channel, large_slot: bool, queued: usize, needed: usize, limit: usize },
    SendBlocked { waited: Duration },
    Transport(TransportError),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Framing(e) => e.fmt(f),
            Self::QueueFull { channel, large_slot: true, queued, needed, limit } => {
                write!(f, "large-message slot unavailable on {channel:?} (queued {queued}B, need {needed}B, limit {limit}B)")
            }
            Self::QueueFull { channel, large_slot: false, queued, needed, limit } => {
                write!(f, "outbound queue full on {channel:?} (queued {queued}B, need {needed}B, limit {limit}B)")
            }
            Self::SendBlocked { waited } => write!(f, "reliable send queue blocked for {waited:?}"),
            Self::Transport(e) => write!(f, "transport error: {e}"),
        }
    }
}

struct QueuedMessage {
    channel: Channel,
    /// The channel the session asked for. `State` that was promoted to `Control` for its size is
    /// still superseded by newer state while none of it has been sent.
    requested: Channel,
    packets: VecDeque<Arc<[u8]>>,
    remaining_bytes: usize,
    large: bool,
    sent_any: bool,
}

pub(crate) struct Link {
    pub peer: PeerId,
    pub session: u64,
    next_sequence: u32,
    next_message: u32,
    window: ReplayWindow,
    reliable: Reassembler,
    unreliable: Reassembler,
    outbox: VecDeque<QueuedMessage>,
    /// Bytes waiting in ordinary (<= `max_queued_outbound`) messages.
    ordinary_queued: usize,
    /// Bytes waiting in the single reserved large-message slot.
    large_queued: usize,
    /// Number of messages currently occupying the large-message slot (0 or 1).
    large_messages: usize,
    /// Earliest time the current front packet returned `WouldBlock`.
    blocked_since: Option<Duration>,
    /// Terminal outbound failure, if any.
    failed: Option<LinkError>,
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
            ordinary_queued: 0,
            large_queued: 0,
            large_messages: 0,
            blocked_since: None,
            failed: None,
            rate,
            last_heard: now,
        }
    }

    pub fn failed(&self) -> Option<&LinkError> {
        self.failed.as_ref()
    }

    #[cfg(test)]
    pub fn queued_bytes(&self) -> usize {
        self.ordinary_queued.saturating_add(self.large_queued)
    }

    #[cfg(test)]
    pub fn outbox_len(&self) -> usize {
        self.outbox.len()
    }

    fn record_failure(&mut self, err: LinkError) -> LinkError {
        if self.failed.is_none() {
            self.failed = Some(err.clone());
        }
        err
    }

    /// Ordinary bytes and number of large messages among the completely unsent ones requested on
    /// `channel`: what [`drop_unsent_channel`](Self::drop_unsent_channel) would free.
    fn unsent(&self, channel: Channel) -> (usize, usize) {
        self.outbox
            .iter()
            .filter(|m| m.requested == channel && !m.sent_any)
            .fold((0, 0), |(bytes, large), m| if m.large { (bytes, large + 1) } else { (bytes + m.remaining_bytes, large) })
    }

    /// Remove all completely unsent messages requested on `channel` so newer unreliable data replaces stale
    /// queued data (or critical control traffic can reclaim room).
    fn drop_unsent_channel(&mut self, channel: Channel) {
        let mut i = 0;
        while i < self.outbox.len() {
            let remove = {
                let m = &self.outbox[i];
                m.requested == channel && !m.sent_any
            };
            if remove {
                if let Some(m) = self.outbox.remove(i) {
                    if m.large {
                        self.large_queued = self.large_queued.saturating_sub(m.remaining_bytes);
                        self.large_messages = self.large_messages.saturating_sub(1);
                    } else {
                        self.ordinary_queued = self.ordinary_queued.saturating_sub(m.remaining_bytes);
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    fn enqueue(&mut self, requested: Channel, prepared: Prepared, limits: &Limits) -> Result<(), LinkError> {
        let total = prepared.total_bytes;
        let large = total > limits.max_queued_outbound;
        let max_large = limits.max_reassembled.saturating_add(limits.max_queued_outbound);
        if !requested.reliable() {
            // State and input are superseded by a newer message. One that does not fit is skipped
            // and the older one kept: a slow link must not fail while a baseline is going out.
            let (stale_bytes, stale_large) = self.unsent(requested);
            let fits = if large {
                self.large_messages == stale_large && total <= max_large
            } else {
                let queued = self.ordinary_queued.saturating_sub(stale_bytes);
                queued.checked_add(total).is_some_and(|q| q <= limits.max_queued_outbound)
            };
            if !fits {
                return Ok(());
            }
            self.drop_unsent_channel(requested);
        } else if large {
            if self.large_messages > 0 {
                self.drop_unsent_channel(Channel::State);
            }
            if self.large_messages > 0 || total > max_large {
                let err = LinkError::QueueFull {
                    channel: prepared.channel,
                    large_slot: true,
                    queued: self.large_queued,
                    needed: total,
                    limit: max_large,
                };
                return Err(self.record_failure(err));
            }
        } else {
            if self.ordinary_queued.checked_add(total).is_none_or(|q| q > limits.max_queued_outbound) {
                self.drop_unsent_channel(Channel::State);
            }
            if self.ordinary_queued.checked_add(total).is_none_or(|q| q > limits.max_queued_outbound) {
                let err = LinkError::QueueFull {
                    channel: prepared.channel,
                    large_slot: false,
                    queued: self.ordinary_queued,
                    needed: total,
                    limit: limits.max_queued_outbound,
                };
                return Err(self.record_failure(err));
            }
        }
        let packet_count = prepared.packets.len() as u32;
        if large {
            self.large_queued = self.large_queued.saturating_add(total);
            self.large_messages = self.large_messages.saturating_add(1);
        } else {
            self.ordinary_queued = self.ordinary_queued.saturating_add(total);
        }
        self.next_sequence = self.next_sequence.wrapping_add(packet_count);
        self.outbox.push_back(QueuedMessage {
            channel: prepared.channel,
            requested,
            packets: prepared.packets.into_iter().collect(),
            remaining_bytes: total,
            large,
            sent_any: false,
        });
        Ok(())
    }

    /// Queue a message using the peer's framing capability. `header.session` and `header.sequence`
    /// are filled in here.
    pub fn send(
        &mut self,
        framing: Framing,
        channel: Channel,
        mut header: Header,
        message: &Message,
        limits: &Limits,
    ) -> Result<(), LinkError> {
        header.session = self.session;
        header.sequence = self.next_sequence;
        self.next_message = self.next_message.wrapping_add(1);
        let prepared = framing::prepare(framing, channel, &header, message, self.next_message, limits)
            .map_err(|e| self.record_failure(LinkError::Framing(e)))?;
        self.enqueue(channel, prepared, limits)
    }

    /// Queue an unreliable input bundle, reducing redundancy until it fits without ever becoming
    /// reliable. Fails explicitly if even one input cannot fit.
    pub fn send_input(&mut self, framing: Framing, mut header: Header, inputs: Vec<Vec<u8>>, limits: &Limits) -> Result<(), LinkError> {
        header.session = self.session;
        header.sequence = self.next_sequence;
        self.next_message = self.next_message.wrapping_add(1);
        let prepared = framing::prepare_input(framing, &header, inputs, self.next_message, limits)
            .map_err(|e| self.record_failure(LinkError::Framing(e)))?;
        self.enqueue(Channel::Input, prepared, limits)
    }

    /// Hand queued packets to the transport. Allows one oversized front packet per flush so a
    /// legal baseline larger than `max_queued_outbound` can never stall permanently.
    /// Returns whether at least one packet was handed to `transport.send`.
    pub fn flush(
        &mut self,
        transport: &mut dyn Transport,
        now: Duration,
        limits: &Limits,
        block_timeout: Duration,
    ) -> Result<bool, LinkError> {
        if let Some(err) = self.failed.clone() {
            return Err(err);
        }
        self.flush_inner(transport, Some((now, block_timeout)), limits)
    }

    /// Best-effort flush used when delivering a final reject or disconnect message before closing.
    /// Returns whether at least one packet was handed to `transport.send`.
    pub fn flush_final(&mut self, transport: &mut dyn Transport, limits: &Limits) -> bool {
        self.flush_inner(transport, None, limits).unwrap_or(false)
    }

    fn flush_inner(
        &mut self,
        transport: &mut dyn Transport,
        block: Option<(Duration, Duration)>,
        limits: &Limits,
    ) -> Result<bool, LinkError> {
        let mut budget = limits.max_queued_outbound;
        let mut sent_any = false;
        while let Some(msg) = self.outbox.front_mut() {
            let Some(data) = msg.packets.front() else {
                if let Some(done) = self.outbox.pop_front()
                    && done.large
                {
                    self.large_messages = self.large_messages.saturating_sub(1);
                }
                continue;
            };
            let len = data.len();
            if len > budget && sent_any {
                return Ok(sent_any);
            }
            match transport.send(self.peer, msg.channel, data.clone()) {
                Ok(()) => {
                    self.blocked_since = None;
                    budget = budget.saturating_sub(len);
                    sent_any = true;
                    msg.sent_any = true;
                    msg.packets.pop_front();
                    msg.remaining_bytes = msg.remaining_bytes.saturating_sub(len);
                    if msg.large {
                        self.large_queued = self.large_queued.saturating_sub(len);
                    } else {
                        self.ordinary_queued = self.ordinary_queued.saturating_sub(len);
                    }
                    if msg.packets.is_empty()
                        && let Some(done) = self.outbox.pop_front()
                        && done.large
                    {
                        self.large_messages = self.large_messages.saturating_sub(1);
                    }
                }
                Err(TransportError::WouldBlock) => {
                    if let Some((now, timeout)) = block {
                        let since = *self.blocked_since.get_or_insert(now);
                        let waited = now.saturating_sub(since);
                        if waited > timeout {
                            let err = LinkError::SendBlocked { waited };
                            return Err(self.record_failure(err));
                        }
                    }
                    return Ok(sent_any);
                }
                Err(e) => {
                    if msg.channel.reliable() || matches!(e, TransportError::TooLarge | TransportError::NotConnected) {
                        let err = LinkError::Transport(e);
                        if block.is_some() {
                            return Err(self.record_failure(err));
                        }
                        return Err(err);
                    }
                    log::warn!("unreliable send to {:?} failed: {e}", self.peer);
                    if let Some(dropped) = self.outbox.pop_front() {
                        if dropped.large {
                            self.large_queued = self.large_queued.saturating_sub(dropped.remaining_bytes);
                            self.large_messages = self.large_messages.saturating_sub(1);
                        } else {
                            self.ordinary_queued = self.ordinary_queued.saturating_sub(dropped.remaining_bytes);
                        }
                    }
                }
            }
        }
        self.blocked_since = None;
        Ok(sent_any)
    }

    /// Check and decode one packet or whole message. `None`: a duplicate, or a fragment of an
    /// incomplete message.
    pub fn receive(
        &mut self,
        channel: Channel,
        data: &[u8],
        now: Duration,
        framing: Framing,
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
        if data.len() > framing.max_inbound(channel, limits) {
            return Err(Refused::Bad(WireError::Limit(if framing.is_whole() { "message size" } else { "packet size" })));
        }
        let (header, message) = decode(data, limits).map_err(Refused::Bad)?;
        if self.session != 0 && header.session != 0 && header.session != self.session {
            return Err(Refused::Bad(WireError::Invalid("session")));
        }
        if !channel.reliable() && !self.window.accept(header.sequence) {
            return Ok(None);
        }
        if framing.is_whole() && matches!(message, Message::Fragment(_)) {
            return Err(Refused::Bad(WireError::Invalid("fragment not allowed on whole-message transport")));
        }
        self.last_heard = now;
        let Message::Fragment(f) = message else { return Ok(Some((header, message))) };
        let reassembler = if channel.reliable() { &mut self.reliable } else { &mut self.unreliable };
        let Some(whole) = reassembler.push(f, now, limits).map_err(Refused::Bad)? else { return Ok(None) };
        if whole.len() > limits.max_reassembled {
            return Err(Refused::Bad(WireError::Limit("reassembled size")));
        }
        let (header, message) = decode(&whole, limits).map_err(Refused::Bad)?;
        if matches!(message, Message::Fragment(_)) {
            return Err(Refused::Bad(WireError::Invalid("nested fragment")));
        }
        Ok(Some((header, message)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::TransportEvent;
    use efe_net_protocol::{ComponentData, EntityDelta, Fragment, Snapshot, encode};

    struct RecordTransport {
        framing: Framing,
        sent: Vec<(Channel, Arc<[u8]>)>,
        block: bool,
        fail_with: Option<TransportError>,
    }

    impl RecordTransport {
        fn new(framing: Framing) -> Self {
            Self { framing, sent: Vec::new(), block: false, fail_with: None }
        }
    }

    impl Transport for RecordTransport {
        fn poll(&mut self) -> Result<Option<TransportEvent>, TransportError> {
            Ok(None)
        }
        fn send(&mut self, _peer: PeerId, channel: Channel, data: Arc<[u8]>) -> Result<(), TransportError> {
            if let Some(err) = self.fail_with.clone() {
                return Err(err);
            }
            if self.block {
                return Err(TransportError::WouldBlock);
            }
            self.sent.push((channel, data));
            Ok(())
        }
        fn disconnect(&mut self, _peer: PeerId) -> Result<(), TransportError> {
            Ok(())
        }
        fn flush(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
        fn framing(&self, _peer: PeerId) -> Framing {
            self.framing
        }
    }

    fn snapshot(bytes: usize) -> Message {
        let mut left = bytes;
        let mut components = Vec::new();
        let mut schema = 1u32;
        while left > 0 {
            let n = left.min(1024);
            components.push(ComponentData { schema, data: vec![0xAB; n] });
            left -= n;
            schema += 1;
        }
        Message::Snapshot(Snapshot { entities: vec![EntityDelta { id: 1, removed: vec![], components }], ..Default::default() })
    }

    #[test]
    fn oversized_legal_baseline_flushes_without_stalling() {
        let limits = Limits { max_queued_outbound: 1024, max_reassembled: 64 * 1024, ..Limits::default() };
        let framing = Framing::Whole { max_message: 64 * 1024, max_state: 512, max_unreliable: 512 };
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let mut t = RecordTransport::new(framing);

        let big = snapshot(4096);
        link.send(framing, Channel::Control, Header { tick: 1, ..Header::default() }, &big, &limits).expect("fits in large slot");
        assert!(link.queued_bytes() > limits.max_queued_outbound);
        // A second small control message still fits in the separate ordinary queue.
        link.send(framing, Channel::Control, Header { tick: 2, ..Header::default() }, &Message::Ack, &limits)
            .expect("ordinary queue remains available");
        // A second oversized control message is refused instead of piling up unboundedly.
        let err = link.send(framing, Channel::Control, Header { tick: 3, ..Header::default() }, &big, &limits).unwrap_err();
        assert!(matches!(err, LinkError::QueueFull { large_slot: true, .. }));

        // Reset failure flag by testing a fresh link for the flush sequence.
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        link.send(framing, Channel::Control, Header { tick: 1, ..Header::default() }, &big, &limits).expect("large");
        link.send(framing, Channel::Control, Header { tick: 2, ..Header::default() }, &Message::Ack, &limits).expect("small");
        link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(5)).expect("flush 1 sends oversized front");
        assert_eq!(t.sent.len(), 1, "one oversized message per flush");
        assert_eq!(t.sent[0].0, Channel::Control);
        assert!(matches!(decode(&t.sent[0].1, &limits).expect("whole").1, Message::Snapshot(_)));
        assert_eq!(link.outbox_len(), 1);

        link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(5)).expect("flush 2 sends trailing ack");
        assert_eq!(t.sent.len(), 2);
        assert!(matches!(decode(&t.sent[1].1, &limits).expect("ack").1, Message::Ack));
        assert_eq!(link.queued_bytes(), 0);
    }

    #[test]
    fn stale_unsent_state_is_replaced_and_evicted_for_control() {
        let limits = Limits { max_queued_outbound: 256, max_reassembled: 4096, ..Limits::default() };
        let framing = Framing::Whole { max_message: 4096, max_state: 256, max_unreliable: 256 };
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let mut t = RecordTransport::new(framing);
        t.block = true;

        link.send(framing, Channel::State, Header { tick: 1, ..Header::default() }, &snapshot(100), &limits).expect("state 1");
        link.send(framing, Channel::State, Header { tick: 2, ..Header::default() }, &snapshot(100), &limits).expect("state 2");
        assert_eq!(link.outbox_len(), 1, "newer unsent state replaces older");

        // Fill the remaining ordinary budget with Control; the unsent State must be evicted.
        link.send(framing, Channel::Control, Header { tick: 3, ..Header::default() }, &snapshot(180), &limits)
            .expect("control evicts unsent state");
        assert_eq!(link.outbox_len(), 1);

        t.block = false;
        link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(5)).expect("flush");
        assert_eq!(t.sent.len(), 1);
        assert_eq!(decode(&t.sent[0].1, &limits).expect("decode").0.tick, 3);
    }

    #[test]
    fn promoted_state_does_not_pile_up_behind_a_slow_baseline() {
        let limits = Limits { max_queued_outbound: 1024, max_reassembled: 64 * 1024, ..Limits::default() };
        let framing = Framing::Whole { max_message: 64 * 1024, max_state: 128, max_unreliable: 128 };
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let mut t = RecordTransport::new(framing);
        t.block = true;
        let at = |tick| Header { tick, ..Header::default() };
        link.send(framing, Channel::Control, at(1), &snapshot(4096), &limits).expect("baseline");
        for tick in 2..100 {
            // larger than `max_state`, every third one also larger than the ordinary queue
            let size = if tick % 3 == 0 { 2048 } else { 600 };
            link.send(framing, Channel::State, at(tick), &snapshot(size), &limits).expect("superseded, never a failure");
            link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(5)).expect("blocked");
            assert!(link.outbox_len() <= 2);
        }
        assert!(link.failed().is_none());
        t.block = false;
        for _ in 0..3 {
            link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(5)).expect("flush");
        }
        let ticks: Vec<u32> =
            t.sent.iter().map(|(c, d)| (assert_eq!(*c, Channel::Control), decode(d, &limits).expect("decode").0.tick).1).collect();
        assert_eq!(ticks, [1, 98], "the baseline, then only the newest state that fits");
    }

    #[test]
    fn transport_too_large_and_sustained_would_block_fail_explicitly() {
        let limits = Limits::default();
        let framing = Framing::Whole { max_message: 4096, max_state: 1024, max_unreliable: 1024 };

        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let mut t = RecordTransport::new(framing);
        t.fail_with = Some(TransportError::TooLarge);
        link.send(framing, Channel::Control, Header::default(), &Message::Ack, &limits).expect("queued");
        let err = link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(1)).unwrap_err();
        assert_eq!(err, LinkError::Transport(TransportError::TooLarge));
        assert!(link.failed().is_some());

        let mut link = Link::new(PeerId(2), Duration::ZERO, false, &limits);
        let mut t = RecordTransport::new(framing);
        t.block = true;
        link.send(framing, Channel::Control, Header::default(), &Message::Ack, &limits).expect("queued");
        link.flush(&mut t, Duration::ZERO, &limits, Duration::from_secs(1)).expect("within timeout");
        let err = link.flush(&mut t, Duration::from_secs(2), &limits, Duration::from_secs(1)).unwrap_err();
        assert!(matches!(err, LinkError::SendBlocked { .. }));
    }

    #[test]
    fn whole_rejects_inbound_efen_fragment_without_refreshing_last_heard() {
        let limits = Limits::default();
        let framing = Framing::Whole { max_message: 4096, max_state: 1024, max_unreliable: 1024 };
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let frag = Message::Fragment(Fragment { message: 1, index: 0, count: 2, total: 10, data: vec![1; 5] });
        let bytes = encode(&Header::default(), &frag);
        let err = link.receive(Channel::Control, &bytes, Duration::from_secs(9), framing, &limits);
        assert!(matches!(err, Err(Refused::Bad(WireError::Invalid(_)))));
        assert_eq!(link.last_heard, Duration::ZERO);
    }

    #[test]
    fn whole_enforces_per_channel_inbound_limits() {
        let limits = Limits::default();
        let framing = Framing::Whole { max_message: 4096, max_state: 100, max_unreliable: 100 };
        let mut link = Link::new(PeerId(1), Duration::ZERO, false, &limits);
        let bytes = encode(&Header::default(), &snapshot(120));
        assert!(matches!(
            link.receive(Channel::State, &bytes, Duration::from_secs(1), framing, &limits),
            Err(Refused::Bad(WireError::Limit("message size")))
        ));
        assert!(link.receive(Channel::Control, &bytes, Duration::from_secs(1), framing, &limits).is_ok());
    }
}

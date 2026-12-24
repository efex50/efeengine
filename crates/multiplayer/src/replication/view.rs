//! What one client has, for servers with a byte budget or an interest radius: a confirmed
//! baseline per entity instead of one per client, so that any entity can be left out of a
//! snapshot and sent later.
//!
//! The client acknowledges its newest applied snapshot together with a bit per earlier one. It
//! never applies a snapshot older than one it has applied, so a snapshot missing from an
//! acknowledgement is lost for good and what it carried is sent again.

use std::collections::{BTreeMap, VecDeque};

use efe_net_protocol::{EntityDelta, HEADER_LEN, seq_diff, seq_newer};
use efeengine_core::glam::Vec2;

use super::capture::Tracked;

/// Weights outside this range are clamped. Every waiting entity gains its weight each tick and
/// is served in order of the total, so a weight ratio bounds how much longer one waits.
const WEIGHT: (f32, f32) = (0.01, 100.0);
/// Snapshot payload bytes besides the lists, and the packet header.
const FIXED_BYTES: usize = HEADER_LEN + 4 + 2 + 8 + 2 + 2;
/// The smallest entity on the wire: an id, one removal.
const MIN_ENTITY_BYTES: usize = 8 + 2 + 4 + 2;

/// A tracked entity, with what does not depend on the client looked up once per tick.
pub(crate) struct Candidate<'a> {
    pub id: u64,
    pub tracked: &'a Tracked,
    pub latest: u32,
    pub position: Option<Vec2>,
}

struct Known {
    /// Acknowledgements of snapshots before this tick are about an earlier life of the entry.
    since: u32,
    /// The client has the entity as of this tick.
    acked: Option<u32>,
    /// Tick of the newest snapshot carrying it that is still unanswered.
    sent: Option<u32>,
    /// The client may have (parts of) it.
    seen: bool,
    /// It was despawned or left the interest radius, and the client is still to be told.
    leaving: bool,
    urgency: f32,
    /// The last tick it was in interest.
    listed: u32,
}

impl Known {
    fn new(since: u32) -> Self {
        Self { since, acked: None, sent: None, seen: false, leaving: false, urgency: 0.0, listed: since }
    }
}

struct Record {
    tick: u32,
    /// A full snapshot, which cannot be lost on the way.
    reliable: bool,
    entities: Vec<u64>,
    despawns: Vec<u64>,
}

/// What goes into one snapshot.
#[derive(Default)]
pub(crate) struct Selection {
    pub despawned: Vec<u64>,
    pub entities: Vec<EntityDelta>,
    /// Size of the snapshot packet, fragment headers not counted.
    pub bytes: usize,
}

pub(crate) struct Limits {
    pub budget: usize,
    pub max_entities: usize,
    pub expiry_ticks: u32,
}

#[derive(Default)]
pub(crate) struct PeerView {
    known: BTreeMap<u64, Known>,
    records: VecDeque<Record>,
    /// Newest snapshot the client confirmed.
    confirmed: Option<u32>,
    first: Option<u32>,
}

impl PeerView {
    /// The baseline tick of the next delta; `None`: the client needs a full snapshot first.
    pub fn baseline(&self) -> Option<u32> {
        self.confirmed.or(self.first)
    }

    /// The client applied snapshot `ack` and, for each set bit `i`, snapshot `ack - 1 - i`.
    pub fn ack(&mut self, ack: u32, bits: u32) {
        if self.confirmed.is_none_or(|c| seq_newer(ack, c)) {
            self.confirmed = Some(ack);
        }
        let mut i = 0;
        while i < self.records.len() {
            let age = seq_diff(ack, self.records[i].tick);
            if age < 0 {
                i += 1;
                continue;
            }
            let applied = age == 0 || (age <= 32 && bits & (1 << (age - 1)) != 0);
            if let Some(record) = self.records.remove(i) {
                self.resolve(&record, applied);
            }
        }
    }

    fn resolve(&mut self, record: &Record, applied: bool) {
        for id in &record.entities {
            let Some(k) = self.known.get_mut(id) else { continue };
            if k.leaving || seq_diff(record.tick, k.since) < 0 {
                continue;
            }
            if k.sent == Some(record.tick) || (applied && k.sent.is_some_and(|s| !seq_newer(s, record.tick))) {
                k.sent = None;
            }
            if applied && k.acked.is_none_or(|a| seq_newer(record.tick, a)) {
                k.acked = Some(record.tick);
            }
        }
        for id in &record.despawns {
            let Some(k) = self.known.get_mut(id) else { continue };
            if !k.leaving || seq_diff(record.tick, k.since) < 0 {
                continue;
            }
            if applied {
                self.known.remove(id);
            } else if k.sent == Some(record.tick) {
                k.sent = None;
            }
        }
    }

    /// Choose what snapshot `tick` carries. `candidates` are in id order; `weight` is asked for
    /// each and returns `None` for those outside the client's interest; it is told whether the
    /// client has the entity.
    pub fn select(
        &mut self,
        tick: u32,
        candidates: &[Candidate<'_>],
        schemas: &[u32],
        avatar: u64,
        mut weight: impl FnMut(&Candidate<'_>, bool) -> Option<f32>,
        limits: &Limits,
    ) -> Selection {
        // also bounds what a client that never acknowledges can pile up
        let mut i = 0;
        while i < self.records.len() {
            let r = &self.records[i];
            if r.reliable || seq_diff(tick, r.tick) <= limits.expiry_ticks as i32 {
                i += 1;
            } else if let Some(record) = self.records.remove(i) {
                self.resolve(&record, false);
            }
        }

        // (is the avatar, urgency, candidate)
        let mut waiting: Vec<(bool, f32, usize)> = Vec::new();
        for (index, c) in candidates.iter().enumerate() {
            let is_avatar = c.id == avatar;
            let present = self.known.get(&c.id).is_some_and(|k| !k.leaving);
            let w = weight(c, present);
            let w = if is_avatar { Some(WEIGHT.1) } else { w };
            let Some(w) = w else { continue };
            let w = if w.is_finite() { w.clamp(WEIGHT.0, WEIGHT.1) } else { WEIGHT.0 };
            let k = self.known.entry(c.id).or_insert_with(|| Known::new(tick));
            if k.leaving {
                *k = Known { seen: true, ..Known::new(tick) };
            }
            k.listed = tick;
            // The avatar is repeated until confirmed: every snapshot the client applies must
            // hold its current state, or reconciliation would compare against an old one.
            let have = match k.sent {
                Some(sent) if !is_avatar && k.acked.is_none_or(|a| seq_newer(sent, a)) => Some(sent),
                _ => k.acked,
            };
            if have.is_some_and(|h| !seq_newer(c.latest, h)) {
                k.urgency = 0.0;
                continue;
            }
            k.urgency += w;
            waiting.push((is_avatar, k.urgency, index));
        }
        self.known.retain(|_, k| {
            if k.listed != tick && !k.leaving {
                *k = Known { seen: k.seen, leaving: true, ..Known::new(tick) };
            }
            !k.leaving || k.seen
        });

        let mut out = Selection::default();
        let mut bytes = FIXED_BYTES;
        for (&id, k) in &self.known {
            if !k.leaving || k.sent.is_some() {
                continue;
            }
            let fits = bytes.saturating_add(8) <= limits.budget && out.despawned.len() < limits.max_entities;
            if fits || out.despawned.is_empty() {
                bytes += 8;
                out.despawned.push(id);
            }
        }

        waiting.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));
        let mut others = 0;
        for (is_avatar, _, index) in waiting {
            // full: nothing further down the list can fit either
            if others > 0 && (bytes.saturating_add(MIN_ENTITY_BYTES) > limits.budget || out.entities.len() >= limits.max_entities) {
                break;
            }
            let c = &candidates[index];
            let (t, id) = (c.tracked, c.id);
            let Some(k) = self.known.get_mut(&id) else { continue };
            // the client may hold components from before; say which ones are gone
            let replace = k.acked.is_none() && k.seen;
            let gone = || schemas.iter().copied().filter(|&s| !t.has(s));
            let size = t.wire_len(k.acked) + if replace { 4 * gone().count() } else { 0 };
            let fits = bytes.saturating_add(size) <= limits.budget && out.entities.len() < limits.max_entities;
            // one entity besides the avatar always goes, or one too big would wait for ever
            if !(fits || is_avatar || others == 0) {
                continue;
            }
            let Some(mut delta) = t.delta(id, k.acked) else { continue };
            if replace {
                delta.removed = gone().collect();
            }
            others += usize::from(!is_avatar);
            bytes += size;
            k.sent = Some(tick);
            k.seen = true;
            k.urgency = 0.0;
            out.entities.push(delta);
        }
        out.bytes = bytes;
        out
    }

    /// Remember what was sent, to be resolved by acknowledgements.
    pub fn sent(&mut self, tick: u32, reliable: bool, selection: &Selection) {
        if reliable {
            self.first = Some(tick);
        }
        for id in &selection.despawned {
            if let Some(k) = self.known.get_mut(id) {
                k.sent = Some(tick);
            }
        }
        if reliable || !selection.entities.is_empty() || !selection.despawned.is_empty() {
            self.records.push_back(Record {
                tick,
                reliable,
                entities: selection.entities.iter().map(|e| e.id).collect(),
                despawns: selection.despawned.clone(),
            });
        }
    }
}

//! Splitting messages larger than a packet, and putting them back together.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::header::{HEADER_LEN, Header};
use crate::limits::Limits;
use crate::message::{Message, encode};
use crate::wire::{Reader, WireError, Writer};

/// Payload bytes of a fragment before its data.
const FRAGMENT_PREFIX: usize = 4 + 2 + 2 + 4 + 2;

/// One piece of an encoded message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment {
    pub message: u32,
    pub index: u16,
    pub count: u16,
    /// Length of the whole message.
    pub total: u32,
    pub data: Vec<u8>,
}

impl Fragment {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.message);
        w.u16(self.index);
        w.u16(self.count);
        w.u32(self.total);
        w.blob(&self.data);
    }

    pub(crate) fn read(r: &mut Reader<'_>, limits: &Limits) -> Result<Self, WireError> {
        let (message, index, count, total) = (r.u32()?, r.u16()?, r.u16()?, r.u32()?);
        let data = r.blob(u16::MAX as usize, "fragment")?;
        if count == 0 || index >= count || data.is_empty() {
            return Err(WireError::Invalid("fragment"));
        }
        if total as usize > limits.max_reassembled {
            return Err(WireError::Limit("reassembled size"));
        }
        if count as u32 > total || data.len() > total as usize {
            return Err(WireError::Invalid("fragment sizes"));
        }
        Ok(Self { message, index, count, total, data: data.to_vec() })
    }
}

/// The packets carrying the encoded message `bytes`: itself if it fits in `max_packet`, else
/// fragments with the session and sequence numbers of `header` (sequence counting up).
/// `None` if it cannot be sent within the limits.
pub fn fragment(bytes: Vec<u8>, header: &Header, message_id: u32, max_packet: usize, limits: &Limits) -> Option<Vec<Vec<u8>>> {
    if bytes.len() > limits.max_reassembled {
        return None;
    }
    if bytes.len() <= max_packet {
        return Some(vec![bytes]);
    }
    let chunk = max_packet.checked_sub(HEADER_LEN + FRAGMENT_PREFIX).filter(|&c| c > 0)?.min(u16::MAX as usize);
    let count = u16::try_from(bytes.len().div_ceil(chunk)).ok()?;
    let total = bytes.len() as u32;
    Some(
        bytes
            .chunks(chunk)
            .enumerate()
            .map(|(i, data)| {
                let header = Header { sequence: header.sequence.wrapping_add(i as u32), ..*header };
                let f = Fragment { message: message_id, index: i as u16, count, total, data: data.to_vec() };
                encode(&header, &Message::Fragment(f))
            })
            .collect(),
    )
}

#[derive(Debug)]
struct Partial {
    message: u32,
    total: u32,
    count: u16,
    parts: BTreeMap<u16, Vec<u8>>,
    missing: usize,
    received: usize,
    started: Duration,
}

/// Reassembly state of one peer and channel. Memory grows only with data really received, is
/// bounded by `max_reassemblies * max_reassembled`, and expires.
#[derive(Debug, Default)]
pub struct Reassembler {
    partial: Vec<Partial>,
}

impl Reassembler {
    pub fn pending(&self) -> usize {
        self.partial.len()
    }

    pub fn expire(&mut self, now: Duration, limits: &Limits) {
        self.partial.retain(|p| now.saturating_sub(p.started) < limits.reassembly_timeout);
    }

    /// Add one fragment; returns the whole message once all of it is here. When every slot is
    /// taken the oldest reassembly is dropped for the new one (a lost fragment must not block
    /// the channel until it expires).
    pub fn push(&mut self, f: Fragment, now: Duration, limits: &Limits) -> Result<Option<Vec<u8>>, WireError> {
        if f.count == 0 || f.index >= f.count || f.data.is_empty() {
            return Err(WireError::Invalid("fragment"));
        }
        if f.total as usize > limits.max_reassembled {
            return Err(WireError::Limit("reassembled size"));
        }
        if f.count as u32 > f.total || f.data.len() > f.total as usize {
            return Err(WireError::Invalid("fragment sizes"));
        }
        if limits.max_reassemblies == 0 {
            return Err(WireError::Limit("reassemblies"));
        }
        self.expire(now, limits);
        let at = match self.partial.iter().position(|p| p.message == f.message) {
            Some(at) => at,
            None => {
                if self.partial.len() >= limits.max_reassemblies {
                    self.partial.remove(0);
                }
                let missing = f.count as usize;
                self.partial.push(Partial {
                    message: f.message,
                    total: f.total,
                    count: f.count,
                    parts: BTreeMap::new(),
                    missing,
                    received: 0,
                    started: now,
                });
                self.partial.len() - 1
            }
        };
        let p = &mut self.partial[at];
        if p.total != f.total || p.count != f.count {
            self.partial.remove(at);
            return Err(WireError::Invalid("fragment disagrees with its message"));
        }
        if p.parts.contains_key(&f.index) {
            return Ok(None);
        }
        let remaining_after = p.missing.saturating_sub(1);
        let Some(new_received) = p.received.checked_add(f.data.len()) else {
            self.partial.remove(at);
            return Err(WireError::Invalid("fragments exceed the message"));
        };
        if new_received.checked_add(remaining_after).is_none_or(|min_total| min_total > p.total as usize) {
            self.partial.remove(at);
            return Err(WireError::Invalid("fragments exceed the message"));
        }
        p.received = new_received;
        p.parts.insert(f.index, f.data);
        p.missing = remaining_after;
        if p.missing > 0 {
            return Ok(None);
        }
        let p = self.partial.remove(at);
        if p.received != p.total as usize {
            return Err(WireError::Invalid("fragments are shorter than the message"));
        }
        let mut out = Vec::with_capacity(p.total as usize);
        for part in p.parts.into_values() {
            out.extend_from_slice(&part);
        }
        Ok(Some(out))
    }
}

#![no_main]
//! A stream of fragment packets from one peer, each prefixed with its `u16` length and a byte of
//! elapsed time, fed to the reassembler.

use std::time::Duration;

use efe_net_protocol::{Limits, Message, Reassembler, decode};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Limits { max_reassembled: 1 << 16, ..Limits::default() };
    let mut reassembler = Reassembler::default();
    let mut now = Duration::ZERO;
    let mut rest = data;
    while let Some(([lo, hi, dt], tail)) = rest.split_first_chunk::<3>() {
        let len = usize::from(u16::from_le_bytes([*lo, *hi])).min(tail.len());
        let (packet, tail) = tail.split_at(len);
        rest = tail;
        now += Duration::from_millis(u64::from(*dt) * 50);
        if let Ok((_, Message::Fragment(fragment))) = decode(packet, &limits) {
            let total = fragment.total as usize;
            if let Ok(Some(message)) = reassembler.push(fragment, now, &limits) {
                assert_eq!(message.len(), total);
                let _ = decode(&message, &limits);
            }
        }
        assert!(reassembler.pending() <= limits.max_reassemblies);
    }
});

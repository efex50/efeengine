#![no_main]
//! Whole packets as they come off the wire, with and without the room envelope. What decodes
//! must encode back to the same bytes.

use efe_net_protocol::{Limits, decode, encode, unwrap_room};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let packet = unwrap_room(data).map_or(data, |(_, packet)| packet);
    if let Ok((header, message)) = decode(packet, &Limits::default()) {
        assert_eq!(encode(&header, &message), packet);
    }
});

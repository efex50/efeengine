#![no_main]
//! Message payloads behind a valid header: the first byte is the kind, the rest the payload, so
//! the handshake, snapshot and delta decoders are reached without guessing magic and length.
//! Component data of snapshots is then run through a schema codec.

use efe_net_protocol::{FieldKind, FieldSpec, Limits, Message, Schema, decode, encode};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&kind, payload)) = data.split_first() else { return };
    let mut packet = b"EFEN\x01\x00".to_vec();
    packet.extend([kind, 0]);
    packet.extend([0; 24]);
    packet.extend((payload.len() as u32).to_le_bytes());
    packet.extend(payload);
    let limits = Limits::default();
    let Ok((header, message)) = decode(&packet, &limits) else { return };
    assert_eq!(encode(&header, &message), packet);
    if let Message::Snapshot(s) | Message::Delta(s) = message {
        let schema = schema();
        for c in s.entities.iter().flat_map(|e| &e.components) {
            if let Ok(value) = schema.decode(&c.data, |id| id) {
                assert_eq!(schema.encode(&value, |h| h).as_deref(), Ok(c.data.as_slice()));
                let _ = schema.lerp(&c.data, &c.data, 0.5);
            }
        }
    }
});

/// One field of every kind.
fn schema() -> Schema {
    use FieldKind::*;
    let mut offset = 0;
    let fields = [U8, I8, U16, I16, U32, I32, U64, I64, F32, F64, Bool, Entity]
        .into_iter()
        .map(|kind| {
            let field = FieldSpec { name: String::new(), kind, count: 1, offset };
            offset += kind.size() as u32;
            field
        })
        .collect();
    Schema::new("all", offset as usize, fields).expect("fields fit")
}

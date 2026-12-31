use std::time::Duration;

use efe_net_protocol::*;

const H: Header = Header { session: 0x0102_0304_0506_0708, sequence: 9, ack: 10, tick: 11, baseline: 12 };

fn samples() -> Vec<Message> {
    let snapshot = Snapshot {
        newest_input: 40,
        input_margin: -2,
        avatar: 7,
        despawned: vec![3, 4],
        entities: vec![EntityDelta {
            id: 7,
            removed: vec![0xAABB_CCDD],
            components: vec![ComponentData { schema: 5, data: vec![1, 2, 3] }],
        }],
    };
    vec![
        Message::Hello { schema_hash: 42, game: "g".into() },
        Message::Welcome { client: 1, schema_hash: 42, tick_rate: 60, scene: "arena".into(), content: vec![[9; 32]] },
        Message::Reject { reason: Reason::Schema },
        Message::Snapshot(snapshot.clone()),
        Message::Delta(snapshot),
        Message::Input { inputs: vec![vec![1], vec![], vec![2, 3]] },
        Message::Ack,
        Message::Disconnect { reason: Reason::Quit },
        Message::Fragment(Fragment { message: 3, index: 0, count: 2, total: 8, data: vec![1, 2, 3, 4] }),
        Message::RoomJoin { game: "g".into(), target: JoinTarget::AnyOrCreate { kind: "k".into(), scene: "s".into() } },
        Message::RoomJoined { epoch: 5, room: 6, kind: "k".into(), scene: "s".into() },
        Message::RoomRefused { reason: RoomReason::UnknownScene },
        Message::RoomClosed { epoch: 5, reason: RoomReason::Crashed },
        Message::RoomLeave { epoch: 5 },
    ]
}

fn header_bytes(kind: u8, len: u8) -> Vec<u8> {
    let mut v = b"EFEN".to_vec();
    v.extend([1, 0, kind, 0]);
    v.extend([8, 7, 6, 5, 4, 3, 2, 1]);
    v.extend([9, 0, 0, 0, 10, 0, 0, 0, 11, 0, 0, 0, 12, 0, 0, 0]);
    v.extend([len, 0, 0, 0]);
    v
}

#[test]
fn golden_vectors() {
    let golden = |m: &Message, kind: u8, payload: &[u8]| {
        let mut want = header_bytes(kind, payload.len() as u8);
        want.extend_from_slice(payload);
        assert_eq!(encode(&H, m), want, "{m:?}");
        assert_eq!(decode(&want, &Limits::default()), Ok((H, m.clone())));
    };
    let s = samples();
    golden(&s[0], 1, &[42, 0, 0, 0, 0, 0, 0, 0, 1, 0, b'g']);
    let mut welcome = vec![1, 0, 0, 0, 0, 0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 60, 0, 5, 0];
    welcome.extend(b"arena");
    welcome.extend([1, 0]);
    welcome.extend([9; 32]);
    golden(&s[1], 2, &welcome);
    golden(&s[2], 3, &[3]);
    let snapshot: &[u8] = &[
        40, 0, 0, 0, // newest input
        0xFE, 0xFF, // margin
        7, 0, 0, 0, 0, 0, 0, 0, // avatar
        2, 0, 3, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, // despawns
        1, 0, // entities
        7, 0, 0, 0, 0, 0, 0, 0, // id
        1, 0, 0xDD, 0xCC, 0xBB, 0xAA, // removed
        1, 0, 5, 0, 0, 0, 3, 0, 1, 2, 3, // components
    ];
    golden(&s[3], 4, snapshot);
    golden(&s[4], 5, snapshot);
    golden(&s[5], 6, &[3, 0, 1, 0, 1, 0, 0, 2, 0, 2, 3]);
    golden(&s[6], 7, &[]);
    golden(&s[7], 8, &[1]);
    golden(&s[8], 9, &[3, 0, 0, 0, 0, 0, 2, 0, 8, 0, 0, 0, 4, 0, 1, 2, 3, 4]);
    golden(&s[9], 10, &[1, 0, b'g', 4, 1, 0, b'k', 1, 0, b's']);
    golden(&s[10], 11, &[5, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0, 1, 0, b'k', 1, 0, b's']);
    golden(&s[11], 12, &[4]);
    golden(&s[12], 13, &[5, 0, 0, 0, 11]);
    golden(&s[13], 14, &[5, 0, 0, 0]);
}

#[test]
fn every_truncation_and_extension_fails() {
    let limits = Limits::default();
    for m in samples() {
        let bytes = encode(&H, &m);
        for n in (0..bytes.len()).step_by(if cfg!(miri) { 37 } else { 1 }) {
            assert!(decode(&bytes[..n], &limits).is_err(), "{m:?} cut to {n}");
        }
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(decode(&long, &limits), Err(WireError::Trailing));
    }
}

#[test]
fn rejects_bad_header_and_values() {
    let limits = Limits::default();
    let good = encode(&H, &Message::Ack);
    let with = |at: usize, v: u8| {
        let mut b = good.clone();
        b[at] = v;
        decode(&b, &limits).unwrap_err()
    };
    assert_eq!(with(0, b'X'), WireError::BadMagic);
    assert_eq!(with(4, 2), WireError::UnsupportedVersion(2));
    assert_eq!(with(6, 200), WireError::UnknownKind(200));
    assert_eq!(with(7, 1), WireError::Invalid("flags"));
    // huge payload length
    assert_eq!(with(35, 0xFF), WireError::Truncated);
}

#[test]
fn counts_over_the_limits_are_refused() {
    let limits = Limits { max_inputs: 2, max_input_len: 4, max_component_len: 2, max_entities: 1, ..Limits::default() };
    let over = |m: Message| decode(&encode(&H, &m), &limits).unwrap_err();
    assert_eq!(over(Message::Input { inputs: vec![vec![]; 3] }), WireError::Limit("inputs"));
    assert_eq!(over(Message::Input { inputs: vec![vec![0; 5]] }), WireError::Limit("input"));
    assert_eq!(over(Message::Snapshot(Snapshot { despawned: vec![1, 2], ..Default::default() })), WireError::Limit("despawns"));
    let big = EntityDelta { id: 1, removed: vec![], components: vec![ComponentData { schema: 1, data: vec![0; 3] }] };
    assert_eq!(over(Message::Delta(Snapshot { entities: vec![big], ..Default::default() })), WireError::Limit("component"));
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn bytes(&mut self, max: usize) -> Vec<u8> {
        (0..self.below(max + 1)).map(|_| self.next() as u8).collect()
    }
}

fn random_message(r: &mut Rng) -> Message {
    let snapshot = |r: &mut Rng| Snapshot {
        newest_input: r.next() as u32,
        input_margin: r.next() as i16,
        avatar: r.next(),
        despawned: (0..r.below(5)).map(|_| r.next()).collect(),
        entities: (0..r.below(5))
            .map(|_| EntityDelta {
                id: r.next() | 1,
                removed: (0..r.below(4)).map(|_| r.next() as u32).collect(),
                components: (0..r.below(4)).map(|_| ComponentData { schema: r.next() as u32, data: r.bytes(40) }).collect(),
            })
            .collect(),
    };
    match r.below(5) {
        0 => Message::Snapshot(snapshot(r)),
        1 => Message::Delta(snapshot(r)),
        2 => Message::Input { inputs: (0..r.below(8)).map(|_| r.bytes(20)).collect() },
        3 => Message::Welcome { client: r.next(), schema_hash: r.next(), tick_rate: 30, scene: "s".into(), content: vec![] },
        _ => Message::Hello { schema_hash: r.next(), game: "x".repeat(r.below(20)) },
    }
}

#[test]
fn random_round_trips_and_mutations_never_panic() {
    let limits = Limits::default();
    let mut r = Rng(0x1234_5678);
    for _ in 0..3000 {
        let m = random_message(&mut r);
        let header = Header { session: r.next(), sequence: r.next() as u32, ack: 1, tick: 2, baseline: 3 };
        let mut bytes = encode(&header, &m);
        assert_eq!(decode(&bytes, &limits), Ok((header, m)));
        for _ in 0..=r.below(8) {
            let at = r.below(bytes.len());
            bytes[at] = r.next() as u8;
        }
        let _ = decode(&bytes, &limits);
        let _ = decode(&r.bytes(200), &limits);
        // arbitrary payload behind a valid header, so the body parsers are reached
        let mut packet = encode(&header, &Message::Ack);
        let body = r.bytes(120);
        packet[6] = 1 + r.below(9) as u8;
        packet[32] = body.len() as u8;
        packet.extend(body);
        let _ = decode(&packet, &limits);
    }
}

#[test]
fn sequence_arithmetic_wraps() {
    assert!(seq_newer(1, 0));
    assert!(seq_newer(2, u32::MAX - 2));
    assert!(!seq_newer(u32::MAX - 2, 2));
    assert!(!seq_newer(5, 5));
    assert_eq!(seq_diff(2, u32::MAX), 3);

    let mut w = ReplayWindow::default();
    assert!(w.accept(u32::MAX - 1));
    assert!(!w.accept(u32::MAX - 1));
    assert!(w.accept(3), "newer across the wrap");
    assert!(w.accept(u32::MAX), "older but unseen");
    assert!(!w.accept(u32::MAX));
    assert!(w.accept(1000));
    assert!(!w.accept(3), "fell out of the window");
}

fn big_message() -> Vec<u8> {
    encode(&H, &Message::Input { inputs: (0..16).map(|i| vec![i; 256]).collect() })
}

fn fragments_of(bytes: &[u8], id: u32) -> Vec<Fragment> {
    let limits = Limits::default();
    fragment(bytes.to_vec(), &H, id, 600, &limits)
        .unwrap()
        .into_iter()
        .map(|p| {
            assert!(p.len() <= 600);
            match decode(&p, &limits).unwrap().1 {
                Message::Fragment(f) => f,
                m => panic!("{m:?}"),
            }
        })
        .collect()
}

#[test]
fn fragments_reassemble_in_any_order_and_expire() {
    let limits = Limits::default();
    let bytes = big_message();
    let mut parts = fragments_of(&bytes, 1);
    assert!(parts.len() > 3);
    parts.reverse();
    let mut r = Reassembler::default();
    let at = Duration::from_secs(1);
    let last = parts.pop().unwrap();
    for p in &parts {
        assert_eq!(r.push(p.clone(), at, &limits), Ok(None));
        assert_eq!(r.push(p.clone(), at, &limits), Ok(None), "duplicate");
    }
    assert_eq!(r.push(last.clone(), at, &limits), Ok(Some(bytes.clone())));
    assert_eq!(r.pending(), 0);

    r.push(last, at, &limits).unwrap();
    r.expire(at + Duration::from_secs(5), &limits);
    assert_eq!(r.pending(), 0);
}

#[test]
fn reassembly_limits() {
    let limits = Limits::default();
    let mut r = Reassembler::default();
    for id in 0..10 {
        r.push(fragments_of(&big_message(), id).remove(0), Duration::ZERO, &limits).unwrap();
        assert!(r.pending() <= 2);
    }
    let lie = Fragment { message: 99, index: 0, count: 2, total: 4, data: vec![0; 3] };
    r.push(lie.clone(), Duration::ZERO, &limits).unwrap();
    assert!(r.push(Fragment { index: 1, ..lie.clone() }, Duration::ZERO, &limits).is_err(), "more data than announced");

    let huge = Message::Fragment(Fragment { total: 3 << 20, ..lie });
    assert_eq!(decode(&encode(&H, &huge), &limits), Err(WireError::Limit("reassembled size")));
    assert_eq!(fragment(vec![0; 3 << 20], &H, 1, 1200, &limits), None);
}

#[test]
fn reassembler_enforces_remaining_bytes_and_zero_limit() {
    let mut r = Reassembler::default();
    let limits = Limits::default();
    // 3 fragments totaling 4 bytes: fragment 0 carries 3 bytes, leaving 1 byte for 2 missing
    // fragments (impossible since every fragment must be non-empty).
    let f0 = Fragment { message: 7, index: 0, count: 3, total: 4, data: vec![1, 2, 3] };
    assert_eq!(r.push(f0, Duration::ZERO, &limits), Err(WireError::Invalid("fragments exceed the message")));
    assert_eq!(r.pending(), 0);

    // Sparse huge count stores only the received fragment without preallocating 65k slots.
    let sparse = Fragment { message: 8, index: 65534, count: 65535, total: 65535, data: vec![42] };
    assert_eq!(r.push(sparse, Duration::ZERO, &limits), Ok(None));
    assert_eq!(r.pending(), 1);

    let zero = Limits { max_reassemblies: 0, ..Limits::default() };
    let one = Fragment { message: 9, index: 0, count: 1, total: 1, data: vec![1] };
    assert_eq!(r.push(one, Duration::ZERO, &zero), Err(WireError::Limit("reassemblies")));
}

#[test]
fn decode_enforces_message_and_packet_size_limits() {
    let snap = Message::Snapshot(Snapshot { despawned: vec![1, 2, 3, 4, 5, 6, 7, 8], ..Default::default() });
    let bytes = encode(&H, &snap);
    let tight = Limits { max_reassembled: bytes.len() - 1, ..Limits::default() };
    assert_eq!(decode(&bytes, &tight), Err(WireError::Limit("reassembled size")));
    let exact = Limits { max_reassembled: bytes.len(), ..Limits::default() };
    assert_eq!(decode(&bytes, &exact), Ok((H, snap)));

    let frag = Message::Fragment(Fragment { message: 1, index: 0, count: 2, total: 100, data: vec![1; 50] });
    let frag_bytes = encode(&H, &frag);
    let tight_pkt = Limits { max_message: frag_bytes.len() - 1, ..Limits::default() };
    assert_eq!(decode(&frag_bytes, &tight_pkt), Err(WireError::Limit("packet size")));
    let exact_pkt = Limits { max_message: frag_bytes.len(), ..Limits::default() };
    assert_eq!(decode(&frag_bytes, &exact_pkt), Ok((H, frag)));
}

#[test]
fn schema_codec_uses_fields_not_memory() {
    // a u8, 3 bytes of padding, two f32, an entity and a bool
    let field = |name: &str, kind, count, offset| FieldSpec { name: name.into(), kind, count, offset };
    let s = Schema::new(
        "S",
        32,
        vec![
            field("a", FieldKind::U8, 1, 0),
            field("v", FieldKind::F32, 2, 4),
            field("e", FieldKind::Entity, 1, 16),
            field("b", FieldKind::Bool, 1, 24),
        ],
    )
    .unwrap();
    assert_eq!(s.wire_len(), 1 + 8 + 8 + 1);
    let mut value = [0xEE_u8; 32];
    value[0] = 5;
    value[4..8].copy_from_slice(&1.5f32.to_ne_bytes());
    value[8..12].copy_from_slice(&(-2.0f32).to_ne_bytes());
    value[16..24].copy_from_slice(&111u64.to_ne_bytes());
    value[24] = 1;
    let wire = s.encode(&value, |bits| bits + 1).unwrap();
    assert_eq!(wire, [5, 0, 0, 0xC0, 0x3F, 0, 0, 0, 0xC0, 112, 0, 0, 0, 0, 0, 0, 0, 1], "no padding byte leaks");
    let back = s.decode(&wire, |id| id - 1).unwrap();
    assert_eq!(s.encode(&back, |bits| bits + 1).unwrap(), wire);
    assert_eq!(back[1..4], [0, 0, 0]);

    let mut nan = wire.clone();
    nan[1..5].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(s.decode(&nan, |x| x), Err(WireError::Invalid("non-finite float")));
    let mut two = wire.clone();
    two[17] = 2;
    assert_eq!(s.decode(&two, |x| x), Err(WireError::Invalid("bool")));
    assert!(s.decode(&wire[1..], |x| x).is_err());
    assert!(Schema::new("bad", 4, vec![field("x", FieldKind::U64, 1, 0)]).is_err());

    let mut moved = wire.clone();
    moved[1..5].copy_from_slice(&3.5f32.to_le_bytes());
    let mid = s.lerp(&wire, &moved, 0.5);
    assert_eq!(f32::from_le_bytes(mid[1..5].try_into().unwrap()), 2.5);
}

#[test]
fn room_targets_and_envelope() {
    let targets = [
        (JoinTarget::Id(7), vec![1, 7, 0, 0, 0, 0, 0, 0, 0]),
        (JoinTarget::Any { kind: "k".into() }, vec![2, 1, 0, b'k']),
        (JoinTarget::Create { kind: "k".into(), scene: "s".into() }, vec![3, 1, 0, b'k', 1, 0, b's']),
    ];
    for (target, bytes) in targets {
        let m = Message::RoomJoin { game: String::new(), target };
        let packet = encode(&H, &m);
        assert_eq!(packet[HEADER_LEN + 2..], bytes[..]);
        assert_eq!(decode(&packet, &Limits::default()), Ok((H, m)));
    }
    let limits = Limits { max_room_kind: 2, ..Limits::default() };
    let long = Message::RoomJoin { game: "g".into(), target: JoinTarget::Any { kind: "abc".into() } };
    assert_eq!(decode(&encode(&H, &long), &limits), Err(WireError::Limit("room kind")));
    let mut bad = encode(&H, &Message::RoomJoin { game: String::new(), target: JoinTarget::Id(0) });
    bad[HEADER_LEN + 2] = 9;
    assert_eq!(decode(&bad, &Limits::default()), Err(WireError::Invalid("join target")));

    assert_eq!(wrap_room(0x0403_0201, b"xy"), b"EFER\x01\x02\x03\x04xy");
    assert_eq!(unwrap_room(b"EFER\x01\x02\x03\x04xy"), Some((0x0403_0201, &b"xy"[..])));
    assert_eq!(unwrap_room(b"EFER\x01"), None);
    assert_eq!(unwrap_room(b"EFEN\x01\x02\x03\x04"), None);
}

/// Seed corpora of `crates/net-protocol/fuzz`: `EFE_FUZZ_SEEDS=crates/net-protocol/fuzz/seeds
/// cargo test -p efe-net-protocol -- --ignored write_fuzz_seeds` (absolute path).
#[test]
#[ignore = "writes files; run by hand when the wire format changes"]
#[allow(clippy::disallowed_methods)] // a developer tool, not the protocol
fn write_fuzz_seeds() {
    let root = std::path::PathBuf::from(std::env::var_os("EFE_FUZZ_SEEDS").expect("EFE_FUZZ_SEEDS"));
    let write = |target: &str, name: String, bytes: &[u8]| {
        std::fs::create_dir_all(root.join(target)).unwrap();
        std::fs::write(root.join(target).join(name), bytes).unwrap();
    };
    for message in samples() {
        let packet = encode(&H, &message);
        let kind = message.kind() as u8;
        write("packet", format!("kind{kind}"), &packet);
        let mut payload = vec![kind];
        payload.extend(&packet[HEADER_LEN..]);
        write("payload", format!("kind{kind}"), &payload);
    }
    write("packet", "room".into(), &wrap_room(5, &encode(&H, &Message::Ack)));
    let mut stream = Vec::new();
    for packet in fragment(big_message(), &H, 1, 400, &Limits::default()).unwrap() {
        stream.extend((packet.len() as u16).to_le_bytes());
        stream.push(1);
        stream.extend(packet);
    }
    write("reassemble", "stream".into(), &stream);
}

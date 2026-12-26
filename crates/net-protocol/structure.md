# efe-net-protocol

The multiplayer wire format. Pure: no engine, ECS or network dependency, `forbid(unsafe_code)`.

| file | contents |
|---|---|
| `src/header.rs` | fixed 36-byte header (magic `EFEN`, version, kind, session, sequence, ack, tick, baseline, payload length) |
| `src/message.rs` | `Message` (hello, welcome, reject, snapshot, delta, input, ack, disconnect, fragment, room join / joined / refused / closed / leave), `encode` / `decode` |
| `src/room.rs` | `JoinTarget`, `RoomReason` and the `EFER` envelope (magic, `u32` epoch) around a room session's packets |
| `src/schema.rs` | `Schema`: explicit field codec of a component (little-endian, no padding, finite floats, entity ids translated) |
| `src/fragment.rs` | `fragment` and `Reassembler` (bounded, expiring) |
| `src/seq.rs` | wrapping sequence arithmetic and the replay window |
| `src/limits.rs` | `Limits`: every bound on untrusted traffic, with the design's defaults |
| `src/wire.rs` | checked little-endian `Reader` / `Writer`, `WireError` |

Rules for decoders: never panic; check a count against its limit and against the bytes that are
there before allocating. A format change needs a new `PROTOCOL_VERSION` and new golden vectors
(`tests/protocol.rs`).

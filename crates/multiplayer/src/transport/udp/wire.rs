//! The datagram format. All integers are little endian.
//!
//! ```text
//! every datagram   "EU", version, kind, connection id (u64; 0 during the handshake)
//! Hello            nonce u64, zeros up to 64 bytes
//! Challenge        nonce u64, time u64, cookie [16]
//! Response         nonce u64, time u64, cookie [16], zeros up to 64 bytes
//! Accept           nonce u64
//! Data             channel u8, ack u32, ack bits u64, sequence u32, payload
//! Bye              nothing
//! ```

pub const MAX_DATAGRAM: usize = 1200;
const MAGIC: [u8; 2] = *b"EU";
const VERSION: u8 = 1;
pub const HEADER: usize = 12;
pub const DATA_HEADER: usize = HEADER + 17;
pub const MAX_PAYLOAD: usize = MAX_DATAGRAM - DATA_HEADER;
/// Requests are padded to this, so that no handshake reply is larger than what asked for it.
pub const HANDSHAKE_LEN: usize = 64;

const HELLO: u8 = 1;
const CHALLENGE: u8 = 2;
const RESPONSE: u8 = 3;
const ACCEPT: u8 = 4;
const DATA: u8 = 5;
const BYE: u8 = 6;

/// The channel byte of a datagram that only acknowledges.
pub const ACK_ONLY: u8 = 3;

pub type Cookie = [u8; 16];

#[derive(Debug)]
pub enum Packet<'a> {
    Hello { nonce: u64 },
    Challenge { nonce: u64, issued: u64, cookie: Cookie },
    Response { nonce: u64, issued: u64, cookie: Cookie },
    Accept { id: u64, nonce: u64 },
    Data { id: u64, channel: u8, ack: u32, bits: u64, seq: u32, payload: &'a [u8] },
    Bye { id: u64 },
}

fn take<const N: usize>(data: &mut &[u8]) -> Option<[u8; N]> {
    let (head, rest) = data.split_first_chunk::<N>()?;
    *data = rest;
    Some(*head)
}

/// `None` for anything that is not exactly one of the packets above.
pub fn parse(mut data: &[u8]) -> Option<Packet<'_>> {
    let len = data.len();
    let d = &mut data;
    if len > MAX_DATAGRAM || take::<2>(d)? != MAGIC || take::<1>(d)? != [VERSION] {
        return None;
    }
    let [kind] = take::<1>(d)?;
    let id = u64::from_le_bytes(take(d)?);
    let u64_of = |d: &mut &[u8]| take::<8>(d).map(u64::from_le_bytes);
    Some(match kind {
        HELLO if len == HANDSHAKE_LEN => Packet::Hello { nonce: u64_of(d)? },
        CHALLENGE if len == HEADER + 32 => Packet::Challenge { nonce: u64_of(d)?, issued: u64_of(d)?, cookie: take(d)? },
        RESPONSE if len == HANDSHAKE_LEN => Packet::Response { nonce: u64_of(d)?, issued: u64_of(d)?, cookie: take(d)? },
        ACCEPT if len == HEADER + 8 => Packet::Accept { id, nonce: u64_of(d)? },
        DATA => {
            let [channel] = take::<1>(d)?;
            let ack = u32::from_le_bytes(take(d)?);
            let bits = u64_of(d)?;
            let seq = u32::from_le_bytes(take(d)?);
            Packet::Data { id, channel, ack, bits, seq, payload: d }
        }
        BYE if len == HEADER => Packet::Bye { id },
        _ => return None,
    })
}

fn header(kind: u8, id: u64, capacity: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&[VERSION, kind]);
    out.extend_from_slice(&id.to_le_bytes());
    out
}

pub fn hello(nonce: u64) -> Vec<u8> {
    let mut out = header(HELLO, 0, HANDSHAKE_LEN);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.resize(HANDSHAKE_LEN, 0);
    out
}

fn cookie_packet(kind: u8, nonce: u64, issued: u64, cookie: &Cookie) -> Vec<u8> {
    let mut out = header(kind, 0, HANDSHAKE_LEN);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&issued.to_le_bytes());
    out.extend_from_slice(cookie);
    out
}

pub fn challenge(nonce: u64, issued: u64, cookie: &Cookie) -> Vec<u8> {
    cookie_packet(CHALLENGE, nonce, issued, cookie)
}

pub fn response(nonce: u64, issued: u64, cookie: &Cookie) -> Vec<u8> {
    let mut out = cookie_packet(RESPONSE, nonce, issued, cookie);
    out.resize(HANDSHAKE_LEN, 0);
    out
}

pub fn accept(id: u64, nonce: u64) -> Vec<u8> {
    let mut out = header(ACCEPT, id, HEADER + 8);
    out.extend_from_slice(&nonce.to_le_bytes());
    out
}

pub fn data(id: u64, channel: u8, (ack, bits): (u32, u64), seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = header(DATA, id, DATA_HEADER + payload.len());
    out.push(channel);
    out.extend_from_slice(&ack.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn bye(id: u64) -> Vec<u8> {
    header(BYE, id, HEADER)
}

//! Ogg container demuxer over in-memory bytes: pages (with CRC check and resync), packets assembled
//! across pages, and a page index for seeking. Pure Rust, no unsafe.
//!
//! One logical stream is demuxed: the serial of the first BOS page. Pages of other serials are skipped
//! and the stream ends at its EOS page, so chained Ogg (a second stream after EOS) is not supported:
//! only the first link plays. Multiplexed files (video + audio) work by serial selection later.

use std::collections::VecDeque;

const CAPTURE: &[u8; 4] = b"OggS";
/// Fixed part of a page header, up to and including the segment count.
const FIXED_HEADER: usize = 27;

const FLAG_CONTINUED: u8 = 1;
const FLAG_BOS: u8 = 2;
const FLAG_EOS: u8 = 4;

/// Ogg's CRC-32: polynomial 0x04c11db7, MSB first, no reflection, init 0, no final xor.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = (crc << 8) ^ CRC_TABLE[((crc >> 24) as u8 ^ b) as usize];
    }
    crc
}

/// One valid page. `lacing` is the segment table, `body` the concatenated segments.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    pub header_type: u8,
    /// Granule position; `-1` when no packet ends on this page.
    pub granule: i64,
    pub serial: u32,
    pub sequence: u32,
    pub lacing: &'a [u8],
    pub body: &'a [u8],
    /// Total size in bytes (header + body).
    pub len: usize,
}

impl Page<'_> {
    /// The first packet on this page continues from the previous page.
    pub fn continued(&self) -> bool {
        self.header_type & FLAG_CONTINUED != 0
    }
    pub fn bos(&self) -> bool {
        self.header_type & FLAG_BOS != 0
    }
    pub fn eos(&self) -> bool {
        self.header_type & FLAG_EOS != 0
    }
}

/// Parses a page at the start of `data`; `None` if it is not a complete page with a good CRC.
pub fn parse_page(data: &[u8]) -> Option<Page<'_>> {
    if data.len() < FIXED_HEADER || &data[..4] != CAPTURE || data[4] != 0 {
        return None;
    }
    let header_len = FIXED_HEADER + data[26] as usize;
    let lacing = data.get(FIXED_HEADER..header_len)?;
    let len = header_len + lacing.iter().map(|&l| l as usize).sum::<usize>();
    let page = data.get(..len)?;
    let stored = u32::from_le_bytes(page[22..26].try_into().ok()?);
    let crc = crc_update(crc_update(crc_update(0, &page[..22]), &[0; 4]), &page[26..]);
    if crc != stored {
        return None;
    }
    Some(Page {
        header_type: page[5],
        granule: i64::from_le_bytes(page[6..14].try_into().ok()?),
        serial: u32::from_le_bytes(page[14..18].try_into().ok()?),
        sequence: u32::from_le_bytes(page[18..22].try_into().ok()?),
        lacing,
        body: &page[header_len..],
        len,
    })
}

/// The first valid page at or after byte `from`, with its offset. Bytes that are not a valid page
/// (garbage, a corrupted page) are skipped by scanning for the next "OggS".
pub fn find_page(data: &[u8], from: usize) -> Option<(usize, Page<'_>)> {
    let mut at = from;
    loop {
        at += data.get(at..)?.windows(4).position(|w| w == CAPTURE)?;
        if let Some(page) = parse_page(&data[at..]) {
            return Some((at, page));
        }
        at += 1;
    }
}

/// A packet and, when it is the last one finished on its page, that page's granule position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub data: Vec<u8>,
    /// Granule position after this packet; set only on the last packet that ends on a page.
    pub page_end_granule: Option<u64>,
}

/// Assembles the packets of one logical stream, page after page.
///
/// Holds no data itself: every call is given the same bytes, so the owner can keep them in an `Arc`.
#[derive(Debug, Default)]
pub struct PacketReader {
    serial: Option<u32>,
    /// Next byte to scan for a page.
    pos: usize,
    /// A packet that continues on the next page.
    partial: Option<Vec<u8>>,
    last_sequence: Option<u32>,
    queue: VecDeque<Packet>,
    finished: bool,
}

impl PacketReader {
    /// Selects the stream of the first BOS page it meets.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads stream `serial` starting at the page at byte `offset` (a non-continued page).
    pub fn resume(serial: u32, offset: usize) -> Self {
        Self {
            serial: Some(serial),
            pos: offset,
            ..Self::default()
        }
    }

    /// The selected stream's serial (known after the first BOS page was read).
    pub fn serial(&self) -> Option<u32> {
        self.serial
    }

    /// Byte offset of the next unread page.
    pub fn offset(&self) -> usize {
        self.pos
    }

    /// No buffered packets and no half-assembled packet: `offset()` is a clean place to resume.
    pub fn at_page_boundary(&self) -> bool {
        self.queue.is_empty() && self.partial.is_none()
    }

    /// Continues reading at the page starting at byte `offset` (must not be a continued page).
    pub fn seek_to(&mut self, offset: usize) {
        self.pos = offset;
        self.partial = None;
        self.last_sequence = None;
        self.queue.clear();
        self.finished = false;
    }

    pub fn next_packet(&mut self, data: &[u8]) -> Option<Packet> {
        loop {
            if let Some(packet) = self.queue.pop_front() {
                return Some(packet);
            }
            if self.finished {
                return None;
            }
            self.read_page(data);
        }
    }

    fn read_page(&mut self, data: &[u8]) {
        let Some((at, page)) = find_page(data, self.pos) else {
            self.finished = true;
            return;
        };
        self.pos = at + page.len;
        match self.serial {
            None if !page.bos() => return,
            None => self.serial = Some(page.serial),
            Some(serial) if serial != page.serial => return,
            Some(_) => {}
        }
        // A lost page (CRC failure) breaks the packet that spans it.
        if self
            .last_sequence
            .is_some_and(|s| page.sequence != s.wrapping_add(1))
            || !page.continued()
        {
            self.partial = None;
        }
        self.last_sequence = Some(page.sequence);

        let queued = self.queue.len();
        // The tail of a packet whose start was lost has nothing to attach to: drop it.
        let mut skipping = page.continued() && self.partial.is_none();
        let mut body = page.body;
        for &lace in page.lacing {
            let (chunk, rest) = body.split_at(lace as usize);
            body = rest;
            if skipping {
                skipping = lace == 255;
                continue;
            }
            self.partial
                .get_or_insert_with(Vec::new)
                .extend_from_slice(chunk);
            if lace < 255 {
                let data = self.partial.take().unwrap_or_default();
                self.queue.push_back(Packet {
                    data,
                    page_end_granule: None,
                });
            }
        }
        if self.queue.len() > queued
            && let Ok(granule) = u64::try_from(page.granule)
            && let Some(last) = self.queue.back_mut()
        {
            last.page_end_granule = Some(granule);
        }
        self.finished |= page.eos();
    }
}

/// One page of the demuxed stream, for seeking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageEntry {
    pub offset: usize,
    /// `None` when no packet ends on the page (granule -1, all 0xFF bytes).
    pub granule: Option<u64>,
    /// The first packet continues from the previous page (not a place to start decoding).
    pub continued: bool,
    /// Granule position at the start of this page: that of the nearest earlier page with one, else 0.
    pub prev_granule: u64,
}

/// Index of the pages of stream `serial` from byte `from` up to its EOS page.
pub fn index_pages(data: &[u8], serial: u32, from: usize) -> Vec<PageEntry> {
    let mut pages = Vec::new();
    let mut pos = from;
    let mut prev_granule = 0;
    while let Some((at, page)) = find_page(data, pos) {
        pos = at + page.len;
        if page.serial != serial {
            continue;
        }
        let granule = u64::try_from(page.granule).ok();
        pages.push(PageEntry {
            offset: at,
            granule,
            continued: page.continued(),
            prev_granule,
        });
        prev_granule = granule.unwrap_or(prev_granule);
        if page.eos() {
            break;
        }
    }
    pages
}

/// Granule of the last page of stream `serial` that has one, found by scanning back from the end.
pub fn last_granule(data: &[u8], serial: u32) -> Option<u64> {
    let mut end = data.len();
    while let Some(at) = data.get(..end)?.windows(4).rposition(|w| w == CAPTURE) {
        end = at + 3;
        if let Some(page) = parse_page(&data[at..])
            && page.serial == serial
            && let Ok(granule) = u64::try_from(page.granule)
        {
            return Some(granule);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a page by hand. `lacing`/`body` are given explicitly so tests control packet splits.
    pub fn build_page(
        flags: u8,
        granule: i64,
        serial: u32,
        seq: u32,
        lacing: &[u8],
        body: &[u8],
    ) -> Vec<u8> {
        assert_eq!(
            lacing.iter().map(|&l| l as usize).sum::<usize>(),
            body.len()
        );
        let mut p = b"OggS".to_vec();
        p.push(0);
        p.push(flags);
        p.extend_from_slice(&granule.to_le_bytes());
        p.extend_from_slice(&serial.to_le_bytes());
        p.extend_from_slice(&seq.to_le_bytes());
        p.extend_from_slice(&[0; 4]);
        p.push(lacing.len() as u8);
        p.extend_from_slice(lacing);
        p.extend_from_slice(body);
        let crc = crc_update(0, &p);
        p[22..26].copy_from_slice(&crc.to_le_bytes());
        p
    }

    fn all_packets(data: &[u8]) -> Vec<Packet> {
        let mut r = PacketReader::new();
        std::iter::from_fn(|| r.next_packet(data)).collect()
    }

    #[test]
    fn crc_matches_reference_values() {
        // CRC-32/MPEG-2-like without final xor, no reflection: crc of "123456789" with init 0.
        assert_eq!(crc_update(0, b"123456789"), 0x89a1_897f);
        assert_eq!(crc_update(0, b""), 0);
    }

    #[test]
    fn parses_a_page_and_rejects_bad_ones() {
        let page = build_page(FLAG_BOS, 7, 42, 3, &[3, 2], b"abcde");
        let p = parse_page(&page).unwrap();
        assert!(p.bos() && !p.eos() && !p.continued());
        assert_eq!(
            (p.granule, p.serial, p.sequence, p.body, p.len),
            (7, 42, 3, &b"abcde"[..], page.len())
        );

        let mut bad = page.clone();
        bad[30] ^= 1;
        assert!(parse_page(&bad).is_none(), "crc");
        assert!(parse_page(&page[..page.len() - 1]).is_none(), "truncated");
        let mut version = page.clone();
        version[4] = 1;
        assert!(parse_page(&version).is_none());
        assert!(parse_page(&[]).is_none());
    }

    #[test]
    fn negative_granule_round_trips() {
        let page = build_page(0, -1, 1, 0, &[255], &[0; 255]);
        assert_eq!(parse_page(&page).unwrap().granule, -1);
    }

    #[test]
    fn find_page_resyncs_past_garbage_and_bad_pages() {
        let good = build_page(FLAG_BOS, 0, 1, 0, &[1], b"x");
        let mut bad = build_page(0, 0, 1, 1, &[1], b"y");
        bad[27] ^= 0xff;
        let mut data = b"junk OggS junk".to_vec();
        data.extend_from_slice(&bad);
        let at = data.len();
        data.extend_from_slice(&good);
        assert_eq!(find_page(&data, 0).map(|(o, _)| o), Some(at));
        assert!(find_page(&data, at + 1).is_none());
        assert!(find_page(&data, data.len() + 5).is_none());
    }

    #[test]
    fn packet_spanning_pages_and_exact_255_multiples() {
        // Packet A: 600 bytes = 255 + 255 + 90, split over two pages. Packet B: exactly 255 bytes
        // (lacing 255, 0). Packet C: empty.
        let a: Vec<u8> = (0..600).map(|i| i as u8).collect();
        let b = vec![9u8; 255];
        let mut data = build_page(FLAG_BOS, -1, 5, 0, &[255, 255], &a[..510]);
        data.extend(build_page(
            FLAG_CONTINUED,
            100,
            5,
            1,
            &[90, 255, 0, 0],
            &[&a[510..], &b[..]].concat(),
        ));
        data.extend(build_page(FLAG_EOS, 200, 5, 2, &[2], b"zz"));
        let packets = all_packets(&data);
        assert_eq!(packets.len(), 4);
        assert_eq!(
            packets[0],
            Packet {
                data: a,
                page_end_granule: None
            }
        );
        assert_eq!(packets[1].data, b);
        assert_eq!(
            packets[2],
            Packet {
                data: vec![],
                page_end_granule: Some(100)
            }
        );
        assert_eq!(
            packets[3],
            Packet {
                data: b"zz".to_vec(),
                page_end_granule: Some(200)
            }
        );
    }

    #[test]
    fn packet_spanning_many_pages() {
        let big = vec![7u8; 255 * 3 + 10];
        let mut data = build_page(FLAG_BOS, -1, 1, 0, &[255], &big[..255]);
        data.extend(build_page(FLAG_CONTINUED, -1, 1, 1, &[255], &big[255..510]));
        data.extend(build_page(FLAG_CONTINUED, -1, 1, 2, &[255], &big[510..765]));
        data.extend(build_page(
            FLAG_CONTINUED | FLAG_EOS,
            9,
            1,
            3,
            &[10],
            &big[765..],
        ));
        let packets = all_packets(&data);
        assert_eq!(
            packets,
            vec![Packet {
                data: big,
                page_end_granule: Some(9)
            }]
        );
    }

    #[test]
    fn selects_first_bos_serial_and_ignores_other_streams_and_chains() {
        let mut data = build_page(FLAG_BOS, 0, 1, 0, &[1], b"a");
        data.extend(build_page(FLAG_BOS, 0, 2, 0, &[1], b"X"));
        data.extend(build_page(0, 5, 1, 1, &[1], b"b"));
        data.extend(build_page(0, 5, 2, 1, &[1], b"Y"));
        data.extend(build_page(FLAG_EOS, 6, 1, 2, &[1], b"c"));
        // A chained second link: ignored.
        data.extend(build_page(FLAG_BOS, 0, 3, 0, &[1], b"Z"));
        let got: Vec<_> = all_packets(&data).into_iter().map(|p| p.data).collect();
        assert_eq!(got, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    }

    #[test]
    fn lost_page_drops_the_packet_spanning_it() {
        let mut data = build_page(FLAG_BOS, 1, 1, 0, &[1], b"a");
        data.extend(build_page(0, -1, 1, 1, &[255], &[1; 255]));
        let mut lost = build_page(FLAG_CONTINUED, -1, 1, 2, &[255], &[2; 255]);
        lost[40] ^= 1; // bad CRC: skipped
        data.extend(lost);
        data.extend(build_page(FLAG_CONTINUED, 8, 1, 3, &[5, 1], b"tailsb"));
        data.extend(build_page(FLAG_EOS, 9, 1, 4, &[1], b"c"));
        let got: Vec<_> = all_packets(&data).into_iter().map(|p| p.data).collect();
        assert_eq!(got, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    }

    #[test]
    fn index_and_last_granule() {
        let mut data = build_page(FLAG_BOS, 0, 1, 0, &[1], b"h");
        let second = data.len();
        data.extend(build_page(0, 10, 1, 1, &[1], b"a"));
        data.extend(build_page(0, 3, 9, 0, &[1], b"o"));
        data.extend(build_page(0, -1, 1, 2, &[255], &[0; 255]));
        data.extend(build_page(FLAG_CONTINUED | FLAG_EOS, 25, 1, 3, &[1], b"e"));
        let idx = index_pages(&data, 1, second);
        assert_eq!(
            idx.iter()
                .map(|e| (e.granule, e.continued, e.prev_granule))
                .collect::<Vec<_>>(),
            vec![
                (Some(10), false, 0),
                (None, false, 10),
                (Some(25), true, 10)
            ]
        );
        assert_eq!(idx[0].offset, second);
        assert_eq!(last_granule(&data, 1), Some(25));
        assert_eq!(last_granule(&data, 9), Some(3));
        assert_eq!(last_granule(&data, 4), None);
        assert_eq!(last_granule(&[], 1), None);
    }

    #[test]
    fn truncated_data_yields_complete_packets_only() {
        let mut data = build_page(FLAG_BOS, 1, 1, 0, &[1], b"a");
        data.extend(build_page(0, 2, 1, 1, &[1], b"b"));
        data.truncate(data.len() - 3);
        let got: Vec<_> = all_packets(&data).into_iter().map(|p| p.data).collect();
        assert_eq!(got, vec![b"a".to_vec()]);
    }
}

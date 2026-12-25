//! Read-only APK (`assets/`) zip index parser and positioned reader.
//!
//! Only `STORED` entries below `assets/` are readable; compressed entries are recorded so reads
//! fail with a clear error naming the entry. All offsets and slices are bounds-checked so malformed
//! input returns an error instead of panicking.

use std::collections::BTreeMap;

use super::{Entry, Key};
use crate::{Error, ErrorKind, Result};

const EOCD_SIG: u32 = 0x0605_4b50;
const CD_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;
const EOCD_LEN: usize = 22;
const CD_FIXED_LEN: usize = 46;
const LOCAL_FIXED_LEN: usize = 30;
const MAX_ZIP_COMMENT: u64 = 65_535;
const ASSETS_PREFIX: &str = "assets/";
const FLAG_ENCRYPTED: u16 = 0x0001;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Eocd {
    pub(super) entry_count: u16,
    pub(super) cd_size: u64,
    pub(super) cd_offset: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RawZipEntry {
    pub(super) key: Key,
    pub(super) method: u16,
    pub(super) flags: u16,
    pub(super) compressed_size: u64,
    pub(super) uncompressed_size: u64,
    pub(super) local_header_offset: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ApkEntry {
    Stored { data_offset: u64, size: u64 },
    Compressed { method: u16, size: u64 },
}

impl ApkEntry {
    pub(super) fn size(self) -> u64 {
        match self {
            Self::Stored { size, .. } | Self::Compressed { size, .. } => size,
        }
    }
}

fn bad_zip(op: &'static str, msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, op, msg)
}

fn u16_le(bytes: &[u8], off: usize, op: &'static str) -> Result<u16> {
    let slice = bytes.get(off..off + 2).ok_or_else(|| bad_zip(op, "truncated zip field"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_le(bytes: &[u8], off: usize, op: &'static str) -> Result<u32> {
    let slice = bytes.get(off..off + 4).ok_or_else(|| bad_zip(op, "truncated zip field"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Find and validate the End of Central Directory record inside `tail` (the trailing bytes of a
/// zip file of total length `file_len`).
pub(super) fn parse_eocd(tail: &[u8], file_len: u64) -> Result<Eocd> {
    const OP: &str = "fs.apk.eocd";
    if (tail.len() as u64) > file_len {
        return Err(bad_zip(OP, "tail larger than file"));
    }
    if tail.len() < EOCD_LEN {
        return Err(bad_zip(OP, "zip file too small for end-of-central-directory record"));
    }
    let tail_start = file_len - tail.len() as u64;
    let max_pos = tail.len() - EOCD_LEN;
    for pos in (0..=max_pos).rev() {
        if u32_le(tail, pos, OP)? != EOCD_SIG {
            continue;
        }
        let comment_len = usize::from(u16_le(tail, pos + 20, OP)?);
        if pos.checked_add(EOCD_LEN).and_then(|n| n.checked_add(comment_len)) != Some(tail.len()) {
            continue;
        }
        let disk = u16_le(tail, pos + 4, OP)?;
        let cd_disk = u16_le(tail, pos + 6, OP)?;
        if disk != 0 || cd_disk != 0 {
            return Err(bad_zip(OP, "multi-disk zip archives are not supported"));
        }
        let entries_here = u16_le(tail, pos + 8, OP)?;
        let entry_count = u16_le(tail, pos + 10, OP)?;
        if entries_here != entry_count {
            return Err(bad_zip(OP, "zip entry count mismatch"));
        }
        let cd_size_raw = u32_le(tail, pos + 12, OP)?;
        let cd_offset_raw = u32_le(tail, pos + 16, OP)?;
        if entry_count == u16::MAX || cd_size_raw == u32::MAX || cd_offset_raw == u32::MAX {
            return Err(Error::new(ErrorKind::Unsupported, OP, "ZIP64 archives are not supported"));
        }
        let cd_size = u64::from(cd_size_raw);
        let cd_offset = u64::from(cd_offset_raw);
        let eocd_abs = tail_start.checked_add(pos as u64).ok_or_else(|| bad_zip(OP, "zip offset overflow"))?;
        let cd_end = cd_offset.checked_add(cd_size).ok_or_else(|| bad_zip(OP, "central directory overflow"))?;
        if cd_end > eocd_abs {
            return Err(bad_zip(OP, "central directory extends past end-of-central-directory record"));
        }
        return Ok(Eocd { entry_count, cd_size, cd_offset });
    }
    Err(bad_zip(OP, "zip end-of-central-directory record not found"))
}

/// Parse the central directory bytes and collect file entries below `assets/`.
pub(super) fn parse_central_directory(cd: &[u8], expected_entries: u16) -> Result<Vec<RawZipEntry>> {
    const OP: &str = "fs.apk.cd";
    let mut cursor = 0usize;
    let mut entries = Vec::new();
    for index in 0..usize::from(expected_entries) {
        let header_end = cursor.checked_add(CD_FIXED_LEN).ok_or_else(|| bad_zip(OP, "central directory offset overflow"))?;
        if header_end > cd.len() {
            return Err(bad_zip(OP, format!("central directory truncated at entry {index}")));
        }
        if u32_le(cd, cursor, OP)? != CD_SIG {
            return Err(bad_zip(OP, format!("bad central directory signature at entry {index}")));
        }
        let flags = u16_le(cd, cursor + 8, OP)?;
        let method = u16_le(cd, cursor + 10, OP)?;
        let compressed_size = u64::from(u32_le(cd, cursor + 20, OP)?);
        let uncompressed_size = u64::from(u32_le(cd, cursor + 24, OP)?);
        let name_len = usize::from(u16_le(cd, cursor + 28, OP)?);
        let extra_len = usize::from(u16_le(cd, cursor + 30, OP)?);
        let comment_len = usize::from(u16_le(cd, cursor + 32, OP)?);
        let local_header_offset = u64::from(u32_le(cd, cursor + 42, OP)?);

        let name_end = header_end.checked_add(name_len).ok_or_else(|| bad_zip(OP, "entry name length overflow"))?;
        let next = name_end
            .checked_add(extra_len)
            .and_then(|n| n.checked_add(comment_len))
            .ok_or_else(|| bad_zip(OP, "central directory entry overflow"))?;
        let name_bytes = cd.get(header_end..name_end).ok_or_else(|| bad_zip(OP, format!("truncated entry name at entry {index}")))?;
        if next > cd.len() {
            return Err(bad_zip(OP, format!("truncated entry metadata at entry {index}")));
        }
        cursor = next;

        if name_bytes.ends_with(b"/") || !name_bytes.starts_with(ASSETS_PREFIX.as_bytes()) {
            continue;
        }
        let name = std::str::from_utf8(name_bytes).map_err(|_| bad_zip(OP, format!("non-UTF-8 asset entry name at entry {index}")))?;
        let rel = &name[ASSETS_PREFIX.len()..];
        let key = Key::parse(rel).map_err(|e| bad_zip(OP, format!("invalid asset key for {name:?}: {}", e.message)))?;
        entries.push(RawZipEntry { key, method, flags, compressed_size, uncompressed_size, local_header_offset });
    }
    if cursor != cd.len() {
        return Err(bad_zip(OP, "central directory has unexpected trailing bytes"));
    }
    Ok(entries)
}

/// Compute the byte offset of an entry's payload from its 30-byte local file header.
/// `zipalign` pads the local extra field, so this cannot be derived from the central directory.
pub(super) fn parse_local_data_offset(local: &[u8; LOCAL_FIXED_LEN], local_offset: u64, size: u64, file_len: u64) -> Result<u64> {
    const OP: &str = "fs.apk.local";
    if u32_le(local, 0, OP)? != LOCAL_SIG {
        return Err(bad_zip(OP, format!("bad local header signature at offset {local_offset}")));
    }
    let name_len = u64::from(u16_le(local, 26, OP)?);
    let extra_len = u64::from(u16_le(local, 28, OP)?);
    let data_offset = local_offset
        .checked_add(LOCAL_FIXED_LEN as u64)
        .and_then(|n| n.checked_add(name_len))
        .and_then(|n| n.checked_add(extra_len))
        .ok_or_else(|| bad_zip(OP, "local header offset overflow"))?;
    let data_end = data_offset.checked_add(size).ok_or_else(|| bad_zip(OP, "entry data offset overflow"))?;
    if data_end > file_len {
        return Err(bad_zip(OP, format!("entry payload at {data_offset} ({size} bytes) exceeds archive length {file_len}")));
    }
    Ok(data_offset)
}

/// Validate entries and resolve payload offsets for stored entries.
pub(super) fn index_entries(
    entries: Vec<RawZipEntry>,
    file_len: u64,
    mut read_local: impl FnMut(u64, &mut [u8; LOCAL_FIXED_LEN]) -> Result<()>,
) -> Result<BTreeMap<Key, ApkEntry>> {
    const OP: &str = "fs.apk.index";
    let mut map = BTreeMap::new();
    for entry in entries {
        if entry.flags & FLAG_ENCRYPTED != 0 {
            return Err(Error::new(ErrorKind::Unsupported, OP, format!("{}: encrypted APK asset is not supported", entry.key)));
        }
        let value = if entry.method == 0 {
            if entry.compressed_size != entry.uncompressed_size {
                return Err(bad_zip(
                    OP,
                    format!("{}: stored entry size mismatch ({} != {})", entry.key, entry.compressed_size, entry.uncompressed_size),
                ));
            }
            let local_end = entry
                .local_header_offset
                .checked_add(LOCAL_FIXED_LEN as u64)
                .ok_or_else(|| bad_zip(OP, format!("{}: local header offset overflow", entry.key)))?;
            if local_end > file_len {
                return Err(bad_zip(
                    OP,
                    format!("{}: local header offset {} exceeds archive length {file_len}", entry.key, entry.local_header_offset),
                ));
            }
            let mut local = [0u8; LOCAL_FIXED_LEN];
            read_local(entry.local_header_offset, &mut local)?;
            let data_offset = parse_local_data_offset(&local, entry.local_header_offset, entry.uncompressed_size, file_len)
                .map_err(|e| Error::new(e.kind, e.operation, format!("{}: {}", entry.key, e.message)))?;
            ApkEntry::Stored { data_offset, size: entry.uncompressed_size }
        } else {
            ApkEntry::Compressed { method: entry.method, size: entry.uncompressed_size }
        };
        if map.insert(entry.key.clone(), value).is_some() {
            return Err(bad_zip(OP, format!("{}: duplicate asset entry in APK", entry.key)));
        }
    }
    Ok(map)
}

#[cfg(unix)]
pub(super) struct ApkZip {
    file: std::fs::File,
    entries: BTreeMap<Key, ApkEntry>,
}

#[cfg(unix)]
impl ApkZip {
    pub(super) fn open(path: &std::path::Path) -> Result<Self> {
        const OP: &str = "fs.apk.open";
        let file = std::fs::File::open(path).map_err(|e| Error::io(OP, e))?;
        let file_len = file.metadata().map_err(|e| Error::io(OP, e))?.len();
        let tail_len = file_len.min(EOCD_LEN as u64 + MAX_ZIP_COMMENT);
        let tail_len_usize = usize::try_from(tail_len).map_err(|_| bad_zip(OP, "tail length overflow"))?;
        let mut tail = vec![0u8; tail_len_usize];
        read_exact_at(&file, file_len - tail_len, &mut tail, OP)?;
        let eocd = parse_eocd(&tail, file_len)?;

        let cd_size_usize = usize::try_from(eocd.cd_size).map_err(|_| bad_zip(OP, "central directory too large"))?;
        let mut cd = vec![0u8; cd_size_usize];
        read_exact_at(&file, eocd.cd_offset, &mut cd, OP)?;
        let raw = parse_central_directory(&cd, eocd.entry_count)?;
        let entries = index_entries(raw, file_len, |off, buf| read_exact_at(&file, off, buf, OP))?;
        Ok(Self { file, entries })
    }

    pub(super) fn lookup(&self, key: &Key) -> Result<ApkEntry> {
        self.entries.get(key).copied().ok_or_else(|| Error::new(ErrorKind::NotFound, "fs.apk.get", key.as_str()))
    }

    pub(super) fn read_entry(&self, key: &Key, entry: ApkEntry) -> Result<crate::Bytes> {
        const OP: &str = "fs.apk.get";
        match entry {
            ApkEntry::Compressed { method, .. } => Err(Error::new(
                ErrorKind::Unsupported,
                OP,
                format!("{key}: APK asset is compressed (method {method}); assets must be STORED"),
            )),
            ApkEntry::Stored { data_offset, size } => {
                let len = usize::try_from(size).map_err(|_| Error::new(ErrorKind::TooLarge, OP, format!("{key}: {size} bytes")))?;
                let mut buf = vec![0u8; len];
                read_exact_at(&self.file, data_offset, &mut buf, OP)?;
                Ok(buf.into())
            }
        }
    }

    pub(super) fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        read_exact_at(&self.file, offset, buf, "fs.apk.stream")
    }

    pub(super) fn list(&self, prefix: Option<&Key>) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|(k, _)| prefix.is_none_or(|p| k.starts_with(p)))
            .map(|(k, e)| Entry { key: k.clone(), size: Some(e.size()) })
            .collect()
    }
}

#[cfg(unix)]
fn read_exact_at(file: &std::fs::File, offset: u64, mut buf: &mut [u8], op: &'static str) -> Result<()> {
    use std::os::unix::fs::FileExt;
    let mut pos = offset;
    while !buf.is_empty() {
        match file.read_at(buf, pos) {
            Ok(0) => return Err(bad_zip(op, format!("unexpected EOF at offset {pos}"))),
            Ok(n) => {
                pos = pos.checked_add(n as u64).ok_or_else(|| bad_zip(op, "read offset overflow"))?;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::io(op, e)),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn build_test_zip(items: &[(&str, u16, &[u8], &[u8])], comment: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for &(name, method, local_extra, data) in items {
        let local_offset = out.len() as u32;
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(local_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(local_extra);
        out.extend_from_slice(data);

        cd.extend_from_slice(&CD_SIG.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0u16.to_le_bytes()); // flags
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // time
        cd.extend_from_slice(&0u16.to_le_bytes()); // date
        cd.extend_from_slice(&0u32.to_le_bytes()); // crc
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // cd extra len (differs from local_extra)
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk
        cd.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        cd.extend_from_slice(&local_offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.extend_from_slice(comment);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_memory(zip: &[u8]) -> Result<BTreeMap<Key, ApkEntry>> {
        let file_len = zip.len() as u64;
        let eocd = parse_eocd(zip, file_len)?;
        let cd_start = eocd.cd_offset as usize;
        let cd_end = cd_start + eocd.cd_size as usize;
        let raw = parse_central_directory(&zip[cd_start..cd_end], eocd.entry_count)?;
        index_entries(raw, file_len, |off, buf| {
            let start = off as usize;
            let slice = zip.get(start..start + LOCAL_FIXED_LEN).ok_or_else(|| bad_zip("test", "eof"))?;
            buf.copy_from_slice(slice);
            Ok(())
        })
    }

    #[test]
    fn parses_stored_entries_with_local_extra_and_comment() {
        let mut fake_eocd = EOCD_SIG.to_le_bytes().to_vec();
        fake_eocd.extend_from_slice(&[0u8; 18]);
        fake_eocd.extend_from_slice(b"trailing");
        let zip = build_test_zip(
            &[
                ("classes.dex", 0, b"", b"dex"),
                ("assets/", 0, b"", b""),
                ("assets/mods/x.efmod", 0, b"zipalign-pad", b"MODDATA"),
                ("assets/packed.bin", 8, b"", b"abc"),
            ],
            &fake_eocd,
        );
        let idx = parse_memory(&zip).unwrap();
        assert_eq!(idx.len(), 2);
        let k_mod = Key::parse("mods/x.efmod").unwrap();
        match idx[&k_mod] {
            ApkEntry::Stored { data_offset, size } => {
                assert_eq!(size, 7);
                assert_eq!(&zip[data_offset as usize..data_offset as usize + size as usize], b"MODDATA");
            }
            other @ ApkEntry::Compressed { .. } => panic!("expected stored, got {other:?}"),
        }
        let k_packed = Key::parse("packed.bin").unwrap();
        assert_eq!(idx[&k_packed], ApkEntry::Compressed { method: 8, size: 3 });
    }

    #[test]
    fn rejects_malformed_and_truncated_archives_without_panicking() {
        assert!(parse_eocd(&[], 0).is_err());
        assert!(parse_eocd(&[0u8; 21], 21).is_err());
        assert!(parse_eocd(&[0u8; 100], 100).is_err());

        let valid = build_test_zip(&[("assets/a.txt", 0, b"pad", b"hello")], b"note");
        for cut in 0..valid.len() {
            assert!(parse_memory(&valid[..cut]).is_err(), "truncation at {cut} should fail");
        }

        // Bad cd_offset pointing past EOCD.
        let mut bad_cd = valid.clone();
        let eocd_pos = bad_cd.len() - 4 - EOCD_LEN;
        bad_cd[eocd_pos + 16..eocd_pos + 20].copy_from_slice(&999_999u32.to_le_bytes());
        assert!(parse_eocd(&bad_cd, bad_cd.len() as u64).is_err());

        // Multi-disk header rejected.
        let mut multi = valid.clone();
        multi[eocd_pos + 4..eocd_pos + 6].copy_from_slice(&1u16.to_le_bytes());
        assert!(parse_eocd(&multi, multi.len() as u64).is_err());

        // ZIP64 sentinel rejected.
        let mut zip64 = valid.clone();
        zip64[eocd_pos + 8..eocd_pos + 10].copy_from_slice(&u16::MAX.to_le_bytes());
        zip64[eocd_pos + 10..eocd_pos + 12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(parse_eocd(&zip64, zip64.len() as u64).unwrap_err().kind, ErrorKind::Unsupported);

        // Bad local header signature.
        let mut bad_local = valid.clone();
        bad_local[0] = 0;
        assert!(parse_memory(&bad_local).is_err());

        // Duplicate asset key rejected.
        let dup = build_test_zip(&[("assets/dup.txt", 0, b"", b"1"), ("assets/dup.txt", 0, b"", b"2")], b"");
        assert!(parse_memory(&dup).is_err());

        // Mismatched stored size rejected.
        let mut mismatch = valid.clone();
        let eocd = parse_eocd(&mismatch, mismatch.len() as u64).unwrap();
        let cd_pos = eocd.cd_offset as usize;
        mismatch[cd_pos + 20..cd_pos + 24].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_memory(&mismatch).is_err());

        // Encrypted asset rejected naming the entry.
        let mut enc = valid;
        enc[cd_pos + 8..cd_pos + 10].copy_from_slice(&FLAG_ENCRYPTED.to_le_bytes());
        let err = parse_memory(&enc).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert!(err.message.contains("a.txt"), "{err}");

        // Bad CD signature and trailing bytes rejected.
        let mut bad_sig = build_test_zip(&[("assets/a.txt", 0, b"", b"hi")], b"");
        let eocd = parse_eocd(&bad_sig, bad_sig.len() as u64).unwrap();
        bad_sig[eocd.cd_offset as usize] = 0;
        assert!(parse_memory(&bad_sig).is_err());
        let cd_slice = &bad_sig[eocd.cd_offset as usize..eocd.cd_offset as usize + eocd.cd_size as usize];
        let mut with_extra = cd_slice.to_vec();
        with_extra[0] = 0x50;
        with_extra.push(0);
        assert!(parse_central_directory(&with_extra, eocd.entry_count).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn apk_zip_reads_and_errors_on_compressed() {
        let dir = std::env::temp_dir().join(format!("efe-apk-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.apk");
        let zip = build_test_zip(&[("assets/scenes/main.ron", 0, b"\0\0\0\0", b"scene"), ("assets/bad.bin", 8, b"", b"zlib")], b"comment");
        std::fs::write(&path, zip).unwrap();
        let apk = ApkZip::open(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let k = Key::parse("scenes/main.ron").unwrap();
        assert_eq!(&*apk.read_entry(&k, apk.lookup(&k).unwrap()).unwrap(), b"scene");
        let bad = Key::parse("bad.bin").unwrap();
        let err = apk.read_entry(&bad, apk.lookup(&bad).unwrap()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert!(err.message.contains("bad.bin"), "{err}");
    }
}

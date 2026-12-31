//! Low-level checked little-endian reader/writer and error type for ABI v1 wire encoding.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::descriptor::DescriptorError;

/// Error produced when encoding or decoding binary ABI v1 descriptors or call frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// Descriptor header `abi_version` does not match [`ABI_VERSION`].
    VersionMismatch { found: u32, expected: u32 },
    /// Binary buffer exceeded an ABI size cap or did not fit in `u32`.
    TooLarge(String),
    /// Binary buffer was truncated, misaligned, had bad magic/lengths/tags, or trailing bytes.
    Malformed(String),
    /// Decoded descriptor failed schema validation.
    InvalidDescriptor(DescriptorError),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::VersionMismatch { found, expected } => {
                write!(f, "ABI version mismatch: found {found}, expected {expected}")
            }
            WireError::TooLarge(m) | WireError::Malformed(m) => f.write_str(m),
            WireError::InvalidDescriptor(e) => write!(f, "{e}"),
        }
    }
}

impl core::error::Error for WireError {}

impl From<DescriptorError> for WireError {
    fn from(e: DescriptorError) -> Self {
        match e {
            DescriptorError::VersionMismatch { found, expected } => WireError::VersionMismatch { found, expected },
            other @ (DescriptorError::Syntax(_) | DescriptorError::Invalid(_)) => WireError::InvalidDescriptor(other),
        }
    }
}

pub(super) fn malformed<T>(msg: impl Into<String>) -> Result<T, WireError> {
    Err(WireError::Malformed(msg.into()))
}

pub(super) fn too_large<T>(msg: impl Into<String>) -> Result<T, WireError> {
    Err(WireError::TooLarge(msg.into()))
}

pub(super) struct Writer {
    pub(super) buf: Vec<u8>,
}

impl Writer {
    pub(super) fn new() -> Self {
        Writer { buf: Vec::new() }
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(super) fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub(super) fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub(super) fn align_to(&mut self, align: usize) {
        if let Some(rem) = self.buf.len().checked_rem(align)
            && rem != 0
        {
            let pad = align.saturating_sub(rem);
            self.buf.resize(self.buf.len().saturating_add(pad), 0);
        }
    }
}

pub(super) struct Reader<'a> {
    pub(super) buf: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub(super) fn slice_at(&self, offset: u32, len: u32) -> Result<&'a [u8], WireError> {
        let start = usize::try_from(offset).map_err(|_| WireError::Malformed(String::from("offset overflows usize")))?;
        let n = usize::try_from(len).map_err(|_| WireError::Malformed(String::from("length overflows usize")))?;
        let end = start.checked_add(n).ok_or_else(|| WireError::Malformed(String::from("range overflows usize")))?;
        self.buf
            .get(start..end)
            .ok_or_else(|| WireError::Malformed(format!("range {offset}+{len} exceeds buffer length {}", self.buf.len())))
    }

    pub(super) fn str_at(&self, offset: u32, len: u32, what: &str) -> Result<String, WireError> {
        let raw = self.slice_at(offset, len)?;
        let s = core::str::from_utf8(raw).map_err(|_| WireError::Malformed(format!("{what} is not valid UTF-8")))?;
        Ok(s.to_string())
    }

    pub(super) fn take(&mut self, len: usize, what: &str) -> Result<&'a [u8], WireError> {
        let end = self.pos.checked_add(len).ok_or_else(|| WireError::Malformed(format!("{what}: length overflow")))?;
        let out = self.buf.get(self.pos..end).ok_or_else(|| WireError::Malformed(format!("{what}: unexpected end of input")))?;
        self.pos = end;
        Ok(out)
    }

    pub(super) fn u8(&mut self, what: &str) -> Result<u8, WireError> {
        let b = self.take(1, what)?;
        b.first().copied().ok_or_else(|| WireError::Malformed(format!("{what}: missing byte")))
    }

    pub(super) fn u32(&mut self, what: &str) -> Result<u32, WireError> {
        let b = self.take(4, what)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| WireError::Malformed(format!("{what}: short u32")))?;
        Ok(u32::from_le_bytes(arr))
    }

    pub(super) fn u64(&mut self, what: &str) -> Result<u64, WireError> {
        let b = self.take(8, what)?;
        let arr: [u8; 8] = b.try_into().map_err(|_| WireError::Malformed(format!("{what}: short u64")))?;
        Ok(u64::from_le_bytes(arr))
    }

    pub(super) fn is_eof(&self) -> bool {
        self.pos == self.buf.len()
    }
}

pub(super) fn read_u32_at(buf: &[u8], offset: usize, what: &str) -> Result<u32, WireError> {
    let end = offset.checked_add(4).ok_or_else(|| WireError::Malformed(format!("{what}: offset overflow")))?;
    let s = buf.get(offset..end).ok_or_else(|| WireError::Malformed(format!("{what}: truncated")))?;
    let arr: [u8; 4] = s.try_into().map_err(|_| WireError::Malformed(format!("{what}: short u32")))?;
    Ok(u32::from_le_bytes(arr))
}

pub(super) fn read_u64_at(buf: &[u8], offset: usize, what: &str) -> Result<u64, WireError> {
    let end = offset.checked_add(8).ok_or_else(|| WireError::Malformed(format!("{what}: offset overflow")))?;
    let s = buf.get(offset..end).ok_or_else(|| WireError::Malformed(format!("{what}: truncated")))?;
    let arr: [u8; 8] = s.try_into().map_err(|_| WireError::Malformed(format!("{what}: short u64")))?;
    Ok(u64::from_le_bytes(arr))
}

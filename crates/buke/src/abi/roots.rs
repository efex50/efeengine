//! Precise GC root maps and their compact `BKRM` binary codec.

use std::collections::BTreeMap;

/// Precise GC roots of a compiled module, supplied next to it (never stored in `.efvm`).
///
/// A site key is `(function index in the whole index space, pc)` where `pc` is the instruction
/// index AFTER a call (`Frame::pc` of a caller; the innermost `pc` after a host yield). The
/// value lists the frame-relative registers that hold an `Any` at that site.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RootMaps {
    pub sites: BTreeMap<(u32, u32), Vec<u16>>,
    /// Indices of the globals that hold an `Any`.
    pub globals: Vec<u32>,
}

// ---------------------------------------------------------------------------------------------
// RootMaps binary encoding (stored as the optional `module.roots` entry of an `.efmod` package
// and in the compile cache).
//
// Format, all little-endian:
//   magic  "BKRM" | version u16 (=1)
//   nsites u32 | nsites * { func u32, pc u32, nregs u16, nregs * reg u16 }   (sorted by (func, pc))
//   nglobals u32 | nglobals * u32
// `decode` is total: every count is checked against the remaining bytes and a hard cap, and
// trailing bytes are rejected.
// ---------------------------------------------------------------------------------------------

pub(crate) const ROOTS_MAGIC: &[u8; 4] = b"BKRM";
pub(crate) const ROOTS_VERSION: u16 = 1;
/// Upper bounds applied by `RootMaps::decode` and `metadata::decode`.
const ROOTS_MAX_SITES: usize = 8 * 1024 * 1024;
const ROOTS_MAX_GLOBALS: usize = 1024 * 1024;

impl RootMaps {
    /// Appends the version-independent body (sites + globals) of the `BKRM` format.
    #[expect(clippy::indexing_slicing, reason = "`n` is at most `regs.len()`")]
    pub(crate) fn encode_body_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&crate::num::u32_of(self.sites.len()).to_le_bytes());
        for (&(func, pc), regs) in &self.sites {
            out.extend_from_slice(&func.to_le_bytes());
            out.extend_from_slice(&pc.to_le_bytes());
            let n = regs.len().min(crate::num::usize_of(u16::MAX));
            out.extend_from_slice(&crate::num::u16_of(n).to_le_bytes());
            for r in &regs[..n] {
                out.extend_from_slice(&r.to_le_bytes());
            }
        }
        out.extend_from_slice(&crate::num::u32_of(self.globals.len()).to_le_bytes());
        for g in &self.globals {
            out.extend_from_slice(&g.to_le_bytes());
        }
    }

    /// Serialize to the compact versioned format described above.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            (self.sites.len().saturating_mul(12).saturating_add(16)).saturating_add(self.globals.len().saturating_mul(4)),
        );
        out.extend_from_slice(ROOTS_MAGIC);
        out.extend_from_slice(&ROOTS_VERSION.to_le_bytes());
        self.encode_body_into(&mut out);
        out
    }

    /// Parses the version-independent `BKRM` roots body and returns the remaining slice.
    pub(crate) fn decode_body(bytes: &[u8]) -> Result<(RootMaps, &[u8]), String> {
        struct Rd<'a>(&'a [u8]);
        impl<'a> Rd<'a> {
            fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
                if self.0.len() < n {
                    return Err("root maps: truncated".into());
                }
                let (a, b) = self.0.split_at(n);
                self.0 = b;
                Ok(a)
            }
            fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
                self.take(N)?.try_into().map_err(|_| "root maps: truncated".into())
            }
            fn u16(&mut self) -> Result<u16, String> {
                self.array().map(u16::from_le_bytes)
            }
            fn u32(&mut self) -> Result<u32, String> {
                self.array().map(u32::from_le_bytes)
            }
        }
        let mut r = Rd(bytes);
        let nsites = crate::num::usize_of(r.u32()?);
        // each site is at least 10 bytes
        if nsites > ROOTS_MAX_SITES || nsites > r.0.len() / 10 {
            return Err("root maps: bad site count".into());
        }
        let mut sites = BTreeMap::new();
        for _ in 0..nsites {
            let func = r.u32()?;
            let pc = r.u32()?;
            let n = crate::num::usize_of(r.u16()?);
            let byte_len = n.checked_mul(2).ok_or_else(|| "root maps: truncated".to_string())?;
            let raw = r.take(byte_len)?;
            let regs: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if sites.insert((func, pc), regs).is_some() {
                return Err("root maps: duplicate site".into());
            }
        }
        let ng = crate::num::usize_of(r.u32()?);
        if ng > ROOTS_MAX_GLOBALS || ng > r.0.len() / 4 {
            return Err("root maps: bad global count".into());
        }
        let mut globals = Vec::with_capacity(ng);
        for _ in 0..ng {
            globals.push(r.u32()?);
        }
        Ok((RootMaps { sites, globals }, r.0))
    }

    /// Parse bytes produced by [`RootMaps::encode`]. Never panics; any malformed input is an `Err`.
    pub fn decode(bytes: &[u8]) -> Result<RootMaps, String> {
        let Some((magic, rest)) = bytes.split_first_chunk::<4>() else {
            return Err("root maps: truncated".into());
        };
        if magic != ROOTS_MAGIC {
            return Err("root maps: bad magic".into());
        }
        let Some((ver_bytes, body)) = rest.split_first_chunk::<2>() else {
            return Err("root maps: truncated".into());
        };
        let ver = u16::from_le_bytes(*ver_bytes);
        if ver != ROOTS_VERSION {
            return Err(format!("root maps: unsupported version {ver}"));
        }
        let (roots, tail) = RootMaps::decode_body(body)?;
        if !tail.is_empty() {
            return Err("root maps: trailing bytes".into());
        }
        Ok(roots)
    }
}

//! Byte-buffer (`bytes`) allocation, import/export, update and element mutation.

use super::collection::norm_index;
use super::{BukeHeap, HeapObj, OBJ_BASE, R, View, err};

impl BukeHeap {
    /// Checks `n` against the module's `max_string_bytes` quota (shared by `str` and `bytes`).
    pub(crate) fn check_bytes_len(&self, n: usize) -> R<()> {
        if n > self.quota.max_string_bytes {
            return err("bytes too long");
        }
        Ok(())
    }

    /// Validates a signed guest byte length against `0..=max_string_bytes`.
    pub(crate) fn checked_bytes_len(&self, len: i64, what: &str) -> R<usize> {
        if len < 0 {
            return err(format!("{what} cannot be negative"));
        }
        let n = usize::try_from(len).map_err(|_| efevm::Trap::Host("buke: bytes too long".into()))?;
        self.check_bytes_len(n)?;
        Ok(n)
    }

    /// Borrows the contents of a live `bytes` object.
    pub fn bytes_of(&self, a: u64) -> R<&[u8]> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Bytes(b)) => Ok(b),
            _ => err("not bytes"),
        }
    }

    /// Checks that a new `bytes` allocation of `len` bytes fits `max_string_bytes` and `max_heap_bytes`
    /// without allocating.
    pub(crate) fn check_bytes_alloc(&self, len: usize) -> R<()> {
        self.check_bytes_len(len)?;
        if self.objects >= self.quota.max_objects as usize {
            return err("heap limit exceeded (too many objects)");
        }
        self.ensure_room(OBJ_BASE.saturating_add(len))
    }

    /// Checks that replacing `buffer` with `len` bytes fits quotas without mutating or allocating.
    pub(crate) fn check_bytes_update(&self, buffer: u64, len: usize) -> R<u32> {
        self.check_bytes_len(len)?;
        let (idx, old_len) = match self.view(buffer)? {
            View::Obj(i, HeapObj::Bytes(b)) => (i, b.len()),
            _ => return err("not bytes"),
        };
        if len > old_len {
            self.ensure_room(len.saturating_sub(old_len))?;
        }
        Ok(idx)
    }

    /// Allocates a zero-filled `bytes` buffer of `len` bytes (checked against quotas and charged).
    pub fn bytes_new(&mut self, len: i64) -> R<u64> {
        let n = self.checked_bytes_len(len, "bytes length")?;
        self.check_bytes_alloc(n)?;
        self.charge_n(n);
        self.alloc(HeapObj::Bytes(vec![0u8; n]))
    }

    /// Encodes a live `str` as a new `bytes` buffer containing its UTF-8 bytes.
    pub fn bytes_from_str(&mut self, s: u64) -> R<u64> {
        let n = self.str_of(s)?.len();
        self.check_bytes_alloc(n)?;
        let data = self.str_of(s)?.as_bytes().to_vec();
        self.charge_n(n);
        self.alloc(HeapObj::Bytes(data))
    }

    /// Copies `data` into a new `bytes` buffer (checked against quotas and charged).
    pub fn bytes_import(&mut self, data: Vec<u8>) -> R<u64> {
        self.check_bytes_alloc(data.len())?;
        self.charge_n(data.len());
        self.alloc(HeapObj::Bytes(data))
    }

    /// Prepares bytes for `buke.bytes_export`.
    ///
    /// Returns `(slice_to_write, full_len)`. When `full_len > cap` nothing is returned to write so
    /// the caller never observes a partial write; negative `cap` traps.
    pub fn bytes_export_slice(&mut self, a: u64, cap: i64) -> R<(Vec<u8>, i64)> {
        if cap < 0 {
            return err("bytes capacity cannot be negative");
        }
        let b = self.bytes_of(a)?;
        let full = b.len();
        let full_i64 = i64::try_from(full).map_err(|_| efevm::Trap::Host("buke: bytes too long".into()))?;
        if (full as u64) > (cap as u64) {
            return Ok((Vec::new(), full_i64));
        }
        let out = b.to_vec();
        self.charge_n(full);
        Ok((out, full_i64))
    }

    /// Replaces the contents of a live `bytes` buffer atomically (no partial write on quota failure).
    pub fn bytes_update(&mut self, a: u64, data: Vec<u8>) -> R<()> {
        let idx = self.check_bytes_update(a, data.len())?;
        let n = data.len();
        let Some(HeapObj::Bytes(slot)) = self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) else {
            return err("internal: dead bytes slot");
        };
        *slot = data;
        self.charge_n(n);
        self.resync(idx);
        Ok(())
    }

    /// Writes `v` (must be an `int` in `0..=255`) at index `i` (negative indices allowed).
    pub fn bytes_set(&mut self, a: u64, i: i64, v: u64) -> R<()> {
        let View::Obj(idx, HeapObj::Bytes(_)) = self.view(a)? else {
            return err("not bytes");
        };
        let byte_val = self.expect_int(v, "bytes value")?;
        if !(0..=255).contains(&byte_val) {
            return err("bytes value must be in 0..=255");
        }
        let Some(HeapObj::Bytes(slot)) = self.slots.get_mut(idx as usize).and_then(|s| s.obj.as_mut()) else {
            return err("internal: dead bytes slot");
        };
        let Some(pos) = norm_index(i, slot.len()) else {
            return err("bytes index out of range");
        };
        let Some(cell) = slot.get_mut(pos) else {
            return err("bytes index out of range");
        };
        *cell = byte_val as u8;
        Ok(())
    }
}

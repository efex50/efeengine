//! Safe owning wrappers around `rav1d` 1.1.0's dav1d-compatible C API.
//!
//! All `unsafe` code in `efeengine-video` lives in this module.

use std::ffi::c_int;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::slice;

use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dLogger, Dav1dSettings};
use rav1d::include::dav1d::headers::{Dav1dMatrixCoefficients, Dav1dPixelLayout};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_flush, dav1d_get_picture, dav1d_open,
    dav1d_picture_unref, dav1d_send_data,
};

use crate::backend::VideoError;

/// Matches `rav1d-safe` 0.6.0's default limit (120 MP). `rav1d` clamps this to 8192x8192 on 32-bit
/// targets; setting it explicitly prevents hostile sequence headers from forcing huge allocations.
pub(super) const FRAME_SIZE_LIMIT: u32 = 120_000_000;

/// Negative `errno` value returned by `dav1d_send_data` / `dav1d_get_picture` for `EAGAIN`.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
const ERR_EAGAIN: c_int = -35;
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
const ERR_EAGAIN: c_int = -11;

pub(super) enum SendError {
    Again,
    Other(c_int),
}

/// Owning wrapper around a `Dav1dContext`; closes the context and joins worker threads on drop.
pub(super) struct Context(Option<Dav1dContext>);

// SAFETY: `rav1d::src::internal::Rav1dContext` is `Send + Sync` (it already shares the `Arc` with
// its worker threads), and `Context` uniquely owns this `RawArc<Rav1dContext>` handle until `Drop`
// consumes it via `dav1d_close`.
unsafe impl Send for Context {}

impl Context {
    pub(super) fn open(threads: u32) -> Result<Self, VideoError> {
        let mut settings_uninit = MaybeUninit::<Dav1dSettings>::uninit();
        let settings_ptr = NonNull::new(settings_uninit.as_mut_ptr()).expect("stack pointer is non-null");
        // SAFETY: `settings_ptr` points to a writable stack `MaybeUninit<Dav1dSettings>`, which
        // `dav1d_default_settings` fully initializes via `ptr::write`.
        let mut settings = unsafe {
            dav1d_default_settings(settings_ptr);
            settings_uninit.assume_init()
        };

        settings.n_threads = threads.clamp(1, 256) as c_int;
        settings.max_frame_delay = 1;
        settings.strict_std_compliance = 0;
        settings.frame_size_limit = FRAME_SIZE_LIMIT;
        // SAFETY: Both `cookie` and `callback` are `None`, which disables logging without calling
        // any callback (matching `rav1d-safe`'s `logger: None`).
        settings.logger = unsafe { Dav1dLogger::new(None, None) };

        let mut ctx: Option<Dav1dContext> = None;
        // SAFETY: `ctx` and `settings` are valid, aligned stack values initialized for the call.
        // On success `dav1d_open` writes `Some(Dav1dContext)` into `ctx`; on failure it writes `None`.
        let res = unsafe { dav1d_open(NonNull::new(&raw mut ctx), NonNull::new(&raw mut settings)) };
        if res.0 != 0 {
            // `dav1d_open` guarantees `ctx` is `None` on failure, so wrapping in `Self` would be a
            // no-op; still wrap via `Self(ctx)` so any unexpected handle would be closed.
            drop(Self(ctx));
            return Err(VideoError::Backend(format!("AV1 decoder init failed: error {}", res.0)));
        }
        if ctx.is_none() {
            return Err(VideoError::Backend("AV1 decoder init returned null context".into()));
        }
        Ok(Self(ctx))
    }

    pub(super) fn send_data(&mut self, data: &mut Data) -> Result<(), SendError> {
        let Some(ctx) = self.0 else {
            return Err(SendError::Other(-1));
        };
        // SAFETY: `ctx` came from `dav1d_open` and has not been closed; `&mut data.0` is a valid,
        // initialized `Dav1dData` (either empty or from `dav1d_data_create`). On `Ok`, `dav1d_send_data`
        // takes ownership and clears `data.0`; on error, `data.0` remains valid and owned by `data`.
        let res = unsafe { dav1d_send_data(Some(ctx), NonNull::new(&raw mut data.0)) };
        match res.0 {
            0 => Ok(()),
            ERR_EAGAIN => Err(SendError::Again),
            code => Err(SendError::Other(code)),
        }
    }

    pub(super) fn get_picture(&mut self) -> Result<Option<Picture>, c_int> {
        let Some(ctx) = self.0 else {
            return Err(-1);
        };
        let mut pic = Picture(Dav1dPicture::default());
        // SAFETY: `ctx` came from `dav1d_open` and has not been closed; `&mut pic.0` is a valid,
        // initialized `Dav1dPicture`. Wrapping `pic` beforehand ensures `dav1d_picture_unref` runs
        // on drop even if a future call path returns early.
        let res = unsafe { dav1d_get_picture(Some(ctx), NonNull::new(&raw mut pic.0)) };
        match res.0 {
            0 => Ok(Some(pic)),
            ERR_EAGAIN => Ok(None),
            code => Err(code),
        }
    }

    pub(super) fn flush(&mut self) {
        if let Some(ctx) = self.0 {
            // SAFETY: `ctx` came from `dav1d_open` and has not been closed.
            unsafe { dav1d_flush(ctx) };
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: `self.0` holds `Some(ctx)` from `dav1d_open` or `None`. `dav1d_close` takes the
        // context and sets `self.0` to `None`, so it is closed at most once.
        unsafe { dav1d_close(NonNull::new(&raw mut self.0)) };
    }
}

/// Owning wrapper around `Dav1dData`; always unreferences on drop.
pub(super) struct Data(Dav1dData);

impl Data {
    pub(super) fn empty() -> Self {
        Self(Dav1dData::default())
    }

    pub(super) fn from_slice(bytes: &[u8]) -> Result<Self, VideoError> {
        if bytes.is_empty() {
            return Ok(Self::empty());
        }
        // `dav1d_data_create` rejects sizes above `usize::MAX / 2`.
        if bytes.len() > usize::MAX / 2 {
            return Err(VideoError::Decode("AV1 packet exceeds maximum supported size".into()));
        }
        let mut data = Self(Dav1dData::default());
        // SAFETY: `&mut data.0` is a valid, initialized `Dav1dData`. On success `dav1d_data_create`
        // returns a writable pointer to a freshly allocated buffer of `bytes.len()` bytes stored
        // inside `data.0`, which `Data::drop` unreferences.
        let dst = unsafe { dav1d_data_create(NonNull::new(&raw mut data.0), bytes.len()) };
        if dst.is_null() {
            return Err(VideoError::Backend("AV1 packet buffer allocation failed".into()));
        }
        // SAFETY: `dst` points to a fresh, writable, non-overlapping buffer of `bytes.len()` bytes
        // owned by `data.0`; `bytes` is valid for reads of `bytes.len()` bytes.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
        Ok(data)
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid `Dav1dData` (empty or returned by `dav1d_data_create` /
        // `dav1d_send_data`). `dav1d_data_unref` safely handles already-empty values.
        unsafe { dav1d_data_unref(NonNull::new(&raw mut self.0)) };
    }
}

/// Owning wrapper around `Dav1dPicture`; always unreferences on drop.
pub(super) struct Picture(Dav1dPicture);

impl Picture {
    pub(super) fn width(&self) -> c_int {
        self.0.p.w
    }

    pub(super) fn height(&self) -> c_int {
        self.0.p.h
    }

    pub(super) fn bit_depth(&self) -> c_int {
        self.0.p.bpc
    }

    pub(super) fn pixel_layout(&self) -> Dav1dPixelLayout {
        self.0.p.layout
    }

    /// Reads `(color_range, matrix_coefficients)` from the sequence header if present.
    pub(super) fn color_info(&self) -> Option<(u8, Dav1dMatrixCoefficients)> {
        let seq_hdr = self.0.seq_hdr?;
        // SAFETY: `dav1d_get_picture` keeps `seq_hdr_ref` alive inside `self.0` until
        // `dav1d_picture_unref` runs in `Drop`, so `seq_hdr` points to a valid, immutable
        // `Dav1dSequenceHeader` for the duration of `&self`.
        let hdr = unsafe { seq_hdr.as_ref() };
        Some((hdr.color_range, hdr.mtrx))
    }

    /// Returns an iterator over the `height` rows of plane `plane`, each exactly
    /// `width * bytes_per_sample` bytes, validating dimensions, pointer presence, stride magnitude
    /// (supporting negative strides), and row-offset arithmetic.
    pub(super) fn plane_rows(
        &self,
        plane: usize,
        width: usize,
        height: usize,
        bytes_per_sample: usize,
    ) -> Result<PlaneRows<'_>, VideoError> {
        let name = match plane {
            0 => "Y",
            1 => "U",
            2 => "V",
            _ => return Err(VideoError::Decode(format!("invalid AV1 plane index {plane}"))),
        };
        let ptr = self.0.data[plane].ok_or_else(|| VideoError::Decode(format!("AV1 I420 frame missing {name} plane")))?;
        let stride = self.0.stride[usize::from(plane != 0)];
        // SAFETY: `self.0` owns the picture buffer via `self.0.r#ref` until `Drop` calls
        // `dav1d_picture_unref`. `rav1d` guarantees each present plane pointer addresses `height`
        // readable rows of `width * bytes_per_sample` bytes separated by `stride` bytes (when
        // `stride < 0`, `ptr` points to the first row, which lies at the highest row address).
        unsafe { PlaneRows::new(ptr.as_ptr().cast::<u8>(), stride, width, height, bytes_per_sample) }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid `Dav1dPicture` (default-empty or populated by
        // `dav1d_get_picture`). `dav1d_picture_unref` safely handles empty pictures.
        unsafe { dav1d_picture_unref(NonNull::new(&raw mut self.0)) };
    }
}

/// Checked row iterator over a strided picture plane (supports positive and negative strides).
pub(super) struct PlaneRows<'a> {
    base: *const u8,
    stride: isize,
    row_bytes: usize,
    height: usize,
    next_row: usize,
    _lifetime: PhantomData<&'a [u8]>,
}

impl PlaneRows<'_> {
    /// # Safety
    ///
    /// If validation succeeds, for every `row` in `0..height` the byte range
    /// `[base.byte_offset(row * stride), base.byte_offset(row * stride) + row_bytes)` must lie
    /// inside a single live, initialized allocation readable for the iterator's lifetime.
    unsafe fn new(base: *const u8, stride: isize, width: usize, height: usize, bytes_per_sample: usize) -> Result<Self, VideoError> {
        if base.is_null() {
            return Err(VideoError::Decode("AV1 plane pointer is null".into()));
        }
        if width == 0 || height == 0 {
            return Err(VideoError::Decode(format!("invalid AV1 plane dimensions {width}x{height}")));
        }
        if bytes_per_sample != 1 && bytes_per_sample != 2 {
            return Err(VideoError::Decode(format!("invalid AV1 plane bytes per sample {bytes_per_sample}")));
        }
        let row_bytes = width.checked_mul(bytes_per_sample).ok_or_else(|| VideoError::Decode("AV1 plane row size overflow".into()))?;
        let abs_stride =
            stride.checked_abs().filter(|&s| s > 0).ok_or_else(|| VideoError::Decode(format!("invalid AV1 plane stride {stride}")))?;
        if (abs_stride as usize) < row_bytes {
            return Err(VideoError::Decode(format!("invalid AV1 plane stride {stride} for {row_bytes}-byte row")));
        }
        // Any single allocation spans at most `isize::MAX` bytes; this also guarantees
        // `row * stride` fits in `isize` for every `0 <= row < height`.
        if isize::try_from(height).ok().and_then(|h| h.checked_mul(abs_stride)).is_none() {
            return Err(VideoError::Decode("AV1 plane byte span overflows isize".into()));
        }
        if row_bytes.checked_mul(height).is_none() {
            return Err(VideoError::Decode("AV1 plane packed size overflows usize".into()));
        }
        Ok(Self { base, stride, row_bytes, height, next_row: 0, _lifetime: PhantomData })
    }
}

impl<'a> Iterator for PlaneRows<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        if self.next_row >= self.height {
            return None;
        }
        let row = self.next_row as isize;
        self.next_row += 1;
        // SAFETY: `PlaneRows::new` verified `0 <= row < height`, `(height - 1) * stride` fits in
        // `isize`, and guaranteed that `[base.byte_offset(row * stride), +row_bytes)` is valid,
        // initialized, and readable for `'a`. `u8` has alignment 1.
        let row_slice = unsafe {
            let row_ptr = self.base.byte_offset(row * self.stride);
            slice::from_raw_parts(row_ptr, self.row_bytes)
        };
        Some(row_slice)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.height - self.next_row;
        (rem, Some(rem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_rows_handles_positive_and_negative_stride() {
        // 3 rows of 4 bytes with stride 6 (2 bytes of padding per row).
        let storage: Vec<u8> = vec![
            1, 2, 3, 4, 99, 99, // memory row 0
            5, 6, 7, 8, 99, 99, // memory row 1
            9, 10, 11, 12, 99, 99, // memory row 2
        ];

        // SAFETY: `storage` holds 3 rows at stride 6, and `pos` points to memory row 0.
        let pos = unsafe { PlaneRows::new(storage.as_ptr(), 6, 4, 3, 1) }.expect("positive stride");
        assert_eq!(pos.collect::<Vec<_>>(), vec![&[1, 2, 3, 4][..], &[5, 6, 7, 8][..], &[9, 10, 11, 12][..]]);

        // With negative stride -6, base points to memory row 2 (top row of the picture).
        // SAFETY: `storage` has 3 rows at stride 6; offset 12 is memory row 2 and stepping by -6
        // stays inside `storage` for all 3 rows.
        let neg = unsafe { PlaneRows::new(storage.as_ptr().wrapping_add(12), -6, 4, 3, 1) }.expect("negative stride");
        assert_eq!(neg.collect::<Vec<_>>(), vec![&[9, 10, 11, 12][..], &[5, 6, 7, 8][..], &[1, 2, 3, 4][..]]);
    }

    #[test]
    fn plane_rows_rejects_bad_stride_and_overflow() {
        let buf = [0u8; 16];
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), 0, 4, 2, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), 3, 4, 2, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), -3, 4, 2, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), isize::MIN, 4, 2, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), isize::MAX, 4, 3, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), 8, 4, 0, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), 8, 0, 2, 1) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(buf.as_ptr(), 8, 4, 2, 3) }.is_err());
        // SAFETY: validation fails before any pointer dereference or offset.
        assert!(unsafe { PlaneRows::new(ptr::null(), 8, 4, 2, 1) }.is_err());
    }
}

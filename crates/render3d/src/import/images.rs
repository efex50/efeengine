//! Embedded PNGs: every header is read and the decoded sizes added up before anything inflates.

use std::collections::BTreeSet;
use std::sync::Arc;

use efeengine_core::render::{Image, PngDecoder};

use super::check::{ImageSource, Warnings};
use super::limits::{Result, invalid, limit, unsupported};
use crate::contract::{ImportError, ImportErrorKind, ImportLimits, Location, MaterialAsset, TextureRef};

fn bad(i: usize, message: impl Into<String>) -> ImportError {
    ImportError::new(Location::Image(i as u32), ImportErrorKind::Image(message.into()))
}

fn bytes<'a>(bin: &'a [u8], source: &ImageSource, i: usize) -> Result<&'a [u8]> {
    bin.get(source.range.clone()).ok_or_else(|| bad(i, "outside the buffer"))
}

/// Width and height from the IHDR chunk, which has to come first.
fn dimensions(png: &[u8], i: usize) -> Result<(u32, u32)> {
    let header = png.get(..24).filter(|h| h.starts_with(b"\x89PNG\r\n\x1a\n") && h.get(8..16) == Some(b"\0\0\0\x0dIHDR".as_slice()));
    let word = |from: usize| header.and_then(|h| h.get(from..from + 4)).and_then(|w| <[u8; 4]>::try_from(w).ok()).map(u32::from_be_bytes);
    word(16).zip(word(20)).filter(|&(w, h)| w > 0 && h > 0).ok_or_else(|| bad(i, "not a PNG file"))
}

fn slots(m: &mut MaterialAsset) -> impl Iterator<Item = &mut TextureRef> {
    [&mut m.base_image, &mut m.mr_image, &mut m.normal_image].into_iter().flatten()
}

/// The images that the materials use, to be decoded one by one.
pub(super) struct ImagePlan {
    /// File indices, ascending.
    pub used: Vec<usize>,
}

/// Renumber the materials' image references to the used images and check their headers.
/// `other_bytes` is what the model already takes.
pub(super) fn plan(
    materials: &mut [MaterialAsset],
    sources: &[ImageSource],
    bin: &[u8],
    limits: &ImportLimits,
    other_bytes: u64,
    warnings: &mut Warnings,
) -> Result<ImagePlan> {
    let used: BTreeSet<usize> = materials.iter_mut().flat_map(|m| slots(m).map(|t| t.image as usize)).collect();
    for (i, source) in sources.iter().enumerate() {
        if !source.png && !used.contains(&i) {
            warnings.ignored(Location::Image(i as u32), "JPEG image");
        }
    }
    let used: Vec<usize> = used.into_iter().collect();
    let mut total = 0u64;
    for &i in &used {
        let source = sources.get(i).ok_or_else(|| invalid(Location::Image(i as u32), "image index is out of range"))?;
        if !source.png {
            return Err(unsupported(Location::Image(i as u32), "JPEG images"));
        }
        let (w, h) = dimensions(bytes(bin, source, i)?, i)?;
        let at = Location::Image(i as u32);
        limit(at, "image dimension", u64::from(w.max(h)), u64::from(limits.image_dimension))?;
        // `image_dimension` bounds both sides only if the caller's is sane: do not overflow
        total = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(4).saturating_add(total);
        limit(at, "decoded image bytes", total, limits.decoded_image_bytes)?;
        limit(at, "model bytes", total.saturating_add(other_bytes), limits.model_bytes)?;
    }
    for m in materials {
        for slot in slots(m) {
            let new = used.binary_search(&(slot.image as usize)).map_err(|_| invalid(Location::File, "image index is out of range"))?;
            slot.image = new as u32;
        }
    }
    Ok(ImagePlan { used })
}

/// Image data one step inflates: about a millisecond of work.
const STEP_BYTES: usize = 128 << 10;

/// An image in the middle of being decoded.
pub(super) struct Decoding {
    decoder: PngDecoder,
    expected: (u32, u32),
}

/// Read image `i`'s chunks.
pub(super) fn open(sources: &[ImageSource], bin: &[u8], i: usize) -> Result<Decoding> {
    let source = sources.get(i).ok_or_else(|| bad(i, "image index is out of range"))?;
    let png = bytes(bin, source, i)?;
    let expected = dimensions(png, i)?;
    let decoder = PngDecoder::new(png).map_err(|e| bad(i, e.to_string()))?;
    if decoder.size() != expected {
        return Err(bad(i, "the decoded size is not the header's"));
    }
    Ok(Decoding { decoder, expected })
}

impl Decoding {
    /// The next rows; `Some` when the image is done.
    pub(super) fn step(&mut self, i: usize) -> Result<Option<Arc<Image>>> {
        let image = self.decoder.step(STEP_BYTES).map_err(|e| bad(i, e.to_string()))?;
        if image.as_ref().is_some_and(|image| image.size() != self.expected) {
            return Err(bad(i, "the decoded size is not the header's"));
        }
        Ok(image.map(Arc::new))
    }
}

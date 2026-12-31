//! PNG header validation and pixel decoding for mod sprite shader texture assets.
//!
//! Uses `efeengine_core::render::PngDecoder` (pure Rust, works on native and wasm32) after
//! checking the compressed size, PNG signature and `IHDR` dimensions so oversized or non-PNG files
//! are refused before allocating image buffers.

use efeengine_core::render::{Image, PngDecoder};

use crate::shader::{MAX_SPRITE_TEXTURE_BYTES, MAX_SPRITE_TEXTURE_DIM, MAX_SPRITE_TEXTURE_FILE_BYTES};

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// Signature (8) + length (4) + `IHDR` (4) + IHDR payload (13) + CRC (4).
const MIN_IHDR_BYTES: usize = 33;
/// Bytes fed to `PngDecoder::step` per iteration.
const DECODE_STEP: usize = 1 << 20;

/// Check compressed size, PNG signature and `IHDR` dimensions without decoding pixels.
///
/// Returns `(width, height)` guaranteed to be within `1..=MAX_SPRITE_TEXTURE_DIM`.
pub(super) fn check_png_header(path: &str, bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() > MAX_SPRITE_TEXTURE_FILE_BYTES {
        return Err(format!("shader texture `{path}`: {} bytes exceeds file limit of {MAX_SPRITE_TEXTURE_FILE_BYTES} bytes", bytes.len()));
    }
    if bytes.len() < MIN_IHDR_BYTES || bytes[..8] != PNG_SIGNATURE {
        return Err(format!("shader texture `{path}`: not a PNG file (bad signature or truncated header)"));
    }
    let chunk_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let chunk_kind = &bytes[12..16];
    if chunk_kind != b"IHDR" || chunk_len != 13 {
        return Err(format!("shader texture `{path}`: invalid PNG (first chunk must be a 13-byte IHDR)"));
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err(format!("shader texture `{path}`: invalid zero dimensions ({width}x{height})"));
    }
    if width > MAX_SPRITE_TEXTURE_DIM || height > MAX_SPRITE_TEXTURE_DIM {
        return Err(format!(
            "shader texture `{path}`: {width}x{height} exceeds limit of {MAX_SPRITE_TEXTURE_DIM}x{MAX_SPRITE_TEXTURE_DIM}"
        ));
    }
    let decoded = decoded_rgba_bytes(width, height)?;
    if decoded > MAX_SPRITE_TEXTURE_BYTES {
        return Err(format!("shader texture `{path}`: decoded size {decoded} bytes exceeds limit of {MAX_SPRITE_TEXTURE_BYTES} bytes"));
    }
    Ok((width, height))
}

/// Number of decoded RGBA8 bytes for a `width x height` image.
pub(super) fn decoded_rgba_bytes(width: u32, height: u32) -> Result<usize, String> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| format!("shader texture dimensions overflow ({width}x{height})"))
}

/// Validate the PNG header first and then decode the image into RGBA8 pixels.
pub(super) fn decode_png(path: &str, bytes: &[u8]) -> Result<Image, String> {
    check_png_header(path, bytes)?;
    let mut decoder = PngDecoder::new(bytes).map_err(|e| format!("shader texture `{path}`: {e}"))?;
    let (w, h) = decoder.size();
    if w == 0 || h == 0 || w > MAX_SPRITE_TEXTURE_DIM || h > MAX_SPRITE_TEXTURE_DIM {
        return Err(format!("shader texture `{path}`: {w}x{h} exceeds limit of {MAX_SPRITE_TEXTURE_DIM}x{MAX_SPRITE_TEXTURE_DIM}"));
    }
    loop {
        if let Some(image) = decoder.step(DECODE_STEP).map_err(|e| format!("shader texture `{path}`: {e}"))? {
            return Ok(image);
        }
    }
}

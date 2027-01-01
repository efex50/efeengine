//! Web backend cache for 9-slice texture object URLs.
//!
//! Each texture version referenced by a `NineSliceStyle` (inline on any node, or anywhere in the
//! theme) is PNG-encoded once into a `Blob` and exposed via a CSS custom property on the UI root:
//! - `--efui-tex-<id>: url("blob:...")` (`border-image-source`)
//! - `--efui-tex-bg-<id>: transparent` (hides `background-color` while the texture is loaded)
//! - `--efui-tex-ol-<id>: solid` (enables the inset `outline` fallback for `Style::border`)
//!
//! Pure `Image` nodes never trigger encoding. Replaced textures revoke the previous URL before
//! swapping; removed textures and backend drop revoke all associated URLs and clear the custom
//! properties so CSS falls back cleanly to `none` and `background-color`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::Image;
use wasm_bindgen::JsValue;
use web_sys::{Blob, BlobPropertyBag, HtmlElement, Url};

use crate::backend::{ImageIdExt, UiBackendCx};
use crate::style::Style;
use crate::theme::{StateStyles, Theme};
use crate::tree::UiTree;

struct CachedUrl {
    url: String,
    /// Weak pointer to the `Arc<Image>` version this URL was encoded from (prevents ABA reuse
    /// without keeping a copy of the RGBA pixel buffer alive).
    image: Weak<Image>,
}

/// Manages one browser object URL per loaded 9-slice texture version and mirrors them onto the
/// UI root element as CSS custom properties.
#[derive(Default)]
pub(super) struct NineSliceUrls {
    urls: HashMap<TextureHandle, CachedUrl>,
}

impl NineSliceUrls {
    pub fn sync(&mut self, root: &HtmlElement, tree: &UiTree, theme: &Theme, cx: &UiBackendCx) {
        let style = root.style();

        for h in &cx.removed_images {
            if let Some(old) = self.urls.remove(h) {
                let _ = Url::revoke_object_url(&old.url);
                let _ = style.remove_property(&format!("--efui-tex-{}", h.id));
                let _ = style.remove_property(&format!("--efui-tex-bg-{}", h.id));
                let _ = style.remove_property(&format!("--efui-tex-ol-{}", h.id));
            }
        }

        if cx.images.is_empty() {
            return;
        }
        let needed = collect_nine_textures(tree, theme);
        if needed.is_empty() {
            return;
        }

        for (h, img) in &cx.images {
            if !needed.contains(h) {
                continue;
            }
            if let Some(existing) = self.urls.get(h)
                && Weak::ptr_eq(&existing.image, &Arc::downgrade(img))
            {
                continue;
            }
            let Some(url) = make_object_url(img) else {
                super::state::warn("could not create blob URL for 9-slice texture");
                continue;
            };
            if let Some(old) = self.urls.insert(*h, CachedUrl { url: url.clone(), image: Arc::downgrade(img) }) {
                let _ = Url::revoke_object_url(&old.url);
            }
            let _ = style.set_property(&format!("--efui-tex-{}", h.id), &format!("url(\"{url}\")"));
            let _ = style.set_property(&format!("--efui-tex-bg-{}", h.id), "transparent");
            let _ = style.set_property(&format!("--efui-tex-ol-{}", h.id), "solid");
        }
    }
}

impl Drop for NineSliceUrls {
    fn drop(&mut self) {
        for (_, cached) in self.urls.drain() {
            let _ = Url::revoke_object_url(&cached.url);
        }
    }
}

fn make_object_url(img: &Image) -> Option<String> {
    let (w, h) = img.size();
    if w == 0 || h == 0 {
        return None;
    }
    let png = encode_png_stored(w, h, img.rgba8());
    // Copy into a JS-owned array first: with wasm threads the wasm memory is a
    // SharedArrayBuffer, and Blob rejects views into shared memory.
    let bytes = js_sys::Uint8Array::new_with_length(png.len() as u32);
    bytes.copy_from(&png);
    let parts = js_sys::Array::of1(&bytes);
    let bag = BlobPropertyBag::new();
    bag.set_type("image/png");
    let blob = Blob::new_with_u8_array_sequence_and_options(&JsValue::from(parts), &bag).ok()?;
    Url::create_object_url_with_blob(&blob).ok()
}

/// Uncompressed PNG encoder (stored deflate blocks) used on wasm32, where core's `encode_png`
/// is compiled out.
fn encode_png_stored(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = Vec::with_capacity(4 + data.len());
        body.extend_from_slice(kind);
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks(stride) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn collect_style(style: &Style, out: &mut HashSet<TextureHandle>) {
    if let Some(ns) = style.nine_slice {
        out.insert(ns.image.texture());
    }
}

fn collect_state(ss: &StateStyles, out: &mut HashSet<TextureHandle>) {
    for s in [&ss.normal, &ss.hovered, &ss.pressed, &ss.focused, &ss.disabled] {
        collect_style(s, out);
    }
}

fn collect_nine_textures(tree: &UiTree, theme: &Theme) -> HashSet<TextureHandle> {
    let mut out = HashSet::new();
    collect_style(&theme.base, &mut out);
    for ss in theme.kinds.values() {
        collect_state(ss, &mut out);
    }
    for ss in theme.classes.values() {
        collect_state(ss, &mut out);
    }
    for (_, n) in tree.iter() {
        collect_style(n.style(), &mut out);
    }
    out
}

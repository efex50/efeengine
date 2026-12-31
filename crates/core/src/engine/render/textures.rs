//! The texture store: CPU-side images with handles, and the queue of changes the render
//! extract hands to the renderer (each change exactly once).
//!
//! The store holds pixels only (and ids + sizes for GPU-owned handles); creating GPU textures is
//! the renderer's job (it learns what to create, replace or drop from `RenderFrame::textures`).
//! No wgpu object ever lives here: GPU-owned textures travel through [`GpuAttachments`].

use std::collections::HashMap;
use std::sync::Arc;

use crate::engine::components::TextureHandle;

/// Why an [`Image`] or a store operation was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TextureError {
    #[error("an image must be at least 1x1 (got {0}x{1})")]
    Empty(u32, u32),
    #[error("a {width}x{height} RGBA8 image needs {expected} bytes, got {got}")]
    WrongLength { width: u32, height: u32, expected: usize, got: usize },
    #[error("no texture with id {0}")]
    NoSuchTexture(u32),
    #[error("the {plane} plane of a {width}x{height} YUV image needs {expected} bytes, got {got}")]
    WrongPlaneLength { plane: &'static str, width: u32, height: u32, expected: usize, got: usize },
}

/// An 8-bit planar YUV 4:2:0 image (I420: full-size Y, then half-size U and V, each plane tightly
/// packed). Only the SDL renderer shows these (`SDL_UpdateYUVTexture`); see
/// [`Textures::replace_yuv`]. The wgpu renderers ignore [`TextureChanges::yuv`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YuvImage {
    width: u32,
    height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    /// BT.709 coefficients when true, BT.601 when false.
    pub bt709: bool,
    /// Full range (0..255) when true, limited (16..235 / 16..240) when false.
    pub full_range: bool,
}

impl YuvImage {
    /// Checks the non-zero size and the plane lengths (`width * height` for Y,
    /// `ceil(width / 2) * ceil(height / 2)` for U and V).
    pub fn new(width: u32, height: u32, y: Vec<u8>, u: Vec<u8>, v: Vec<u8>, bt709: bool, full_range: bool) -> Result<Self, TextureError> {
        if width == 0 || height == 0 {
            return Err(TextureError::Empty(width, height));
        }
        let (uw, uh) = (width.div_ceil(2), height.div_ceil(2));
        let y_len = width as usize * height as usize;
        let uv_len = uw as usize * uh as usize;
        for (plane, got, expected) in [("Y", y.len(), y_len), ("U", u.len(), uv_len), ("V", v.len(), uv_len)] {
            if got != expected {
                return Err(TextureError::WrongPlaneLength { plane, width, height, expected, got });
            }
        }
        Ok(Self { width, height, y, u, v, bt709, full_range })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Chroma plane size `(ceil(width / 2), ceil(height / 2))`.
    pub fn uv_size(&self) -> (u32, u32) {
        (self.width.div_ceil(2), self.height.div_ceil(2))
    }

    pub fn y(&self) -> &[u8] {
        &self.y
    }

    pub fn u(&self) -> &[u8] {
        &self.u
    }

    pub fn v(&self) -> &[u8] {
        &self.v
    }
}

/// A decoded image: `width * height` pixels, 4 bytes each (R, G, B, A, straight alpha, sRGB
/// encoded), row by row from the top-left. Immutable once built (the fields are private so
/// the length invariant holds); the store shares it as `Arc<Image>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba8: Vec<u8>,
}

impl Image {
    /// Checks `rgba8.len() == width * height * 4` and a non-zero size.
    pub fn new(width: u32, height: u32, rgba8: Vec<u8>) -> Result<Self, TextureError> {
        if width == 0 || height == 0 {
            return Err(TextureError::Empty(width, height));
        }
        let expected = width as usize * height as usize * 4;
        if rgba8.len() != expected {
            return Err(TextureError::WrongLength { width, height, expected, got: rgba8.len() });
        }
        Ok(Self { width, height, rgba8 })
    }

    /// An image filled with one colour. Panics if `width` or `height` is 0.
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let rgba8 = rgba.iter().copied().cycle().take(width as usize * height as usize * 4).collect();
        Self::new(width, height, rgba8).expect("solid image")
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The pixels, 4 bytes each, rows from the top.
    pub fn rgba8(&self) -> &[u8] {
        &self.rgba8
    }
}

/// GPU textures staged by a [`GpuPrepare`](super::GpuPrepare) hook for the renderers.
///
/// Main thread only, and deliberately not `Send` on wasm (a `wgpu::Texture` must be created,
/// used and dropped on the browser main thread). It is owned by the `Engine` as a plain field and
/// is never an ECS resource, so worker threads cannot reach (or drop) a wgpu object.
#[derive(Debug, Default)]
pub struct GpuAttachments {
    staged: Vec<(TextureHandle, wgpu::Texture)>,
}

impl GpuAttachments {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stage `texture` as the backing of the GPU handle `handle` (made with
    /// [`Textures::add_gpu`]) and set the handle's logical size from it. A later attach for the
    /// same handle before the engine takes the staged textures replaces this one.
    pub fn attach(&mut self, textures: &mut Textures, handle: TextureHandle, texture: wgpu::Texture) -> Result<(), TextureError> {
        if !textures.is_gpu(handle) {
            return Err(TextureError::NoSuchTexture(handle.id));
        }
        textures.resize_gpu(handle, texture.width().max(1), texture.height().max(1))?;
        self.staged.retain(|(h, _)| *h != handle);
        self.staged.push((handle, texture));
        Ok(())
    }

    /// Take everything staged (the engine does this each frame and hands it to the renderers).
    pub fn take(&mut self) -> Vec<(TextureHandle, wgpu::Texture)> {
        std::mem::take(&mut self.staged)
    }

    pub fn len(&self) -> usize {
        self.staged.len()
    }

    pub fn is_empty(&self) -> bool {
        self.staged.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(TextureHandle, wgpu::Texture)> {
        self.staged.iter()
    }
}

/// New pixels for a rectangle of an existing texture (top-left at `x`, `y`; the size is the
/// image's). A patch that does not fit inside the texture is ignored.
#[derive(Clone, Debug)]
pub struct TexturePatch {
    pub handle: TextureHandle,
    pub x: u32,
    pub y: u32,
    pub image: Arc<Image>,
}

/// What changed in the store since the last frame. Handed over once, in `RenderFrame`.
#[derive(Clone, Debug, Default)]
pub struct TextureChanges {
    /// New textures: create the GPU texture and upload the image.
    pub added: Vec<(TextureHandle, Arc<Image>)>,
    /// Existing textures whose image was replaced (the size may differ).
    pub updated: Vec<(TextureHandle, Arc<Image>)>,
    /// YUV frames for the SDL renderer (`SDL_UpdateYUVTexture`), see [`Textures::replace_yuv`];
    /// the wgpu renderers ignore them. Processed before `removed`.
    pub yuv: Vec<(TextureHandle, Arc<YuvImage>)>,
    /// Sub-rectangle updates, applied after `added` / `updated` (overlays use them for glyph
    /// atlases; the store itself never produces them).
    pub patches: Vec<TexturePatch>,
    /// Textures that are gone: drop their GPU resources.
    pub removed: Vec<TextureHandle>,
}

impl TextureChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.yuv.is_empty() && self.patches.is_empty() && self.removed.is_empty()
    }

    /// Append all changes from `other` into `self`.
    pub fn merge(&mut self, other: TextureChanges) {
        self.added.extend(other.added);
        self.updated.extend(other.updated);
        self.yuv.extend(other.yuv);
        self.patches.extend(other.patches);
        self.removed.extend(other.removed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Added(u32),
    Updated(u32),
    Removed(u32),
}

/// The texture store (a resource). Handles are never reused; id 0 is reserved for "none".
#[derive(Debug)]
pub struct Textures {
    images: HashMap<u32, Arc<Image>>,
    gpu_sizes: HashMap<u32, (u32, u32)>,
    next_id: u32,
    revision: u64,
    pending: Vec<Op>,
    /// YUV frames queued by [`replace_yuv`](Self::replace_yuv), at most one per handle (the last wins).
    pending_yuv: Vec<(TextureHandle, Arc<YuvImage>)>,
}

impl Default for Textures {
    fn default() -> Self {
        Self { images: HashMap::new(), gpu_sizes: HashMap::new(), next_id: 1, revision: 0, pending: Vec::new(), pending_yuv: Vec::new() }
    }
}

impl Textures {
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Store `image` and queue it as added.
    pub fn add(&mut self, image: Image) -> TextureHandle {
        let id = self.alloc_id();
        self.images.insert(id, Arc::new(image));
        self.revision = self.revision.wrapping_add(1);
        self.pending.push(Op::Added(id));
        TextureHandle { id }
    }

    /// Allocate a GPU-owned texture handle of `(width, height)` without allocating a CPU image.
    pub fn add_gpu(&mut self, width: u32, height: u32) -> TextureHandle {
        let id = self.alloc_id();
        self.gpu_sizes.insert(id, (width.max(1), height.max(1)));
        self.revision = self.revision.wrapping_add(1);
        TextureHandle { id }
    }

    /// Update the logical size of a GPU-owned texture handle.
    pub fn resize_gpu(&mut self, handle: TextureHandle, width: u32, height: u32) -> Result<(), TextureError> {
        let Some(size) = self.gpu_sizes.get_mut(&handle.id) else {
            return Err(TextureError::NoSuchTexture(handle.id));
        };
        *size = (width.max(1), height.max(1));
        Ok(())
    }

    /// Whether `handle` refers to a GPU-owned texture.
    pub fn is_gpu(&self, handle: TextureHandle) -> bool {
        self.gpu_sizes.contains_key(&handle.id)
    }

    /// Replace the image of `handle` (any size) and queue it as updated.
    /// Also accepts handles reserved with [`add_gpu`](Self::add_gpu) (used when a plugin falls
    /// back to CPU uploads, such as SDL rendering mode or headless tests).
    pub fn replace(&mut self, handle: TextureHandle, image: Image) -> Result<(), TextureError> {
        if let Some(slot) = self.images.get_mut(&handle.id) {
            *slot = Arc::new(image);
            self.pending.push(Op::Updated(handle.id));
            return Ok(());
        }
        if self.gpu_sizes.remove(&handle.id).is_some() {
            self.images.insert(handle.id, Arc::new(image));
            self.pending.push(Op::Updated(handle.id));
            return Ok(());
        }
        Err(TextureError::NoSuchTexture(handle.id))
    }

    /// Show a planar YUV frame on `handle` (SDL mode only: the SDL renderer uploads it with
    /// `SDL_UpdateYUVTexture` and converts on the GPU or in its software path, which saves the CPU
    /// colour conversion of [`replace`](Self::replace)). `handle` must be a GPU-owned one
    /// ([`add_gpu`](Self::add_gpu), and not yet [`replace`](Self::replace)d with an image); its
    /// logical size becomes the frame's size, and a later frame for the same handle replaces a
    /// queued one. The wgpu renderers do not draw these, so use it only after the engine
    /// resolved to SDL mode.
    pub fn replace_yuv(&mut self, handle: TextureHandle, image: YuvImage) -> Result<(), TextureError> {
        let Some(size) = self.gpu_sizes.get_mut(&handle.id) else {
            return Err(TextureError::NoSuchTexture(handle.id));
        };
        *size = image.size();
        self.pending_yuv.retain(|(h, _)| *h != handle);
        self.pending_yuv.push((handle, Arc::new(image)));
        Ok(())
    }

    /// Remove `handle`; `false` if there was no such texture.
    pub fn remove(&mut self, handle: TextureHandle) -> bool {
        let removed_cpu = self.images.remove(&handle.id).is_some();
        let removed_gpu = self.gpu_sizes.remove(&handle.id).is_some();
        if removed_cpu || removed_gpu {
            self.revision = self.revision.wrapping_add(1);
            self.pending_yuv.retain(|(h, _)| *h != handle);
            self.pending.push(Op::Removed(handle.id));
            true
        } else {
            false
        }
    }

    /// Decode PNG `bytes` (all targets; use `include_bytes!` for assets that ship with a web
    /// build) and [`add`](Self::add) the image.
    pub fn add_png(&mut self, bytes: &[u8]) -> Result<TextureHandle, super::png::PngError> {
        Ok(self.add(Image::from_png(bytes)?))
    }

    /// Read a PNG file and [`add`](Self::add) it. Native only (the web has no file system).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_png(&mut self, path: impl AsRef<std::path::Path>) -> Result<TextureHandle, super::png::PngError> {
        let bytes = efeengine_platform::fs::native::read(path.as_ref(), u64::MAX)
            .map_err(|e| super::png::PngError::Io(format!("{}: {e}", path.as_ref().display())))?;
        self.add_png(&bytes)
    }

    pub fn get(&self, handle: TextureHandle) -> Option<&Arc<Image>> {
        self.images.get(&handle.id)
    }

    /// `(width, height)` of the texture, if it exists.
    pub fn size(&self, handle: TextureHandle) -> Option<(u32, u32)> {
        self.images.get(&handle.id).map(|i| i.size()).or_else(|| self.gpu_sizes.get(&handle.id).copied())
    }

    /// Whether `handle` refers to a live CPU or GPU-owned texture.
    pub fn contains(&self, handle: TextureHandle) -> bool {
        self.images.contains_key(&handle.id) || self.gpu_sizes.contains_key(&handle.id)
    }

    /// Monotonic counter bumped whenever a texture handle is added or removed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Iterate over every live CPU and GPU-owned texture handle id.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.images.keys().chain(self.gpu_sizes.keys()).copied()
    }

    pub fn len(&self) -> usize {
        self.images.len() + self.gpu_sizes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.gpu_sizes.is_empty()
    }

    /// Whether changes are waiting for the next frame.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || !self.pending_yuv.is_empty()
    }

    /// Take the net changes since the last drain: an add followed by a remove vanishes, an add
    /// followed by a replace is one add with the latest image, and so on. Called by the render
    /// extract; each change is returned exactly once.
    pub fn drain_changes(&mut self) -> TextureChanges {
        let ops = std::mem::take(&mut self.pending);
        // first op and last op per id, in first-appearance order
        let mut order: Vec<u32> = Vec::new();
        let mut first: HashMap<u32, Op> = HashMap::new();
        let mut last: HashMap<u32, Op> = HashMap::new();
        for op in ops {
            let (Op::Added(id) | Op::Updated(id) | Op::Removed(id)) = op;
            if let std::collections::hash_map::Entry::Vacant(v) = first.entry(id) {
                v.insert(op);
                order.push(id);
            }
            last.insert(id, op);
        }
        let mut out = TextureChanges { yuv: std::mem::take(&mut self.pending_yuv), ..Default::default() };
        for id in order {
            let h = TextureHandle { id };
            match (first[&id], last[&id]) {
                (Op::Added(_), Op::Removed(_)) => {}
                (Op::Added(_), _) => out.added.push((h, self.images[&id].clone())),
                (_, Op::Removed(_)) => out.removed.push(h),
                (_, _) => out.updated.push((h, self.images[&id].clone())),
            }
        }
        out
    }

    /// Put undelivered `changes` back at the front of the queue (the engine does this when a
    /// frame could not be rendered, so the renderer still sees them once).
    pub(crate) fn requeue(&mut self, changes: TextureChanges) {
        let mut ops: Vec<Op> = Vec::new();
        ops.extend(changes.added.iter().map(|(h, _)| Op::Added(h.id)));
        ops.extend(changes.updated.iter().map(|(h, _)| Op::Updated(h.id)));
        ops.extend(changes.removed.iter().map(|h| Op::Removed(h.id)));
        self.pending.splice(0..0, ops);
        // older queued frames lose against newer ones that arrived since
        let mut restored = changes.yuv;
        restored.retain(|(h, _)| !self.pending_yuv.iter().any(|(n, _)| n == h));
        restored.append(&mut self.pending_yuv);
        self.pending_yuv = restored;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_contains_and_ids_track_live_handles() {
        let mut store = Textures::new();
        assert_eq!(store.revision(), 0);
        assert_eq!(store.ids().count(), 0);
        let a = store.add(Image::solid(1, 1, [255; 4]));
        let r1 = store.revision();
        assert!(r1 > 0 && store.contains(a));
        let b = store.add_gpu(2, 2);
        let r2 = store.revision();
        assert!(r2 > r1 && store.contains(b));
        store.replace(a, Image::solid(2, 2, [0; 4])).unwrap();
        assert_eq!(store.revision(), r2, "replace keeps handle set unchanged");
        let mut ids: Vec<u32> = store.ids().collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![a.id, b.id]);
        assert!(!store.remove(TextureHandle { id: 999 }));
        assert_eq!(store.revision(), r2);
        assert!(store.remove(a));
        assert!(store.revision() > r2 && !store.contains(a));
        assert_eq!(store.ids().collect::<Vec<_>>(), vec![b.id]);
    }

    #[test]
    fn yuv_image_validates_plane_lengths() {
        let ok = YuvImage::new(5, 3, vec![0; 15], vec![128; 6], vec![128; 6], true, false).unwrap();
        assert_eq!(ok.uv_size(), (3, 2));
        assert!(matches!(YuvImage::new(0, 3, vec![], vec![], vec![], true, false), Err(TextureError::Empty(0, 3))));
        assert!(matches!(
            YuvImage::new(5, 3, vec![0; 15], vec![128; 5], vec![128; 6], true, false),
            Err(TextureError::WrongPlaneLength { plane: "U", expected: 6, got: 5, .. })
        ));
    }

    #[test]
    fn replace_yuv_queues_last_frame_and_follows_removal() {
        let mut store = Textures::new();
        let yuv = |w: u32, h: u32, y: u8| {
            YuvImage::new(
                w,
                h,
                vec![y; (w * h) as usize],
                vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
                vec![128; (w.div_ceil(2) * h.div_ceil(2)) as usize],
                true,
                false,
            )
            .unwrap()
        };
        let cpu = store.add(Image::solid(1, 1, [0; 4]));
        assert_eq!(store.replace_yuv(cpu, yuv(2, 2, 16)), Err(TextureError::NoSuchTexture(cpu.id)));
        let h = store.add_gpu(1, 1);
        store.replace_yuv(h, yuv(4, 2, 16)).unwrap();
        store.replace_yuv(h, yuv(6, 4, 235)).unwrap();
        assert_eq!(store.size(h), Some((6, 4)));
        assert!(store.has_pending());
        let ch = store.drain_changes();
        assert_eq!(ch.yuv.len(), 1);
        assert_eq!(ch.yuv[0].1.y()[0], 235);
        assert!(!store.has_pending());
        // requeue keeps a newer frame over the undelivered one
        store.replace_yuv(h, yuv(2, 2, 100)).unwrap();
        store.requeue(ch);
        let again = store.drain_changes();
        assert_eq!(again.yuv.len(), 1);
        assert_eq!(again.yuv[0].1.y()[0], 100);
        // removal drops queued frames
        store.replace_yuv(h, yuv(2, 2, 50)).unwrap();
        assert!(store.remove(h));
        let gone = store.drain_changes();
        assert!(gone.yuv.is_empty());
        assert_eq!(gone.removed, vec![h]);
    }

    #[test]
    fn gpu_handle_size_resize_and_remove() {
        let mut store = Textures::new();
        assert!(store.is_empty());

        let h = store.add_gpu(0, 480);
        assert_eq!(store.size(h), Some((1, 480)));
        assert!(store.is_gpu(h));
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
        assert!(store.get(h).is_none());
        assert!(!store.has_pending());

        store.resize_gpu(h, 1920, 1080).unwrap();
        assert_eq!(store.size(h), Some((1920, 1080)));

        let cpu = store.add(Image::solid(4, 4, [255, 0, 0, 255]));
        assert!(!store.is_gpu(cpu));
        assert_eq!(store.len(), 2);
        assert_eq!(store.resize_gpu(cpu, 8, 8), Err(TextureError::NoSuchTexture(cpu.id)));

        assert!(store.remove(h));
        assert!(!store.remove(h));
        assert!(!store.is_gpu(h));
        assert_eq!(store.size(h), None);
        assert_eq!(store.len(), 1);
        assert_eq!(store.resize_gpu(h, 10, 10), Err(TextureError::NoSuchTexture(h.id)));
    }

    #[test]
    fn gpu_handle_removal_requeue_and_merge() {
        let mut store = Textures::new();
        let h = store.add_gpu(2, 2);
        assert!(!store.has_pending());

        // Replacing a GPU handle with a CPU image emits an update.
        let cpu = store.add(Image::solid(1, 1, [0, 0, 0, 255]));
        store.drain_changes();
        store.replace(h, Image::solid(3, 3, [1, 2, 3, 255])).unwrap();
        assert!(!store.is_gpu(h));
        let changes = store.drain_changes();
        assert_eq!(changes.updated.len(), 1);
        assert_eq!(changes.updated[0].0, h);

        // Removing a GPU handle emits `removed` so the render side drops its texture.
        let g = store.add_gpu(4, 4);
        assert!(store.remove(g));
        let removed = store.drain_changes();
        assert_eq!(removed.removed, vec![g]);
        assert!(removed.added.is_empty() && removed.updated.is_empty());

        // Requeue puts changes back; merge combines them.
        store.requeue(removed);
        assert!(store.has_pending());
        let requeued = store.drain_changes();
        assert_eq!(requeued.removed, vec![g]);
        let mut combined = TextureChanges::default();
        assert!(combined.is_empty());
        combined.merge(requeued);
        combined.merge(changes);
        assert!(!combined.is_empty());
        assert_eq!(combined.removed.len(), 1);
        assert_eq!(combined.updated.len(), 1);
        let _ = cpu;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_attachments_stage_last_wins_and_set_size() {
        let Ok(off) = super::super::OffscreenGpu::new((16, 16)) else {
            return;
        };
        let gpu = off.gpu();
        let make_tex = |w: u32, h: u32| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("test gpu tex"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };

        let mut store = Textures::new();
        let mut attach = GpuAttachments::new();
        let h = store.add_gpu(2, 2);
        let missing = TextureHandle { id: 999 };
        assert_eq!(attach.attach(&mut store, missing, make_tex(4, 4)), Err(TextureError::NoSuchTexture(999)));
        assert!(attach.is_empty());

        attach.attach(&mut store, h, make_tex(4, 4)).unwrap();
        attach.attach(&mut store, h, make_tex(8, 6)).unwrap();
        assert_eq!(store.size(h), Some((8, 6)));
        assert_eq!(attach.len(), 1);
        let taken = attach.take();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].0, h);
        assert_eq!((taken[0].1.width(), taken[0].1.height()), (8, 6));
        assert!(attach.is_empty());
        // Staging does not queue texture changes.
        assert!(!store.has_pending());
    }
}

//! What an imported file may use.

/// What one imported model may use. Both presets get the same validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportLimits {
    pub glb_bytes: usize,
    pub json_bytes: usize,
    /// Nesting of arrays and objects.
    pub json_depth: u32,
    pub nodes: u32,
    pub node_depth: u32,
    /// Primitives over all meshes.
    pub primitives: u32,
    /// [`ModelAsset::parts`](super::ModelAsset::parts) after instancing meshes over nodes.
    pub parts: u32,
    pub accessors: u32,
    pub buffer_views: u32,
    /// Over all geometries.
    pub vertices: u32,
    pub indices: u32,
    pub materials: u32,
    pub images: u32,
    pub skins: u32,
    /// Per skin, and never above [`MAX_JOINTS`](super::MAX_JOINTS).
    pub joints: u32,
    /// Animations of the file.
    pub clips: u32,
    /// Channels over all animations.
    pub channels: u32,
    /// Key times over all channels.
    pub keyframes: u32,
    /// Vertices of a skinned mesh times the skins that draw it, summed over meshes. Publishing
    /// visits each of those on the calling thread (`SkinData::new`).
    pub skinned_vertices: u32,
    /// Width and height of an image.
    pub image_dimension: u32,
    /// Decoded RGBA over all images.
    pub decoded_image_bytes: u64,
    /// Everything the decoded model keeps in memory.
    pub model_bytes: u64,
    pub concurrent_imports: u32,
}

impl ImportLimits {
    /// For input from outside the game: mods, files a player opens (design section 9).
    pub const fn untrusted() -> Self {
        Self {
            glb_bytes: 16 << 20,
            json_bytes: 1 << 20,
            json_depth: 64,
            nodes: 2048,
            node_depth: 64,
            primitives: 1024,
            parts: 4096,
            accessors: 4096,
            buffer_views: 4096,
            vertices: 500_000,
            indices: 1_500_000,
            materials: 256,
            images: 32,
            skins: 64,
            joints: 128,
            clips: 256,
            channels: 4096,
            keyframes: 500_000,
            skinned_vertices: 1_000_000,
            image_dimension: 2048,
            decoded_image_bytes: 32 << 20,
            model_bytes: 64 << 20,
            concurrent_imports: 2,
        }
    }

    /// For content the game ships or embeds (design section 0).
    pub const fn trusted() -> Self {
        Self {
            glb_bytes: 256 << 20,
            json_bytes: 16 << 20,
            json_depth: 64,
            nodes: 65_536,
            node_depth: 256,
            primitives: 16_384,
            parts: 65_536,
            accessors: 65_536,
            buffer_views: 65_536,
            vertices: 8_000_000,
            indices: 24_000_000,
            materials: 4096,
            images: 512,
            skins: 1024,
            joints: 128,
            clips: 4096,
            channels: 65_536,
            keyframes: 4_000_000,
            skinned_vertices: 16_000_000,
            image_dimension: 8192,
            decoded_image_bytes: 512 << 20,
            model_bytes: 768 << 20,
            concurrent_imports: 2,
        }
    }
}

//! Which format a surface is configured with, and which one is rendered through.
//!
//! Shaders write linear colour, so the view the passes draw into has to be sRGB. Desktop surfaces
//! offer such a format; a WebGPU canvas only offers `rgba8unorm` / `bgra8unorm` (and float), so
//! there the surface keeps that format and is rendered through its sRGB view (`view_formats`).

use wgpu::TextureFormat;

/// The formats of one configured surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SurfaceFormats {
    /// `SurfaceConfiguration::format`.
    pub storage: TextureFormat,
    /// The format of the views rendered into: what pipelines and [`super::Gpu`] see.
    pub view: TextureFormat,
}

impl SurfaceFormats {
    /// `storage`, viewed as its sRGB variant when it has one and the backend allows that
    /// (`DownlevelFlags::SURFACE_VIEW_FORMATS`; GLES / WebGL and Android Vulkan do not).
    fn of(storage: TextureFormat, view_formats_supported: bool) -> Self {
        let view = if view_formats_supported { storage.add_srgb_suffix() } else { storage };
        Self { storage, view }
    }

    /// `SurfaceConfiguration::view_formats`.
    pub fn view_formats(self) -> Vec<TextureFormat> {
        if self.view == self.storage { Vec::new() } else { vec![self.view] }
    }
}

/// The main surface's formats: a supported sRGB format, else the first one that can be viewed as
/// sRGB, else the first (colours are then displayed without encoding). `None`: nothing supported.
pub(crate) fn main_formats(supported: &[TextureFormat], view_formats_supported: bool) -> Option<SurfaceFormats> {
    let storage = supported
        .iter()
        .copied()
        .find(|f| f.is_srgb())
        .or_else(|| supported.iter().copied().find(|f| view_formats_supported && f.add_srgb_suffix() != *f))
        .or_else(|| supported.first().copied())?;
    Some(SurfaceFormats::of(storage, view_formats_supported))
}

/// A further surface on the same device, matched to the main window's view format so the same
/// pipelines draw into it: that format or its storage variant when supported, else the first
/// non-sRGB (canvases take bgra8unorm / rgba8unorm), else the first.
pub(crate) fn extra_formats(supported: &[TextureFormat], main: TextureFormat, view_formats_supported: bool) -> Option<SurfaceFormats> {
    let storage = [main, main.remove_srgb_suffix()]
        .into_iter()
        .find(|f| supported.contains(f))
        .or_else(|| supported.iter().copied().find(|f| !f.is_srgb()))
        .or_else(|| supported.first().copied())?;
    Some(SurfaceFormats::of(storage, view_formats_supported))
}

/// Whether `adapter` can create surface views of another format.
pub(crate) fn view_formats_supported(adapter: &wgpu::Adapter) -> bool {
    adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS)
}

/// Whether `view` is a non-sRGB normalised format that has an sRGB twin (such as `Rgba8Unorm` or
/// `Bgra8Unorm`) and therefore needs the [`super::srgb_blit::SrgbBlit`] bridge. Linear float
/// surfaces such as `Rgba16Float` return `false`.
pub(crate) fn needs_srgb_bridge(view: TextureFormat) -> bool {
    !view.is_srgb() && view.add_srgb_suffix() != view
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb, Rgba16Float};

    fn formats(storage: TextureFormat, view: TextureFormat) -> Option<SurfaceFormats> {
        Some(SurfaceFormats { storage, view })
    }

    #[test]
    fn main_prefers_a_supported_srgb_surface() {
        // Vulkan and WebGL2 list both.
        for views in [true, false] {
            assert_eq!(main_formats(&[Bgra8Unorm, Bgra8UnormSrgb], views), formats(Bgra8UnormSrgb, Bgra8UnormSrgb));
            assert_eq!(main_formats(&[Rgba8UnormSrgb], views), formats(Rgba8UnormSrgb, Rgba8UnormSrgb));
        }
        assert_eq!(main_formats(&[Rgba8UnormSrgb], true).unwrap().view_formats(), []);
    }

    #[test]
    fn main_takes_an_srgb_view_of_a_webgpu_canvas() {
        let f = main_formats(&[Bgra8Unorm, Rgba8Unorm, Rgba16Float], true).unwrap();
        assert_eq!(Some(f), formats(Bgra8Unorm, Bgra8UnormSrgb));
        assert_eq!(f.view_formats(), [Bgra8UnormSrgb]);
        assert_eq!(main_formats(&[Rgba8Unorm, Bgra8Unorm], true), formats(Rgba8Unorm, Rgba8UnormSrgb));
        // A format without an sRGB variant is passed over.
        assert_eq!(main_formats(&[Rgba16Float, Rgba8Unorm], true), formats(Rgba8Unorm, Rgba8UnormSrgb));
    }

    #[test]
    fn main_keeps_the_surface_format_without_view_support() {
        let f = main_formats(&[Bgra8Unorm, Rgba8Unorm], false).unwrap();
        assert_eq!(Some(f), formats(Bgra8Unorm, Bgra8Unorm));
        assert!(f.view_formats().is_empty());
        assert_eq!(main_formats(&[Rgba16Float], true), formats(Rgba16Float, Rgba16Float));
        assert_eq!(main_formats(&[], true), None);
    }

    #[test]
    fn extra_surface_matches_the_main_view_format() {
        // WebGPU canvas: the main view is sRGB, the canvas only takes the storage variant.
        for (main, storage) in [(Bgra8UnormSrgb, Bgra8Unorm), (Rgba8UnormSrgb, Rgba8Unorm)] {
            assert_eq!(extra_formats(&[Rgba8Unorm, Bgra8Unorm, Rgba16Float], main, true), formats(storage, main));
        }
        // A surface that has the sRGB format itself.
        assert_eq!(extra_formats(&[Bgra8Unorm, Bgra8UnormSrgb], Bgra8UnormSrgb, false), formats(Bgra8UnormSrgb, Bgra8UnormSrgb));
        // Nothing matches: the first non-sRGB one, seen as sRGB.
        assert_eq!(extra_formats(&[Rgba8UnormSrgb, Rgba8Unorm], Bgra8UnormSrgb, true), formats(Rgba8Unorm, Rgba8UnormSrgb));
        assert_eq!(extra_formats(&[Rgba8UnormSrgb], Bgra8UnormSrgb, true), formats(Rgba8UnormSrgb, Rgba8UnormSrgb));
        assert_eq!(extra_formats(&[], Bgra8UnormSrgb, true), None);
    }

    #[test]
    fn needs_srgb_bridge_only_for_non_srgb_formats_with_srgb_twin() {
        assert!(needs_srgb_bridge(Rgba8Unorm));
        assert!(needs_srgb_bridge(Bgra8Unorm));
        assert!(!needs_srgb_bridge(Rgba8UnormSrgb));
        assert!(!needs_srgb_bridge(Bgra8UnormSrgb));
        assert!(!needs_srgb_bridge(Rgba16Float));
    }
}

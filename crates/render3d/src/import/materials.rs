//! Materials and their samplers. Image indices here are still the file's.

use gltf::texture::{MagFilter, MinFilter, WrappingMode};

use super::check::Warnings;
use super::limits::{Result, invalid};
use crate::contract::{BlendMode, ImportWarningKind, Location, MaterialAsset, Sampler, TexFilter, TextureRef, Wrap};

fn wrap(mode: WrappingMode) -> Wrap {
    match mode {
        WrappingMode::Repeat => Wrap::Repeat,
        WrappingMode::ClampToEdge => Wrap::Clamp,
        WrappingMode::MirroredRepeat => Wrap::Mirror,
    }
}

fn texture(texture: &gltf::Texture<'_>, uv_set: u32, at: Location, warnings: &mut Warnings) -> Option<TextureRef> {
    if uv_set != 0 {
        warnings.ignored(at, "texture on a second UV set");
        return None;
    }
    let s = texture.sampler();
    let mag = match s.mag_filter() {
        Some(MagFilter::Nearest) => TexFilter::Nearest,
        _ => TexFilter::Linear,
    };
    let (min, mipmapped) = match s.min_filter() {
        None | Some(MinFilter::Linear) => (TexFilter::Linear, false),
        Some(MinFilter::Nearest) => (TexFilter::Nearest, false),
        Some(MinFilter::NearestMipmapNearest | MinFilter::NearestMipmapLinear) => (TexFilter::Nearest, true),
        Some(MinFilter::LinearMipmapNearest | MinFilter::LinearMipmapLinear) => (TexFilter::Linear, true),
    };
    if mipmapped {
        let at = s.index().map_or(at, |i| Location::Sampler(i as u32));
        warnings.add(at, ImportWarningKind::MipmapsIgnored);
    }
    let sampler = Sampler { wrap_u: wrap(s.wrap_s()), wrap_v: wrap(s.wrap_t()), mag, min };
    Some(TextureRef { image: texture.source().index() as u32, sampler })
}

/// A factor of the material, clamped to [0, 1].
fn factor(v: f32, at: Location) -> Result<f32> {
    if v.is_finite() { Ok(v.clamp(0.0, 1.0)) } else { Err(invalid(at, "factor is not finite")) }
}

fn material(m: &gltf::Material<'_>, at: Location, warnings: &mut Warnings) -> Result<MaterialAsset> {
    let (alpha_cutoff, blend) = match m.alpha_mode() {
        gltf::material::AlphaMode::Opaque => (None, BlendMode::Opaque),
        gltf::material::AlphaMode::Mask => {
            let cutoff = m.alpha_cutoff().unwrap_or(0.5);
            if !(cutoff.is_finite() && cutoff >= 0.0) {
                return Err(invalid(at, "alphaCutoff is not a non-negative number"));
            }
            (Some(cutoff), BlendMode::Opaque)
        }
        gltf::material::AlphaMode::Blend => (None, BlendMode::Alpha),
    };
    if m.emissive_texture().is_some() || m.emissive_factor() != [0.0; 3] {
        warnings.ignored(at, "emissive");
    }
    if m.occlusion_texture().is_some() {
        warnings.ignored(at, "occlusion");
    }
    let pbr = m.pbr_metallic_roughness();
    let [r, g, b, a] = pbr.base_color_factor();
    let normal = m.normal_texture();
    let normal_scale = normal.as_ref().map_or(1.0, gltf::material::NormalTexture::scale);
    if !normal_scale.is_finite() {
        return Err(invalid(at, "normal scale is not finite"));
    }
    let base_image = pbr.base_color_texture().and_then(|t| texture(&t.texture(), t.tex_coord(), at, warnings));
    let mr_image = pbr.metallic_roughness_texture().and_then(|t| texture(&t.texture(), t.tex_coord(), at, warnings));
    let normal_image = normal.and_then(|t| texture(&t.texture(), t.tex_coord(), at, warnings));
    Ok(MaterialAsset {
        base_color: [factor(r, at)?, factor(g, at)?, factor(b, at)?, factor(a, at)?],
        metallic: factor(pbr.metallic_factor(), at)?,
        roughness: factor(pbr.roughness_factor(), at)?,
        normal_scale: if normal_image.is_some() { normal_scale } else { 1.0 },
        base_image,
        mr_image,
        normal_image,
        unlit: m.unlit(),
        double_sided: m.double_sided(),
        alpha_cutoff,
        blend,
    })
}

/// The file's materials, in file order.
pub(super) fn materials(document: &gltf::Document, warnings: &mut Warnings) -> Result<Vec<MaterialAsset>> {
    document.materials().enumerate().map(|(i, m)| material(&m, Location::Material(i as u32), warnings)).collect()
}

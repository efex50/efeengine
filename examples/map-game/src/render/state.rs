//! Pure packing, texture layout, LOD selection and stripe scale math for the map renderer.

use efeengine_core::math::{Mat4, Vec4};
use efeengine_core::render::CameraView;

use crate::map::{Country, Lod};
use crate::view::{NO_COUNTRY, ProvinceLook};

/// Bit 0 of the province state texture's flags channel.
pub const FLAG_HOVERED: u16 = 1 << 0;
/// Bit 1 of the province state texture's flags channel.
pub const FLAG_SELECTED: u16 = 1 << 1;

/// Preferred diagonal stripe period in logical pixels (owner + occupier band together).
pub const STRIPE_TARGET_PX: f32 = 12.0;
/// Hysteresis around power-of-two zoom step boundaries so stripes never oscillate.
pub const STRIPE_HYSTERESIS: f32 = 0.15;

/// Maximum allowed simplification error in physical pixels before picking a finer LOD.
pub const MAX_LOD_ERROR_PX: f32 = 0.75;
/// Fractional hysteresis band around `MAX_LOD_ERROR_PX`.
pub const LOD_HYSTERESIS: f32 = 0.20;

/// Maximum row width used for state and palette textures (a power of two well under WebGL2's 2048 limit).
pub const MAX_LOOKUP_TEX_WIDTH: u32 = 256;

/// 2D lookup texture geometry with a power-of-two row width for shift/mask indexing in WGSL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TexLayout {
    pub width: u32,
    pub height: u32,
    pub mask: u32,
    pub shift: u32,
}

/// Computes a power-of-two-wide 2D texture layout fitting `count` entries within `max_dim`.
pub fn texture_layout(count: usize, max_dim: u32) -> TexLayout {
    let max_pow2 = if max_dim <= 1 { 1 } else { 1u32 << (31 - max_dim.leading_zeros()) };
    let max_w = MAX_LOOKUP_TEX_WIDTH.min(max_pow2).max(1);
    let needed = count.max(1).min(u32::MAX as usize) as u32;
    let min_w_for_height = needed.div_ceil(max_dim.max(1));
    let width = needed.max(min_w_for_height).next_power_of_two().clamp(min_w_for_height.next_power_of_two().max(1), max_w);
    let height = needed.div_ceil(width).max(1);
    debug_assert!(width.is_power_of_two());
    TexLayout { width, height, mask: width - 1, shift: width.trailing_zeros() }
}

/// Border classification mirroring `shaders/border.wgsl` priority:
/// front > country > home > province.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderClass {
    Coast,
    Front,
    Country,
    Home,
    Province,
}

/// Classifies the border between two adjacent provinces (`right == None` for a coast) using
/// `(owner, occupier, home_country)` on each side. Mirrors `vs_border` in `shaders/border.wgsl`.
pub fn classify_border(left: (u16, u16, u16), right: Option<(u16, u16, u16)>) -> BorderClass {
    let Some((own_r, occ_r, home_r)) = right else {
        return BorderClass::Coast;
    };
    let (own_l, occ_l, home_l) = left;
    let ctrl_l = if occ_l == NO_COUNTRY { own_l } else { occ_l };
    let ctrl_r = if occ_r == NO_COUNTRY { own_r } else { occ_r };
    let l_is_occ = occ_l != NO_COUNTRY && occ_l != own_l;
    let r_is_occ = occ_r != NO_COUNTRY && occ_r != own_r;
    let l_front = l_is_occ && (own_r == own_l || ctrl_r == own_l);
    let r_front = r_is_occ && (own_l == own_r || ctrl_l == own_r);
    if ctrl_l != ctrl_r && (l_front || r_front) {
        return BorderClass::Front;
    }
    if own_l != own_r {
        return BorderClass::Country;
    }
    if home_l != home_r {
        return BorderClass::Home;
    }
    BorderClass::Province
}

/// Packs province looks into `Rgba16Uint` texels (`[owner, occupier, flags, home_country]`) padded
/// to `layout.width * layout.height`. Returns `true` if any province is selected.
pub fn pack_province_state(looks: &[ProvinceLook], home_countries: &[u16], layout: TexLayout, out: &mut Vec<[u16; 4]>) -> bool {
    let total = layout.width as usize * layout.height as usize;
    out.clear();
    out.reserve(total.saturating_sub(out.capacity()));
    let mut has_selected = false;
    for (i, look) in looks.iter().take(total).enumerate() {
        let mut flags = 0u16;
        if look.hovered {
            flags |= FLAG_HOVERED;
        }
        if look.selected {
            flags |= FLAG_SELECTED;
            has_selected = true;
        }
        let home = home_countries.get(i).copied().unwrap_or(look.owner);
        out.push([look.owner, look.occupier, flags, home]);
    }
    out.resize(total, [NO_COUNTRY, NO_COUNTRY, 0, NO_COUNTRY]);
    has_selected
}

/// Packs country sRGB colours into `Rgba8UnormSrgb` texels padded to `layout.width * layout.height`.
pub fn pack_palette(countries: &[Country], layout: TexLayout) -> Vec<[u8; 4]> {
    let total = layout.width as usize * layout.height as usize;
    let mut out = Vec::with_capacity(total);
    for c in countries.iter().take(total) {
        out.push([c.color[0], c.color[1], c.color[2], 255]);
    }
    out.resize(total, [128, 128, 128, 255]);
    out
}

/// Chooses the coarsest LOD whose projected error stays within `MAX_LOD_ERROR_PX`, applying
/// hysteresis relative to `current` so zooming near a threshold does not flicker.
pub fn choose_lod(lods: &[Lod], ppwu: f32, current: usize) -> usize {
    if lods.len() <= 1 {
        return 0;
    }
    let scale = if ppwu.is_finite() && ppwu > 0.0 { ppwu } else { 1.0 };
    let current = current.min(lods.len() - 1);
    let refine_limit = MAX_LOD_ERROR_PX * (1.0 + LOD_HYSTERESIS);
    let coarsen_limit = MAX_LOD_ERROR_PX * (1.0 - LOD_HYSTERESIS);

    for i in (0..lods.len()).rev() {
        let err_px = lods[i].error * scale;
        let limit = if i > current { coarsen_limit } else { refine_limit };
        if err_px <= limit {
            return i;
        }
    }
    0
}

/// Returns `(step, world_period)` with `world_period = 2^step`, keeping the apparent screen
/// period near `STRIPE_TARGET_PX` logical pixels while staying fixed inside each zoom step.
pub fn stripe_period(ppwu: f32, scale_factor: f32, prev_step: Option<i32>) -> (i32, f32) {
    let ppwu = if ppwu.is_finite() && ppwu > 1e-5 { ppwu } else { 1.0 };
    let scale = if scale_factor.is_finite() && scale_factor > 1e-3 { scale_factor } else { 1.0 };
    let ideal = (STRIPE_TARGET_PX * scale) / ppwu;
    let log_ideal = ideal.log2().clamp(-20.0, 20.0);
    let step = match prev_step {
        Some(prev) if (log_ideal - prev as f32).abs() <= 0.5 + STRIPE_HYSTERESIS => prev,
        _ => log_ideal.round() as i32,
    };
    (step, 2.0_f32.powi(step))
}

/// Estimates physical pixels per world unit at the camera centre from `view_projection`,
/// matching `camera.zoom` for orthographic 2D cameras and remaining valid for rotated or tilted
/// perspective cameras.
pub fn pixels_per_world_unit(camera: &CameraView, viewport: (u32, u32)) -> f32 {
    let (w, h) = (viewport.0.max(1) as f32, viewport.1.max(1) as f32);
    let vp = Mat4::from_cols_array_2d(&camera.view_projection);
    let project = |x: f32, y: f32| -> Option<[f32; 2]> {
        let c = vp * Vec4::new(x, y, 0.0, 1.0);
        if !c.is_finite() || c.w.abs() <= 1e-6 {
            return None;
        }
        Some([(c.x / c.w) * 0.5 * w, (c.y / c.w) * 0.5 * h])
    };
    let (px, py) = (camera.position.x, camera.position.y);
    if let (Some(o), Some(dx), Some(dy)) = (project(px, py), project(px + 1.0, py), project(px, py + 1.0)) {
        let lx = (dx[0] - o[0]).hypot(dx[1] - o[1]);
        let ly = (dy[0] - o[0]).hypot(dy[1] - o[1]);
        let gm = (lx * ly).sqrt();
        if gm.is_finite() && gm > 1e-5 {
            return gm;
        }
    }
    if camera.zoom.is_finite() && camera.zoom > 1e-5 { camera.zoom } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_core::hecs::Entity;
    use efeengine_core::math::{Vec2, Vec3};

    fn lod_with_error(error: f32) -> Lod {
        Lod { error, positions: vec![], indices: vec![], ranges: vec![], borders: vec![] }
    }

    #[test]
    fn texture_layout_uses_power_of_two_width_within_webgl2_limits() {
        let small = texture_layout(24, 2048);
        assert_eq!(small, TexLayout { width: 32, height: 1, mask: 31, shift: 5 });

        let world = texture_layout(3200, 2048);
        assert_eq!(world.width, 256);
        assert_eq!(world.height, 13);
        assert_eq!(world.mask, 255);
        assert_eq!(world.shift, 8);
        assert!(world.width <= 2048 && world.height <= 2048);

        let full = texture_layout(65535, 2048);
        assert_eq!(full.width, 256);
        assert_eq!(full.height, 256);
        assert!(full.width * full.height >= 65535);
    }

    #[test]
    fn pack_state_encodes_fields_flags_home_and_padding() {
        let looks = vec![
            ProvinceLook { owner: 1, occupier: NO_COUNTRY, hovered: false, selected: false },
            ProvinceLook { owner: 2, occupier: 0, hovered: true, selected: false },
            ProvinceLook { owner: 0, occupier: 1, hovered: true, selected: true },
        ];
        let homes = [1, 3, 0];
        let layout = texture_layout(looks.len(), 2048);
        let mut packed = Vec::new();
        assert!(pack_province_state(&looks, &homes, layout, &mut packed));
        assert_eq!(packed.len(), (layout.width * layout.height) as usize);
        assert_eq!(packed[0], [1, NO_COUNTRY, 0, 1]);
        assert_eq!(packed[1], [2, 0, FLAG_HOVERED, 3]);
        assert_eq!(packed[2], [0, 1, FLAG_HOVERED | FLAG_SELECTED, 0]);
        assert_eq!(packed[3], [NO_COUNTRY, NO_COUNTRY, 0, NO_COUNTRY]);

        let none_selected = vec![ProvinceLook { owner: 0, occupier: NO_COUNTRY, hovered: true, selected: false }];
        assert!(!pack_province_state(&none_selected, &[0], layout, &mut packed));
    }

    #[test]
    fn classify_border_respects_priority_and_front_line_parties() {
        let (a, b, c, d) = (0u16, 1u16, 2u16, 3u16);
        let n = NO_COUNTRY;
        // Coast always wins.
        assert_eq!(classify_border((a, b, a), None), BorderClass::Coast);
        // Occupied B (by A) bordering unoccupied B -> front line.
        assert_eq!(classify_border((b, a, b), Some((b, n, b))), BorderClass::Front);
        // Occupied B (by A) bordering land of C controlled (occupied) by B -> front line.
        assert_eq!(classify_border((b, a, b), Some((c, b, c))), BorderClass::Front);
        // Occupied B (by A) bordering uninvolved country C -> normal country line (NOT front).
        assert_eq!(classify_border((b, a, b), Some((c, n, c))), BorderClass::Country);
        // Occupied B (by A) bordering C occupied by D (unrelated war) -> normal country line.
        assert_eq!(classify_border((b, a, b), Some((c, d, c))), BorderClass::Country);
        // Occupied B (by A) bordering invader A's own land -> normal country line (rear of front).
        assert_eq!(classify_border((b, a, b), Some((a, n, a))), BorderClass::Country);
        // Two adjacent provinces of B both occupied by A -> interior (province or home).
        assert_eq!(classify_border((b, a, b), Some((b, a, b))), BorderClass::Province);
        // Same owner now, different original home country -> home border.
        assert_eq!(classify_border((a, n, a), Some((a, n, b))), BorderClass::Home);
        // Two provinces of B occupied by different invaders A and C -> front line.
        assert_eq!(classify_border((b, a, b), Some((b, c, b))), BorderClass::Front);
        // Unoccupied same-owner same-home -> province border.
        assert_eq!(classify_border((a, n, a), Some((a, n, a))), BorderClass::Province);
        // Home border beats province border, country beats home.
        assert_eq!(classify_border((a, n, b), Some((a, n, c))), BorderClass::Home);
        assert_eq!(classify_border((a, n, b), Some((b, n, b))), BorderClass::Country);
    }

    #[test]
    fn pack_palette_preserves_srgb_and_pads() {
        let countries = vec![
            Country { code: "AA".into(), name: "A".into(), color: [200, 80, 70] },
            Country { code: "BB".into(), name: "B".into(), color: [80, 150, 90] },
        ];
        let layout = texture_layout(countries.len(), 2048);
        let packed = pack_palette(&countries, layout);
        assert_eq!(packed.len(), (layout.width * layout.height) as usize);
        assert_eq!(packed[0], [200, 80, 70, 255]);
        assert_eq!(packed[1], [80, 150, 90, 255]);
    }

    #[test]
    fn choose_lod_applies_hysteresis() {
        let lods = vec![lod_with_error(0.0), lod_with_error(0.5), lod_with_error(2.0)];
        // At ppwu = 1.0, lod 1 error = 0.5 px (<= 0.6 coarsen limit -> coarsen from 0 to 1).
        assert_eq!(choose_lod(&lods, 1.0, 0), 1);
        // At ppwu = 1.4, lod 1 error = 0.7 px: stays at 0 if on 0, stays at 1 if on 1.
        assert_eq!(choose_lod(&lods, 1.4, 0), 0);
        assert_eq!(choose_lod(&lods, 1.4, 1), 1);
        // At ppwu = 2.0, lod 1 error = 1.0 px (> 0.9 refine limit -> refine back to 0).
        assert_eq!(choose_lod(&lods, 2.0, 1), 0);
        // Very zoomed out picks coarsest LOD.
        assert_eq!(choose_lod(&lods, 0.2, 0), 2);
        // Single LOD always returns 0.
        assert_eq!(choose_lod(&lods[..1], 0.01, 5), 0);
    }

    #[test]
    fn stripe_period_snaps_to_powers_of_two_with_hysteresis() {
        let (s1, p1) = stripe_period(3.0, 1.0, None);
        assert_eq!((s1, p1), (2, 4.0));
        // Inside the hysteresis band past 0.5 (ideal = 12 / 2.05 ≈ 5.85, log2 ≈ 2.55).
        let (s_hold, p_hold) = stripe_period(2.05, 1.0, Some(s1));
        assert_eq!((s_hold, p_hold), (2, 4.0));
        // Clearly past the boundary (ideal = 12 / 1.5 = 8.0, log2 = 3.0).
        let (s2, p2) = stripe_period(1.5, 1.0, Some(s1));
        assert_eq!((s2, p2), (3, 8.0));
        // Invalid inputs fall back safely.
        assert_eq!(stripe_period(0.0, f32::NAN, None).1, 16.0);
        // Doubling scale factor shifts ideal world period up by one step.
        assert_eq!(stripe_period(3.0, 2.0, None), (3, 8.0));
    }

    fn ortho(hw: f32, hh: f32, near: f32, far: f32) -> Mat4 {
        let d = far - near;
        Mat4::from_cols(
            Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
            Vec4::new(0.0, 0.0, -1.0 / d, 0.0),
            Vec4::new(0.0, 0.0, -near / d, 1.0),
        )
    }

    fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / (fov_y * 0.5).tan();
        let d = near - far;
        Mat4::from_cols(
            Vec4::new(f / aspect, 0.0, 0.0, 0.0),
            Vec4::new(0.0, f, 0.0, 0.0),
            Vec4::new(0.0, 0.0, far / d, -1.0),
            Vec4::new(0.0, 0.0, (near * far) / d, 0.0),
        )
    }

    fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
        let fwd = (target - eye).normalize();
        let right = fwd.cross(up).normalize();
        let true_up = right.cross(fwd);
        Mat4::from_cols(
            Vec4::new(right.x, true_up.x, -fwd.x, 0.0),
            Vec4::new(right.y, true_up.y, -fwd.y, 0.0),
            Vec4::new(right.z, true_up.z, -fwd.z, 0.0),
            Vec4::new(-right.dot(eye), -true_up.dot(eye), fwd.dot(eye), 1.0),
        )
    }

    #[test]
    fn pixels_per_world_unit_handles_ortho_and_tilted_camera() {
        let vp_ortho = ortho(100.0, 50.0, -10.0, 10.0);
        let cam = CameraView {
            entity: Entity::DANGLING,
            position: Vec2::ZERO,
            rotation: 0.0,
            zoom: 4.0,
            kind: 0,
            target: 0,
            near: -10.0,
            far: 10.0,
            fov_y: 1.0,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            viewport: (800, 400),
            view: Mat4::IDENTITY.to_cols_array_2d(),
            projection: vp_ortho.to_cols_array_2d(),
            view_projection: vp_ortho.to_cols_array_2d(),
        };
        assert!((pixels_per_world_unit(&cam, (800, 400)) - 4.0).abs() < 1e-4);

        let proj = perspective(60.0_f32.to_radians(), 16.0 / 9.0, 0.1, 1000.0);
        let view = look_at(Vec3::new(0.0, -40.0, 60.0), Vec3::ZERO, Vec3::Z);
        let tilted = CameraView { view_projection: (proj * view).to_cols_array_2d(), ..cam };
        let ppwu = pixels_per_world_unit(&tilted, (1280, 720));
        assert!(ppwu.is_finite() && ppwu > 1.0 && ppwu < 50.0, "unexpected ppwu: {ppwu}");
    }
}

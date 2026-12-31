//! Pixel tests for `NineSlice2D` on both `SdlSpriteRenderer` (software, always runs) and
//! `SpriteRenderer` (`OffscreenGpu`, runs whenever a wgpu adapter is available).
#![cfg(all(feature = "client", not(target_arch = "wasm32")))]

use std::f32::consts::FRAC_PI_2;

use efeengine_core::prelude::*;
use efeengine_core::render::{Frame2D, Image, OffscreenGpu, SdlDraw2D, SdlSpriteRenderer, SpriteRenderer, TextureChanges};

const DT: f64 = 1.0 / 60.0;
const SIZE: (u32, u32) = (96, 96);

/// Nine distinct opaque colours, laid out as 3 rows x 3 columns:
/// TL=red, TC=green, TR=blue, ML=yellow, MC=white, MR=cyan, BL=magenta, BC=orange, BR=teal.
const COLORS: [[u8; 4]; 9] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
    [255, 255, 255, 255],
    [0, 255, 255, 255],
    [255, 0, 255, 255],
    [255, 128, 0, 255],
    [0, 128, 128, 255],
];

fn three_by_three_image() -> Image {
    let mut px = Vec::with_capacity(9 * 4);
    for c in COLORS {
        px.extend_from_slice(&c);
    }
    Image::new(3, 3, px).unwrap()
}

/// 5x3 asymmetric image using the same 9 colours:
/// left col = 1 px, middle cols = 2 px, right cols = 2 px.
fn asymmetric_image() -> Image {
    let col_idx = [0, 1, 1, 2, 2];
    let mut px = Vec::with_capacity(5 * 3 * 4);
    for row in 0..3 {
        for &col in &col_idx {
            px.extend_from_slice(&COLORS[row * 3 + col]);
        }
    }
    Image::new(5, 3, px).unwrap()
}

/// 3x5 asymmetric image using the same 9 colours:
/// top row = 1 px, middle rows = 2 px, bottom rows = 2 px.
fn asymmetric_vertical_image() -> Image {
    let row_idx = [0, 1, 1, 2, 2];
    let mut px = Vec::with_capacity(3 * 5 * 4);
    for &row in &row_idx {
        for col in 0..3 {
            px.extend_from_slice(&COLORS[row * 3 + col]);
        }
    }
    Image::new(3, 5, px).unwrap()
}

/// 4x2 image for repeat testing: left=red, mid=[green, blue], right=yellow.
fn repeat_image() -> Image {
    let row = [COLORS[0], COLORS[1], COLORS[2], COLORS[3]];
    let mut px = Vec::with_capacity(4 * 2 * 4);
    for _ in 0..2 {
        for c in row {
            px.extend_from_slice(&c);
        }
    }
    Image::new(4, 2, px).unwrap()
}

fn px(buf: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE.0 + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2)
}

fn assert_px(buf: &[u8], label: &str, x: u32, y: u32, want: [u8; 4]) {
    let got = px(buf, x, y);
    assert!(near(got, want), "{label} at ({x}, {y}): expected {want:?}, got {got:?}");
}

fn capture(setup: impl FnOnce(&mut Engine)) -> (Frame2D, TextureChanges) {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, size: SIZE, ..EngineConfig::headless() }).expect("headless engine");
    e.world_mut().spawn((Camera::new_2d().clear_color([0.0, 0.0, 0.0, 1.0]), Transform::default()));
    setup(&mut e);
    let mut changes = TextureChanges::default();
    let mut last = Frame2D::default();
    for _ in 0..2 {
        e.run_frames(1, DT);
        let f = e.render_frame().clone();
        changes.added.extend(f.textures.added.iter().cloned());
        changes.updated.extend(f.textures.updated.iter().cloned());
        changes.removed.extend(f.textures.removed.iter().copied());
        last = f.d2;
    }
    (last, changes)
}

fn render_sdl(frame: &Frame2D, changes: &TextureChanges) -> Vec<u8> {
    let mut d = SdlDraw2D::offscreen(SIZE).expect("SDL software renderer");
    d.sync(changes);
    SdlSpriteRenderer::new().render(&mut d, frame);
    d.read_rgba8().expect("SDL pixels")
}

fn render_wgpu(frame: &Frame2D, changes: &TextureChanges) -> Option<(Vec<u8>, String)> {
    let mut off = OffscreenGpu::new(SIZE).ok()?;
    let info = off.gpu().adapter.get_info();
    let label = format!("{:?} {:?} ({})", info.backend, info.device_type, info.name);
    let mut r = SpriteRenderer::new();
    off.render_2d(&mut r, frame, changes);
    Some((off.read_rgba8(), label))
}

fn check_both(label: &str, frame: &Frame2D, changes: &TextureChanges, check: impl Fn(&str, &[u8])) {
    let sdl = render_sdl(frame, changes);
    check(&format!("{label} [SDL]"), &sdl);
    if let Some((wgpu, info)) = render_wgpu(frame, changes) {
        eprintln!("{label} [wgpu ran on {info}]");
        check(&format!("{label} [wgpu {info}]"), &wgpu);
    } else {
        eprintln!("{label} [wgpu skipped: no adapter]");
    }
}

#[test]
fn nine_slice_pixels_stretch_hollow_rotation_flip_and_repeat() {
    // 1. Standard 3x3 colour image, panel 60x40 centred at (48, 48) => x in 18..78, y in 28..68;
    //    insets [1, 1, 1, 1], scale 8 => corners are 8x8, middle is 44x24.
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(three_by_three_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite::new(tex).with_size(Vec2::new(60.0, 40.0)),
            NineSlice2D { insets: [1.0; 4], scale: 8.0, repeat: 0, hollow: 0 },
        ));
    });
    check_both("stretch", &frame, &changes, |b, p| {
        assert_px(p, b, 22, 32, COLORS[0]); // TL
        assert_px(p, b, 48, 32, COLORS[1]); // TC
        assert_px(p, b, 74, 32, COLORS[2]); // TR
        assert_px(p, b, 22, 48, COLORS[3]); // ML
        assert_px(p, b, 48, 48, COLORS[4]); // MC
        assert_px(p, b, 74, 48, COLORS[5]); // MR
        assert_px(p, b, 22, 64, COLORS[6]); // BL
        assert_px(p, b, 48, 64, COLORS[7]); // BC
        assert_px(p, b, 74, 64, COLORS[8]); // BR
        assert_px(p, b, 10, 48, [0, 0, 0, 255]); // outside
    });

    // 2. Hollow skips the centre.
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(three_by_three_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite::new(tex).with_size(Vec2::new(60.0, 40.0)),
            NineSlice2D { insets: [1.0; 4], scale: 8.0, repeat: 0, hollow: 1 },
        ));
    });
    check_both("hollow", &frame, &changes, |b, p| {
        assert_px(p, b, 22, 32, COLORS[0]);
        assert_px(p, b, 48, 48, [0, 0, 0, 255]);
        assert_px(p, b, 74, 64, COLORS[8]);
    });

    // 3. Rotated 90 degrees CCW: panel 60x40 becomes 40x60 (x in 28..68, y in 18..78).
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(three_by_three_image());
        e.world_mut().spawn((
            Transform { position: Vec2::ZERO, rotation: FRAC_PI_2, scale: Vec2::ONE },
            Sprite::new(tex).with_size(Vec2::new(60.0, 40.0)),
            NineSlice2D { insets: [1.0; 4], scale: 8.0, repeat: 0, hollow: 0 },
        ));
    });
    check_both("rotated_90", &frame, &changes, |b, p| {
        assert_px(p, b, 32, 74, COLORS[0]); // old TL -> BL
        assert_px(p, b, 32, 22, COLORS[2]); // old TR -> TL
        assert_px(p, b, 64, 22, COLORS[8]); // old BR -> TR
        assert_px(p, b, 64, 74, COLORS[6]); // old BL -> BR
        assert_px(p, b, 48, 48, COLORS[4]); // centre stays centre
    });

    // 4. Flip X + Y on asymmetric 5x3 image (left inset=1 -> 8px, right inset=2 -> 16px, panel 60x40 -> x in 18..78, y in 28..68).
    //    FLIP_X puts the 16px right column (blue/cyan/teal) on the LEFT (x in 18..34) and 8px left column on the RIGHT (x in 70..78).
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(asymmetric_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite { flip: Sprite::FLIP_X, ..Sprite::new(tex) }.with_size(Vec2::new(60.0, 40.0)),
            NineSlice2D { insets: [1.0, 1.0, 2.0, 1.0], scale: 8.0, repeat: 0, hollow: 0 },
        ));
    });
    check_both("flip_x_asymmetric", &frame, &changes, |b, p| {
        assert_px(p, b, 30, 32, COLORS[2]); // wide blue TR corner moved to left (x=30 is inside 18..34)
        assert_px(p, b, 74, 32, COLORS[0]); // narrow red TL corner moved to right (x=74 is inside 70..78)
        assert_px(p, b, 66, 32, COLORS[1]); // green TC sits left of the narrow 8px corner (66 < 70)
        assert_px(p, b, 30, 64, COLORS[8]); // wide teal BR moved to bottom-left
    });

    // Asymmetric vertical inset (top=1 -> 8px, bottom=2 -> 16px) on a 3x5 image with FLIP_Y moves the wide bottom row to the top.
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(asymmetric_vertical_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite { flip: Sprite::FLIP_Y, ..Sprite::new(tex) }.with_size(Vec2::new(60.0, 48.0)),
            NineSlice2D { insets: [1.0, 1.0, 1.0, 2.0], scale: 8.0, repeat: 0, hollow: 0 },
        ));
    });
    check_both("flip_y_asymmetric", &frame, &changes, |b, p| {
        // Panel y in 24..72; wide 16px bottom row (magenta/orange/teal) sits at y in 24..40; narrow 8px top row sits at y in 64..72.
        assert_px(p, b, 22, 36, COLORS[6]); // magenta BL moved to top-left (y=36 is inside 24..40)
        assert_px(p, b, 48, 36, COLORS[7]); // orange BC moved to top-centre
        assert_px(p, b, 48, 60, COLORS[4]); // white MC sits above the narrow 8px bottom row (60 < 64)
        assert_px(p, b, 22, 68, COLORS[0]); // red TL moved to bottom-left (y=68 is inside 64..72)
    });

    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(three_by_three_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite { flip: Sprite::FLIP_X | Sprite::FLIP_Y, ..Sprite::new(tex) }.with_size(Vec2::new(60.0, 40.0)),
            NineSlice2D { insets: [1.0; 4], scale: 8.0, repeat: 0, hollow: 0 },
        ));
    });
    check_both("flip_xy", &frame, &changes, |b, p| {
        assert_px(p, b, 22, 32, COLORS[8]); // BR -> TL
        assert_px(p, b, 74, 32, COLORS[6]); // BL -> TR
        assert_px(p, b, 22, 64, COLORS[2]); // TR -> BL
        assert_px(p, b, 74, 64, COLORS[0]); // TL -> BR
    });

    // 5. Repeat with cut last tile: 4x2 image, insets [1, 0, 1, 0], scale 8 => left=8, tile=16 (green 8px + blue 8px), right=8.
    //    Panel width = 8 + (16 + 8) + 8 = 40 (x in 28..68). Last tile shows only the green half (not blue).
    let (frame, changes) = capture(|e| {
        let tex = e.textures_mut().add(repeat_image());
        e.world_mut().spawn((
            Transform::default(),
            Sprite::new(tex).with_size(Vec2::new(40.0, 16.0)),
            NineSlice2D { insets: [1.0, 0.0, 1.0, 0.0], scale: 8.0, repeat: 1, hollow: 0 },
        ));
    });
    check_both("repeat_cut_last", &frame, &changes, |b, p| {
        assert_px(p, b, 32, 48, COLORS[0]); // left corner: red (28..36)
        assert_px(p, b, 40, 48, COLORS[1]); // tile 0 first half: green (36..44)
        assert_px(p, b, 48, 48, COLORS[2]); // tile 0 second half: blue (44..52)
        assert_px(p, b, 56, 48, COLORS[1]); // tile 1 cut half: green (52..60)
        assert_px(p, b, 64, 48, COLORS[3]); // right corner: yellow (60..68)
    });
}

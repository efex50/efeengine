//! Pixel tests for 9-slice UI panels across the fallback and iced backends.
//!
//! Tests:
//! - corners stay unchanged at two panel sizes (unscaled, `scale = 1.0`),
//! - edges stretch vs repeat with distinct alternating stripes,
//! - centre on vs off (hollow lets clear color show even when `Style::background` is set),
//! - border draws over the 9-slice,
//! - opacity blends over the background,
//! - hover state switches to the theme class's hover 9-slice texture,
//! - replacing a texture updates rendered pixels,
//! - removing a texture falls back to `Style::background`,
//! - a panel with only a 9-slice captures pointer input,
//! - fallback and iced produce matching pixels for the same unscaled scene.
#![cfg(any(feature = "fallback", all(feature = "iced", not(target_arch = "wasm32"))))]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use efeengine_core::input::{Filter, InputEvent, InputEventKind, WindowId};
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::Image;
use efeengine_ui::*;

const TEX_NINE: TextureHandle = TextureHandle { id: 1 };
const TEX_STRIPE: TextureHandle = TextureHandle { id: 2 };
const TEX_HOVER: TextureHandle = TextureHandle { id: 3 };

const SIZE: (u32, u32) = (360, 220);
const BG: [f32; 3] = [0.05, 0.05, 0.08];
const CAPTURE_DIR: &str = "/tmp/claude-1000/s/892503179919/scratchpad/orch";

// 9 distinct sRGB colours for a 3x3 grid image (inset = 4 px in a 12x12 texture).
const TL: [u8; 4] = [230, 40, 40, 255];
const T: [u8; 4] = [235, 220, 40, 255];
const TR: [u8; 4] = [40, 220, 60, 255];
const L: [u8; 4] = [40, 210, 230, 255];
const C: [u8; 4] = [50, 90, 235, 255];
const R: [u8; 4] = [225, 50, 220, 255];
const BL: [u8; 4] = [240, 140, 30, 255];
const B: [u8; 4] = [240, 240, 240, 255];
const BR: [u8; 4] = [140, 60, 230, 255];

fn nine_grid_image(colors: [[u8; 4]; 9]) -> Arc<Image> {
    let mut px = vec![0u8; 12 * 12 * 4];
    for y in 0..12 {
        let gy = y / 4;
        for x in 0..12 {
            let gx = x / 4;
            let c = colors[gy * 3 + gx];
            let i = (y * 12 + x) * 4;
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    Arc::new(Image::new(12, 12, px).unwrap())
}

/// 12x12 texture with alternating bright/dark stripes in the middle 4-pixel edges and centre so
/// tiled vs stretched output differs unmistakably.
fn stripe_image() -> Arc<Image> {
    let mut px = vec![0u8; 12 * 12 * 4];
    for y in 0..12 {
        for x in 0..12 {
            let c = if !(4..8).contains(&x) || !(4..8).contains(&y) {
                if (4..8).contains(&x) {
                    if x % 2 == 0 { [255, 255, 255, 255] } else { [30, 30, 30, 255] }
                } else if (4..8).contains(&y) {
                    if y % 2 == 0 { [255, 200, 0, 255] } else { [40, 40, 40, 255] }
                } else {
                    [80, 160, 240, 255]
                }
            } else if (x + y) % 2 == 0 {
                [220, 80, 80, 255]
            } else {
                [60, 20, 20, 255]
            };
            let i = (y * 12 + x) * 4;
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    Arc::new(Image::new(12, 12, px).unwrap())
}

fn base_images() -> Vec<(TextureHandle, Arc<Image>)> {
    vec![
        (TEX_NINE, nine_grid_image([TL, T, TR, L, C, R, BL, B, BR])),
        (TEX_STRIPE, stripe_image()),
        (TEX_HOVER, nine_grid_image([[0, 255, 120, 255]; 9])),
    ]
}

fn scene() -> UiTree {
    let mut t = UiTree::new();
    let mut theme = Theme::empty();
    theme.set_class(
        "hover-card",
        StateStyles {
            normal: Style::new().nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true)),
            hovered: Style::new().nine_slice(NineSliceStyle::new(TEX_HOVER.image_id(), [4.0; 4]).pixelated(true)),
            ..Default::default()
        },
    );
    t.set_theme(theme);

    let root = t.layer("l", Layer::top_left(0));
    let col = t.column(root).padding(10.0).gap(10.0).id();

    let r1 = t.row(col).gap(10.0).id();
    // Small (32x24) and large (100x40) panels with same 4px unscaled corners.
    t.container(r1)
        .width(32.0)
        .height(24.0)
        .background(Color::rgb(1.0, 0.0, 0.0))
        .nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true));
    t.container(r1)
        .width(100.0)
        .height(40.0)
        .background(Color::rgb(1.0, 0.0, 0.0))
        .nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true));
    // Hollow centre: clear background must show through (panel's red background is replaced).
    t.container(r1)
        .width(40.0)
        .height(40.0)
        .background(Color::rgb(1.0, 0.0, 0.0))
        .nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).center(false).pixelated(true));
    // Panel with both 9-slice and a 2px white border drawn over it.
    t.container(r1)
        .width(40.0)
        .height(40.0)
        .border(Border::new(2.0, Color::WHITE, 0.0))
        .nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true));

    let r2 = t.row(col).gap(10.0).id();
    // Stretched vs repeated stripe edges.
    t.container(r2).width(64.0).height(40.0).nine_slice(NineSliceStyle::new(TEX_STRIPE.image_id(), [4.0; 4]).repeat(false).pixelated(true));
    t.container(r2).width(64.0).height(40.0).nine_slice(NineSliceStyle::new(TEX_STRIPE.image_id(), [4.0; 4]).repeat(true).pixelated(true));
    // Theme class + hover state (button sits at x=158, y=60, 48x40).
    t.button(r2, "").class("hover-card").width(48.0).height(40.0);
    // Opacity 0.5 over clear colour.
    t.container(r2).width(40.0).height(40.0).opacity(0.5).nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true));

    t
}

fn close_rgb(got: [u8; 4], want: [u8; 4], tol: i32) -> bool {
    (0..3).all(|i| (got[i] as i32 - want[i] as i32).abs() <= tol)
}

fn save_capture(name: &str, png: &[u8]) {
    let dir = Path::new(CAPTURE_DIR);
    let _ = fs::create_dir_all(dir);
    let _ = fs::write(dir.join(name), png);
}

fn check_scene(px: &dyn Fn(u32, u32) -> [u8; 4], bg_u8: [u8; 4], tol: i32) {
    // Small panel at (10,10) 32x24: corners stay 4px.
    assert!(close_rgb(px(11, 11), TL, tol), "small TL {:?}", px(11, 11));
    assert!(close_rgb(px(40, 11), TR, tol), "small TR {:?}", px(40, 11));
    assert!(close_rgb(px(11, 32), BL, tol), "small BL {:?}", px(11, 32));
    assert!(close_rgb(px(40, 32), BR, tol), "small BR {:?}", px(40, 32));
    assert!(close_rgb(px(26, 22), C, tol), "small C {:?}", px(26, 22));

    // Large panel at (52,10) 100x40: corners stay the same 4px colors.
    assert!(close_rgb(px(53, 11), TL, tol), "large TL {:?}", px(53, 11));
    assert!(close_rgb(px(150, 11), TR, tol), "large TR {:?}", px(150, 11));
    assert!(close_rgb(px(53, 48), BL, tol), "large BL {:?}", px(53, 48));
    assert!(close_rgb(px(150, 48), BR, tol), "large BR {:?}", px(150, 48));
    assert!(close_rgb(px(100, 30), C, tol), "large C {:?}", px(100, 30));

    // Hollow panel at (162,10) 40x40: corners painted, centre shows clear BG (not red).
    assert!(close_rgb(px(163, 11), TL, tol), "hollow TL {:?}", px(163, 11));
    assert!(close_rgb(px(182, 30), bg_u8, tol), "hollow C should be bg {:?}", px(182, 30));

    // Bordered panel at (212,10) 40x40: 2px white border over 9-slice.
    assert!(close_rgb(px(213, 11), [255, 255, 255, 255], tol), "border edge {:?}", px(213, 11));
    assert!(close_rgb(px(215, 13), TL, tol), "corner inside border {:?}", px(215, 13));

    // Stretched (10,60) 64x40 vs repeated (84,60) 64x40 stripe panels.
    let stretch_row: Vec<[u8; 4]> = (16..68).map(|x| px(x, 61)).collect();
    let repeat_row: Vec<[u8; 4]> = (90..142).map(|x| px(x, 61)).collect();
    let transitions = |row: &[[u8; 4]]| row.windows(2).filter(|w| (w[0][0] as i32 - w[1][0] as i32).abs() > 100).count();
    assert!(transitions(&repeat_row) > transitions(&stretch_row), "repeat must have more stripe transitions than stretch");

    // Hover-card at (158,60) 48x40 shows normal TL when not hovered.
    assert!(close_rgb(px(159, 61), TL, tol), "normal hover-card {:?}", px(159, 61));

    // Opacity 0.5 panel at (216,60) 40x40: corner red channel is lower than opaque TL.
    let op = px(217, 61);
    assert!(op[0] > bg_u8[0] + 40 && op[0] < TL[0] - 20, "half-opacity corner {op:?}");
}

#[cfg(feature = "fallback")]
fn render_fallback(
    tree: &UiTree,
    images: &[(TextureHandle, Arc<Image>)],
    hover: Option<(f32, f32)>,
) -> efeengine_ui::fallback::offscreen::Shot {
    use efeengine_core::render::TextureChanges;
    use efeengine_ui::fallback::FallbackBackend;
    use efeengine_ui::fallback::offscreen::WgpuShooter;

    let mut b = FallbackBackend::new();
    b.set_caret_blink(false);
    b.set_antialias(false);
    let mut cx = UiBackendCx::new((SIZE.0 as f32, SIZE.1 as f32), 1.0);
    cx.images = images.to_vec();
    b.init(&mut cx);
    b.sync(tree, &[], tree.theme(), &mut cx);
    let atlas = TextureHandle { id: 900 };
    b.set_atlas_texture(atlas);
    if let Some((x, y)) = hover {
        b.prepare();
        let _ = b.input(&InputEvent {
            window: WindowId(0),
            kind: InputEventKind::MouseMotion { pos: (x, y), delta: (0.0, 0.0) },
            captured: false,
            timestamp_ns: 0,
        });
    }
    b.prepare();
    let mut changes = TextureChanges::default();
    changes.added.extend(images.iter().cloned());
    if let Some(img) = b.take_atlas_image() {
        changes.added.push((atlas, img));
    }
    let mut sh = WgpuShooter::new(SIZE).expect("wgpu adapter");
    sh.textures(&changes);
    sh.shoot(&mut b, BG).expect("fallback wgpu shoot")
}

#[cfg(feature = "fallback")]
#[test]
fn fallback_nine_slice_hit_testing_and_removal() {
    use efeengine_ui::fallback::FallbackBackend;

    let mut tree = UiTree::new();
    let root = tree.layer("l", Layer::top_left(0));
    tree.container(root)
        .width(40.0)
        .height(40.0)
        .background(Color::rgb(1.0, 0.0, 0.0))
        .nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]).pixelated(true));

    let mut b = FallbackBackend::new();
    let mut cx = UiBackendCx::new((100.0, 100.0), 1.0);
    cx.images = vec![(TEX_NINE, nine_grid_image([TL, T, TR, L, C, R, BL, B, BR]))];
    b.init(&mut cx);
    b.sync(&tree, &[], tree.theme(), &mut cx);
    b.prepare();

    // Panel with only 9-slice takes clicks inside its box.
    let mut tree2 = UiTree::new();
    let r2 = tree2.layer("l", Layer::top_left(0));
    tree2.container(r2).width(40.0).height(40.0).nine_slice(NineSliceStyle::new(TEX_NINE.image_id(), [4.0; 4]));
    let mut b2 = FallbackBackend::new();
    let mut cx2 = UiBackendCx::new((100.0, 100.0), 1.0);
    cx2.images = cx.images.clone();
    b2.init(&mut cx2);
    b2.sync(&tree2, &[], tree2.theme(), &mut cx2);
    b2.prepare();
    assert_eq!(
        b2.input(&InputEvent {
            window: WindowId(0),
            kind: InputEventKind::MouseMotion { pos: (20.0, 20.0), delta: (0.0, 0.0) },
            captured: false,
            timestamp_ns: 0,
        }),
        Filter::Captured
    );

    // Removing the texture falls back to the red background in SDL software pixels.
    let shot_loaded = efeengine_ui::fallback::offscreen::render_sdl(&tree, &cx.images, (60, 60), 1.0, BG).expect("sdl");
    assert!(close_rgb(shot_loaded.pixel(1, 1), TL, 6), "loaded corner {:?}", shot_loaded.pixel(1, 1));
    assert!(close_rgb(shot_loaded.pixel(10, 10), C, 6), "loaded center {:?}", shot_loaded.pixel(10, 10));
    let shot_removed = efeengine_ui::fallback::offscreen::render_sdl(&tree, &[], (60, 60), 1.0, BG).expect("sdl");
    assert!(close_rgb(shot_removed.pixel(10, 10), [255, 0, 0, 255], 6), "removed fallback {:?}", shot_removed.pixel(10, 10));
}

#[cfg(all(feature = "fallback", feature = "iced", not(target_arch = "wasm32")))]
#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn fallback_and_iced_nine_slice_pixels_match() {
    let imgs = base_images();
    let t = scene();
    let bg_u8 = [(BG[0] * 255.0).round() as u8, (BG[1] * 255.0).round() as u8, (BG[2] * 255.0).round() as u8, 255];

    let fb = render_fallback(&t, &imgs, None);
    let ic = efeengine_ui::native::render_offscreen(&t, &imgs, SIZE, 1.0, BG, None).expect("iced render");

    save_capture("r2-ui9-fallback.png", &fb.png());
    save_capture("r2-ui9-iced.png", &ic.png());

    check_scene(&|x, y| fb.pixel(x, y), bg_u8, 6);
    check_scene(&|x, y| ic.pixel(x, y), bg_u8, 6);

    // Every pixel of the unscaled 9-slice panels matches between fallback and iced.
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let a = fb.pixel(x, y);
            let b = ic.pixel(x, y);
            assert!(close_rgb(a, b, 4), "mismatch at ({x}, {y}): fallback={a:?} iced={b:?}");
        }
    }

    // Hover state switches hover-card at (158,60) to green TEX_HOVER in both backends.
    let fb_hov = render_fallback(&t, &imgs, Some((175.0, 80.0)));
    let ic_hov = efeengine_ui::native::offscreen::render_offscreen_with_cursor(&t, &imgs, SIZE, 1.0, BG, Some((175.0, 80.0)), None)
        .expect("iced hover");
    assert!(close_rgb(fb_hov.pixel(165, 70), [0, 255, 120, 255], 6), "fb hover {:?}", fb_hov.pixel(165, 70));
    assert!(close_rgb(ic_hov.pixel(165, 70), [0, 255, 120, 255], 6), "ic hover {:?}", ic_hov.pixel(165, 70));

    // Replacing TEX_NINE pixels updates both backends.
    let mut replaced_imgs = imgs.clone();
    replaced_imgs[0] = (TEX_NINE, nine_grid_image([[180, 80, 255, 255]; 9]));
    let fb_rep = render_fallback(&t, &replaced_imgs, None);
    let ic_rep = efeengine_ui::native::render_offscreen(&t, &replaced_imgs, SIZE, 1.0, BG, None).expect("iced replaced");
    assert!(close_rgb(fb_rep.pixel(11, 11), [180, 80, 255, 255], 6), "fb replaced {:?}", fb_rep.pixel(11, 11));
    assert!(close_rgb(ic_rep.pixel(11, 11), [180, 80, 255, 255], 6), "ic replaced {:?}", ic_rep.pixel(11, 11));

    // Removing TEX_NINE falls back to red background in iced too.
    let ic_rm = efeengine_ui::native::render_offscreen(&t, &[], SIZE, 1.0, BG, None).expect("iced removed");
    assert!(close_rgb(ic_rm.pixel(15, 15), [255, 0, 0, 255], 6), "ic removed fallback {:?}", ic_rm.pixel(15, 15));
}

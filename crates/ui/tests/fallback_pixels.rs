//! The fallback backend's frames rendered with SDL's software renderer (runs anywhere) and,
//! `#[ignore]`d, with wgpu on a real GPU; pixels are checked and the two modes compared.
#![cfg(feature = "fallback")]

use std::sync::Arc;

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{Image, TextureChanges};
use efeengine_ui::fallback::FallbackBackend;
use efeengine_ui::fallback::offscreen::{SdlShooter, Shot, WgpuShooter, render_sdl, render_wgpu};
use efeengine_ui::fallback::text::AtlasUpdate;
use efeengine_ui::*;

const BG: [f32; 3] = [0.0, 0.0, 0.0];

fn scene() -> (UiTree, Vec<(TextureHandle, Arc<Image>)>) {
    let img = TextureHandle { id: 3 };
    let mut t = UiTree::new();
    let root = t.layer("l", Layer::top_left(0));
    let row = t.container(root).style(Style::new().direction(Direction::Row).gap(10.0).padding(10.0)).id();
    t.container(row).style(
        Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)).background(Color::rgb(1.0, 0.0, 0.0)).border(Border::new(
            2.0,
            Color::rgb(0.0, 1.0, 0.0),
            10.0,
        )),
    );
    t.image(row, img.image_id(), ImageFit::Fill).style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)));
    t.text(row, "Hello").style(Style::new().text_color(Color::WHITE).font_size(20.0));
    (t, vec![(img, Arc::new(Image::solid(8, 8, [0, 0, 255, 255])))])
}

fn px(s: &Shot, x: u32, y: u32) -> [u8; 3] {
    let p = s.pixel(x, y);
    [p[0], p[1], p[2]]
}

fn close(a: [u8; 3], b: [u8; 3], tol: i32) -> bool {
    a.iter().zip(&b).all(|(x, y)| (*x as i32 - *y as i32).abs() <= tol)
}

fn check(s: &Shot, tol: i32) {
    // box at (10,10) 40x40: green border ring 2px, red inside, rounded corner shows the background
    assert!(close(px(s, 30, 30), [255, 0, 0], tol), "fill {:?}", px(s, 30, 30));
    assert!(close(px(s, 30, 11), [0, 255, 0], tol), "border {:?}", px(s, 30, 11));
    assert!(close(px(s, 10, 10), [0, 0, 0], tol), "rounded corner is background: {:?}", px(s, 10, 10));
    // the image at (60, 10): blue
    assert!(close(px(s, 80, 30), [0, 0, 255], tol), "image {:?}", px(s, 80, 30));
    // the text starts at x = 110: some near-white pixels in its row
    let white = (110..190).any(|x| (10..40).any(|y| px(s, x, y).iter().all(|c| *c > 230)));
    assert!(white, "no text pixels");
    // nothing right of the text
    assert_eq!(px(s, 300, 30), [0, 0, 0]);
}

#[test]
fn sdl_software_pixels() {
    let (t, images) = scene();
    let s = render_sdl(&t, &images, (320, 80), 1.0, BG).expect("render");
    check(&s, 2);
}

#[test]
fn sdl_at_2x_is_sharp_and_twice_as_big() {
    let (t, images) = scene();
    let s = render_sdl(&t, &images, (640, 160), 2.0, BG).expect("render");
    // the red box now spans 20..100
    assert!(close(px(&s, 60, 60), [255, 0, 0], 2));
    assert!(close(px(&s, 60, 22), [0, 255, 0], 2), "border {:?}", px(&s, 60, 22));
    assert!(close(px(&s, 160, 60), [0, 0, 255], 2));
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn wgpu_pixels_and_parity_with_sdl() {
    let (t, images) = scene();
    let a = render_wgpu(&t, &images, (320, 80), 1.0, BG).expect("wgpu render");
    check(&a, 3);
    let b = render_sdl(&t, &images, (320, 80), 1.0, BG).expect("sdl render");
    // Edges (feathered meshes, glyphs) blend in linear space under wgpu and in encoded space
    // under SDL, so compare the share of pixels that differ a lot, and the mean.
    let n = a.rgba.len() / 4;
    let mut big = 0usize;
    let mut sum = 0u64;
    for i in 0..n {
        let d = (0..3).map(|c| (a.rgba[i * 4 + c] as i32 - b.rgba[i * 4 + c] as i32).unsigned_abs()).max().unwrap();
        sum += d as u64;
        big += (d > 64) as usize;
    }
    eprintln!("wgpu vs sdl: {big} of {n} pixels differ by more than 64, mean {:.3}", sum as f64 / n as f64);
    assert!(big * 100 < n, "more than 1% of the pixels differ strongly");
    assert!((sum as f64 / n as f64) < 3.0);
}

/// A blue image and a red box inside a scroll: `outer` is the opacity of the container around
/// the scroll, `own` that of the image.
fn faded_scroll(outer: f32, own: f32) -> Shot {
    let img = TextureHandle { id: 3 };
    let mut t = UiTree::new();
    let root = t.layer("l", Layer::top_left(0));
    let fade = t.container(root).style(Style::new().opacity(outer)).id();
    let scroll = t.scroll(fade).style(Style::new().width(Size::Px(100.0)).height(Size::Px(60.0))).id();
    t.image(scroll, img.image_id(), ImageFit::Fill).style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)).opacity(own));
    t.container(scroll).style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)).background(Color::rgb(1.0, 0.0, 0.0)));
    let images = vec![(img, Arc::new(Image::solid(8, 8, [0, 0, 255, 255])))];
    render_sdl(&t, &images, (120, 80), 1.0, BG).expect("render")
}

#[test]
fn opacity_of_an_image_and_of_its_ancestors_in_a_scroll() {
    let s = faded_scroll(1.0, 0.5);
    assert!(close(px(&s, 20, 20), [0, 0, 128], 2), "own {:?}", px(&s, 20, 20));
    assert!(close(px(&s, 20, 50), [255, 0, 0], 2), "sibling {:?}", px(&s, 20, 50));
    // CSS `opacity`: the whole subtree fades, multiplied with the node's own.
    let s = faded_scroll(0.5, 1.0);
    assert!(close(px(&s, 20, 20), [0, 0, 128], 2), "inherited {:?}", px(&s, 20, 20));
    assert!(close(px(&s, 20, 50), [128, 0, 0], 2), "box {:?}", px(&s, 20, 50));
    let s = faded_scroll(0.5, 0.5);
    assert!(close(px(&s, 20, 20), [0, 0, 64], 2), "both {:?}", px(&s, 20, 20));
}

/// A live backend over a translucent scene: a half transparent rounded panel with a border, faded
/// text, a checkbox and a straight-alpha image.
fn live(premultiplied: bool) -> (FallbackBackend, UiTree, UiBackendCx, WidgetId) {
    let img = TextureHandle { id: 3 };
    let mut t = UiTree::new();
    let root = t.layer("l", Layer::top_left(0));
    let panel = t
        .container(root)
        .style(Style::new().padding(8.0).gap(4.0).background(Color { r: 0.2, g: 0.6, b: 0.9, a: 0.6 }).border(Border::new(
            3.0,
            Color { r: 1.0, g: 1.0, b: 0.0, a: 0.5 },
            8.0,
        )))
        .id();
    let label = t.text(panel, "abc").style(Style::new().font_size(24.0).text_color(Color { r: 1.0, g: 0.4, b: 0.3, a: 0.8 })).id();
    t.checkbox(panel, "check", true);
    t.image(panel, img.image_id(), ImageFit::Fill).style(Style::new().width(Size::Px(30.0)).height(Size::Px(30.0)).opacity(0.7));
    let mut b = FallbackBackend::new();
    b.set_premultiplied(premultiplied);
    b.set_caret_blink(false);
    let mut cx = UiBackendCx::new((200.0, 160.0), 1.0);
    cx.images = vec![(img, Arc::new(Image::solid(4, 4, [0, 255, 0, 160])))];
    b.init(&mut cx);
    b.set_atlas_texture(TextureHandle { id: 900 });
    let ch = t.take_changes();
    b.sync(&t, &ch, t.theme(), &mut cx);
    (b, t, cx, label)
}

/// The image the backend asked for (SDL has to be given it once, outside the atlas).
fn image_change() -> TextureChanges {
    TextureChanges { added: vec![(TextureHandle { id: 3 }, Arc::new(Image::solid(4, 4, [0, 255, 0, 160])))], ..Default::default() }
}

fn worst(a: &Shot, b: &Shot) -> u8 {
    a.rgba.iter().zip(&b.rgba).map(|(x, y)| x.abs_diff(*y)).max().unwrap()
}

#[test]
fn premultiplied_mode_looks_like_straight_alpha_sdl() {
    let shots = [false, true].map(|premultiplied| {
        let (mut b, ..) = live(premultiplied);
        let mut s = SdlShooter::new((200, 160)).expect("sdl");
        s.textures(&image_change());
        s.shoot(&mut b, [0.3, 0.3, 0.3]).expect("shot")
    });
    assert!(shots[0].rgba.chunks(4).any(|p| p[0] > 150 && p[1] < 150), "text drawn");
    assert!(worst(&shots[0], &shots[1]) <= 3, "worst channel difference {}", worst(&shots[0], &shots[1]));
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn premultiplied_mode_looks_like_straight_alpha_wgpu() {
    let shots = [false, true].map(|premultiplied| {
        let (mut b, ..) = live(premultiplied);
        let mut s = WgpuShooter::new((200, 160)).expect("wgpu");
        s.textures(&image_change());
        s.shoot(&mut b, [0.3, 0.3, 0.3]).expect("shot")
    });
    // Glyph edges are filtered differently only by rounding.
    assert!(worst(&shots[0], &shots[1]) <= 6, "worst channel difference {}", worst(&shots[0], &shots[1]));
}

/// New glyphs arrive as a sub-rectangle and look like a full upload.
fn patched_like_full(mut shoot: impl FnMut(&mut FallbackBackend) -> Shot, full: impl FnOnce(&mut FallbackBackend) -> Shot) {
    let (mut b, mut t, mut cx, label) = live(false);
    shoot(&mut b);
    t.set_text(label, "xyz!?");
    let ch = t.take_changes();
    b.sync(&t, &ch, t.theme(), &mut cx);
    let patched = shoot(&mut b);
    b.set_atlas_texture(TextureHandle { id: 901 });
    let full = full(&mut b);
    assert_eq!(worst(&patched, &full), 0);
}

#[test]
fn atlas_patches_sdl() {
    let (mut b, mut t, mut cx, label) = live(false);
    b.prepare();
    assert!(matches!(b.take_atlas_update(), Some(AtlasUpdate::Full(_))));
    t.set_text(label, "Q");
    let ch = t.take_changes();
    b.sync(&t, &ch, t.theme(), &mut cx);
    b.prepare();
    match b.take_atlas_update() {
        Some(AtlasUpdate::Patch { image, .. }) => assert!(image.width() < 64 && image.height() < 64, "{:?}", image.size()),
        _ => panic!("expected a patch"),
    }
    assert!(b.take_atlas_update().is_none());

    let s = std::cell::RefCell::new(SdlShooter::new((200, 160)).expect("sdl"));
    s.borrow_mut().textures(&image_change());
    patched_like_full(|b| s.borrow_mut().shoot(b, BG).expect("shot"), |b| s.borrow_mut().shoot(b, BG).expect("shot"));
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn atlas_patches_wgpu() {
    let s = std::cell::RefCell::new(WgpuShooter::new((200, 160)).expect("wgpu"));
    s.borrow_mut().textures(&image_change());
    patched_like_full(|b| s.borrow_mut().shoot(b, BG).expect("shot"), |b| s.borrow_mut().shoot(b, BG).expect("shot"));
}

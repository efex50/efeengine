//! `opacity` fades a whole subtree. Neither native backend composites it as a group (CSS does):
//! every primitive is blended on its own with the product of its ancestors' opacities.

use std::sync::Arc;

use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::Image;
use efeengine_ui::*;

use crate::harness::{Kind, both};

const IMG: TextureHandle = TextureHandle { id: 3 };

/// A half transparent red box with a half transparent green box (so a quarter), a blue image and
/// text inside, a bordered box in a faded subtree, and an opaque sibling.
fn scene() -> (UiTree, Vec<(TextureHandle, Arc<Image>)>) {
    let mut t = UiTree::new();
    let root = t.layer("l", Layer::top_left(0));
    let row = t.container(root).style(Style::new().direction(Direction::Row).align(Align::Start)).id();
    let outer = t
        .container(row)
        .style(Style::new().width(Size::Px(100.0)).height(Size::Px(130.0)).padding(20.0).background(Color::rgb(1.0, 0.0, 0.0)).opacity(0.5))
        .id();
    t.container(outer).style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)).background(Color::rgb(0.0, 1.0, 0.0)).opacity(0.5));
    t.image(outer, IMG.image_id(), ImageFit::Fill).style(Style::new().width(Size::Px(40.0)).height(Size::Px(20.0)));
    t.text(outer, "MMM").style(Style::new().text_color(Color::WHITE).font_size(16.0));
    let faded = t.container(row).style(Style::new().opacity(0.5)).id();
    let mid = t.container(faded).id();
    t.container(mid).style(Style::new().width(Size::Px(60.0)).height(Size::Px(60.0)).border(Border::new(10.0, Color::WHITE, 0.0)));
    t.container(row).style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0)).background(Color::rgb(1.0, 0.0, 0.0)));
    (t, vec![(IMG, Arc::new(Image::solid(8, 8, [0, 0, 255, 255])))])
}

/// The pixel reader of one backend rendering on the GPU (blending in linear space).
fn render(kind: Kind, tree: &UiTree, images: &[(TextureHandle, Arc<Image>)]) -> Box<dyn Fn(u32, u32) -> [u8; 4]> {
    let size = (320, 160);
    match kind {
        #[cfg(feature = "fallback")]
        Kind::Fallback => {
            let s = efeengine_ui::fallback::offscreen::render_wgpu(tree, images, size, 1.0, [0.0; 3]).expect("render");
            Box::new(move |x, y| s.pixel(x, y))
        }
        #[cfg(feature = "iced")]
        Kind::Iced => {
            let s = efeengine_ui::native::render_offscreen(tree, images, size, 1.0, [0.0; 3], None).expect("render");
            Box::new(move |x, y| s.pixel(x, y))
        }
    }
}

fn check(px: &dyn Fn(u32, u32) -> [u8; 4]) {
    let near = |x, y, want: [u8; 3]| {
        let got = px(x, y);
        assert!((0..3).all(|i| got[i].abs_diff(want[i]) <= 3), "({x}, {y}): {got:?}, expected {want:?}");
    };
    // sRGB of linear 0.5 is 188, 0.375 is 165, 0.25 is 137.
    near(5, 5, [188, 0, 0]);
    // The box inside shows its parent through itself (a group blend would give no red here).
    near(30, 30, [165, 137, 0]);
    // The image takes its parent's opacity.
    near(30, 70, [137, 0, 188]);
    // A border two levels below the faded node.
    near(105, 30, [188, 188, 188]);
    // The sibling outside is untouched.
    near(180, 20, [255, 0, 0]);
    // Text: white at half opacity over half red is visible and never full white.
    let text: Vec<[u8; 4]> = (20..80).flat_map(|x| (80..104).map(move |y| (x, y))).map(|(x, y)| px(x, y)).collect();
    assert!(text.iter().any(|p| p[1] > 120), "no text");
    assert!(text.iter().all(|p| p[1] < 195), "text is not faded");
}

mod pixels {
    use super::*;

    #[cfg(feature = "fallback")]
    #[test]
    #[ignore = "needs a GPU (wgpu adapter)"]
    fn fallback() {
        let (t, i) = scene();
        check(&*render(Kind::Fallback, &t, &i));
    }

    #[cfg(feature = "iced")]
    #[test]
    #[ignore = "needs a GPU (wgpu adapter)"]
    fn iced() {
        let (t, i) = scene();
        check(&*render(Kind::Iced, &t, &i));
    }
}

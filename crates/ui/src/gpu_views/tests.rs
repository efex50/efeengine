use std::cell::Cell;
use std::rc::Rc;

use super::*;
use crate::backend::UiBackendCx;
use crate::fallback::FallbackBackend;
use crate::fallback::offscreen::{SdlShooter, WgpuShooter};
use crate::painter::UiPainter;
use crate::{Layer, Size, Style, UiTree};

/// Half transparent green, premultiplied, in linear space.
struct Fill(Rc<Cell<(u32, u32)>>);

impl UiPainter for Fill {
    fn resize(&mut self, _gpu: &Gpu, _target: &ViewTarget) {
        let (r, p) = self.0.get();
        self.0.set((r + 1, p));
    }

    fn paint(&mut self, _gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, target: &ViewTarget) {
        let (r, p) = self.0.get();
        self.0.set((r, p + 1));
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.0, g: 0.5, b: 0.0, a: 0.5 }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
}

fn backend() -> (FallbackBackend, UiTree, UiBackendCx, WidgetId) {
    let mut tree = UiTree::new();
    let l = tree.layer("l", Layer::top_left(0));
    let view = tree.gpu_view(l, "fill").style(Style::new().width(Size::Px(40.0)).height(Size::Px(40.0))).id();
    let mut b = FallbackBackend::new();
    let mut cx = UiBackendCx::new((64.0, 64.0), 1.0);
    b.init(&mut cx);
    b.set_atlas_texture(TextureHandle { id: 900 });
    let ch = tree.take_changes();
    b.sync(&tree, &ch, tree.theme(), &mut cx);
    (b, tree, cx, view)
}

#[test]
fn without_a_painting_host_a_placeholder_is_drawn() {
    let (mut b, ..) = backend();
    let shot = SdlShooter::new((64, 64)).unwrap().shoot(&mut b, [0.0; 3]).unwrap();
    let p = shot.pixel(10, 5);
    assert!(p[0] > 20 && p[2] > p[0], "placeholder fill {p:?}");
    assert_eq!(&shot.pixel(50, 50)[..3], [0, 0, 0]);
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn paints_into_the_view_and_frees_it() {
    let (mut b, mut tree, mut cx, view) = backend();
    let mut shooter = WgpuShooter::new((64, 64)).unwrap();
    let calls = Rc::new(Cell::new((0, 0)));
    let painters = UiPainters::new();
    painters.add("fill", Fill(calls.clone()));
    let (mut host, mut textures, mut attach) = (GpuViewHost::default(), Textures::new(), GpuAttachments::new());

    for _ in 0..2 {
        host.window(0, &mut b, &painters, &shooter.gpu(), &mut textures, &mut attach);
        host.finish(&mut textures);
        for (h, t) in attach.take() {
            shooter.attach(h, t);
        }
    }
    assert_eq!(calls.get(), (1, 2), "resize once, paint every frame");
    assert_eq!(textures.len(), 1);
    let shot = shooter.shoot(&mut b, [1.0, 0.0, 0.0]).unwrap();
    // Linear (0, .5, 0, .5) over linear red: half of each, sRGB 188.
    let p = shot.pixel(20, 20);
    assert!(p[0].abs_diff(188) <= 2 && p[1].abs_diff(188) <= 2 && p[2] <= 2, "{p:?}");
    assert_eq!(&shot.pixel(50, 50)[..3], [255, 0, 0]);

    tree.remove(view);
    let ch = tree.take_changes();
    b.sync(&tree, &ch, tree.theme(), &mut cx);
    host.window(0, &mut b, &painters, &shooter.gpu(), &mut textures, &mut attach);
    host.finish(&mut textures);
    assert!(textures.is_empty());
}

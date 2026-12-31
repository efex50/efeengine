//! Golden quad numbers for `WorldText`: identical on native and `wasm32`.

use efeengine_core::prelude::*;
use efeengine_core::render::Quad2D;
use efeengine_text2d::{TEXT_QUAD_RANK, Text2DPlugin, TextAlign, WorldText};

const DT: f64 = 1.0 / 60.0;

fn hash_quads(quads: &[Quad2D]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, b: u8| {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for q in quads {
        let vals = [
            q.center[0],
            q.center[1],
            q.axis_x[0],
            q.axis_x[1],
            q.axis_y[0],
            q.axis_y[1],
            q.uv_min[0],
            q.uv_min[1],
            q.uv_max[0],
            q.uv_max[1],
            q.color[0],
            q.color[1],
            q.color[2],
            q.color[3],
        ];
        for v in vals {
            // Quantise to 1e-4 to catch any real geometry/UV divergence while ignoring 1-ULP libm
            // rounding differences across targets.
            let qv = (f64::from(v) * 10_000.0).round() as i64;
            for b in qv.to_le_bytes() {
                mix(&mut h, b);
            }
        }
    }
    h
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[test]
fn golden_quads_match_across_targets() {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, size: (640, 480), ..EngineConfig::headless() }).expect("headless engine");
    e.add_plugin(Text2DPlugin).expect("text2d");
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    e.world_mut().spawn((
        Transform { position: Vec2::new(12.25, -4.5), rotation: 0.25, scale: Vec2::new(1.5, 0.75) },
        WorldText::new("Merhaba ŞĞÜÖÇİ", 16.0)
            .with_color([0.9, 0.8, 0.4, 1.0])
            .with_bold(true)
            .with_align(TextAlign::Center)
            .with_wrap_width(120.0)
            .with_anchor(Vec2::new(0.25, 0.75))
            .with_layer(2),
    ));
    e.run_frames(2, DT);
    let rf = e.render_frame();
    assert_eq!(rf.d2.quads.batches.len(), 1);
    assert_eq!(rf.d2.quads.batches[0].style.rank, TEXT_QUAD_RANK);
    assert_eq!(rf.d2.quads.batches[0].style.layer, 2);
    let quads = &rf.d2.quads.quads;
    let first = quads[0];
    let last = quads[quads.len() - 1];
    let digest = (quads.len(), hash_quads(quads));
    assert_eq!(digest, (13, 2115236751341888591), "golden quads changed: first={first:?} last={last:?}");
    let _ = (first, last);
    for q in quads {
        assert!(q.is_finite());
        assert!(q.uv_min[0] >= 0.0 && q.uv_max[0] <= 1.0);
        assert!(q.uv_min[1] >= 0.0 && q.uv_max[1] <= 1.0);
    }
}

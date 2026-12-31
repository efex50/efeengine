use efeengine_core::glam::Vec3;
use efeengine_shaders::SpriteBlend;

use super::*;

fn ortho(w: f32, h: f32) -> Mat4 {
    Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / 20.0, 0.0),
        Vec4::new(-1.0, -1.0, 0.5, 1.0),
    )
}

fn quad(center: [f32; 2], size: [f32; 2], radians: f32) -> SpriteQuad {
    SpriteQuad { center, size, radians, layer: 0, color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] }
}

fn staged(layer: i32, id: ShaderId, marker: f32) -> StagedQuad {
    StagedQuad {
        layer,
        id,
        gpu: InstanceGpu { rect: [marker, 0.0, 1.0, 1.0], rotation: [1.0, 0.0], color: [1.0; 4], data0: [0.0; 4], data1: [0.0; 4] },
    }
}

#[test]
fn pack_layered_runs_splits_at_layer_change_and_is_stable_without_alloc() {
    let reg = efeengine_shaders::ShaderRegistry::default();
    let src = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let mk = |n: &str| {
        reg.register(
            "t",
            efeengine_shaders::ShaderDesc {
                name: n.into(),
                kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                wgsl: Arc::from(src),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap()
    };
    let a = mk("a");
    let b = mk("b");

    // Same shader across two layers splits runs; same layer keeps A -> B -> A submission order.
    let items = [staged(5, a, 1.0), staged(0, a, 2.0), staged(0, b, 3.0), staged(0, a, 4.0), staged(5, a, 5.0), staged(-3, b, 6.0)];
    let (mut order, mut scratch, mut staging, mut runs, mut layer_ranges, mut layers) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

    pack_layered_runs(&items, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
    assert_eq!(layers, vec![-3, 0, 5]);
    assert_eq!(layer_ranges, vec![(-3, 0..1), (0, 1..4), (5, 4..5)]);
    assert_eq!(runs, vec![(b, 0..1), (a, 1..2), (b, 2..3), (a, 3..4), (a, 4..6)]);
    let markers: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
    assert_eq!(markers, vec![6.0, 2.0, 3.0, 4.0, 1.0, 5.0]);

    // Second identical frame reuses every allocation (order/scratch may swap, capacities unchanged).
    let caps = (order.capacity(), scratch.capacity(), staging.capacity(), runs.capacity(), layer_ranges.capacity(), layers.capacity());
    let order_bufs = [order.as_ptr(), scratch.as_ptr()];
    let other_ptrs = (staging.as_ptr(), runs.as_ptr(), layer_ranges.as_ptr());
    layers.clear();
    pack_layered_runs(&items, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
    assert_eq!(
        (order.capacity(), scratch.capacity(), staging.capacity(), runs.capacity(), layer_ranges.capacity(), layers.capacity()),
        caps
    );
    assert!(order_bufs.contains(&order.as_ptr()) && order_bufs.contains(&scratch.as_ptr()));
    assert_eq!((staging.as_ptr(), runs.as_ptr(), layer_ranges.as_ptr()), other_ptrs);
}

#[test]
fn buffer_size_truncation_happens_in_submission_order_before_sort() {
    let reg = efeengine_shaders::ShaderRegistry::default();
    let src = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let a = reg
        .register(
            "t",
            efeengine_shaders::ShaderDesc {
                name: "a".into(),
                kind: ShaderKind::Sprite { blend: SpriteBlend::Alpha },
                wgsl: Arc::from(src),
                vertex: None,
                fragment: Some("fs_main".into()),
                compute: None,
                params: Vec::new(),
                textures: Vec::new(),
            },
        )
        .unwrap();
    let mut s1 = vec![staged(10, a, 1.0), staged(-5, a, 2.0), staged(-100, a, 3.0)];
    let mut s2 = vec![staged(-100, a, 1.0), staged(50, a, 2.0), staged(100, a, 3.0)];
    s1.truncate(2);
    s2.truncate(2);
    let (mut order, mut scratch, mut staging, mut runs, mut layer_ranges, mut layers) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    pack_layered_runs(&s1, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
    let kept1: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
    assert_eq!(kept1, vec![2.0, 1.0]);
    layers.clear();
    pack_layered_runs(&s2, &mut order, &mut scratch, &mut staging, &mut runs, &mut layer_ranges, &mut layers);
    let kept2: Vec<f32> = staging.iter().map(|g| g.rect[0]).collect();
    assert_eq!(kept2, vec![1.0, 2.0]);
}

#[test]
fn projected_area_clips_to_viewport_and_rejects_empty() {
    let vp = ortho(100.0, 80.0);
    let full = project_clipped_area(vp, &quad([50.0, 40.0], [100.0, 80.0], 0.0), (100, 80)).unwrap();
    assert!((full - 8000.0).abs() < 1e-6);

    let half = project_clipped_area(vp, &quad([0.0, 40.0], [40.0, 20.0], 0.0), (100, 80)).unwrap();
    assert!((half - 400.0).abs() < 1e-3, "half area was {half}");

    assert!(project_clipped_area(vp, &quad([200.0, 40.0], [20.0, 20.0], 0.0), (100, 80)).is_none());
    assert!(project_clipped_area(vp, &quad([50.0, 40.0], [0.0, 20.0], 0.0), (100, 80)).is_none());

    // Rotated 40x20 quad at center has larger axis-aligned projected box (~42.4 x 42.4).
    let rot = project_clipped_area(vp, &quad([50.0, 40.0], [40.0, 20.0], std::f32::consts::FRAC_PI_4), (100, 80)).unwrap();
    assert!(rot > 1700.0 && rot < 1900.0, "rotated area was {rot}");

    // Negative w (behind camera) is rejected.
    let behind = Mat4::from_translation(Vec3::ZERO)
        * Mat4::from_cols_array_2d(&[[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, -1.0]]);
    assert!(project_clipped_area(behind, &quad([0.0, 0.0], [10.0, 10.0], 0.0), (100, 80)).is_none());
}

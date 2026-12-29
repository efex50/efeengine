//! `Assets3D::add_model` validation/limits and tangent generation (public function and automatic
//! generation on normal-mapped models).

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Vec3};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{
    Channel, ChannelValues, Geometry, ImportErrorKind, ImportWarningKind, Interpolation, MaterialAsset, ModelAsset, ModelNode, ModelPart,
    Rig, Sampler, Skin, SkinVertex, Sphere, Target, TextureRef, Trs, Vertex,
};
use efeengine_render3d::{AssetError, AssetState, Assets3D, ImportLimits, fixtures, generate_tangents};

fn single_quad(uvs: [[f32; 2]; 4], tangents: [[f32; 4]; 4]) -> Geometry {
    let positions = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]];
    let vertices = (0..4).map(|i| Vertex { position: positions[i], normal: [0.0, 0.0, 1.0], uv: uvs[i], tangent: tangents[i] }).collect();
    Geometry { vertices, indices: vec![0, 1, 2, 0, 2, 3], bounds: Sphere::default(), skin: Vec::new() }
}

fn model_of(geom: Geometry, material: MaterialAsset, images: Vec<Arc<Image>>) -> ModelAsset {
    ModelAsset {
        geometries: vec![geom],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        node_names: Vec::new(),
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![material],
        images,
        rig: Rig::default(),
    }
}

fn normal_material() -> MaterialAsset {
    MaterialAsset {
        metallic: 0.0,
        roughness: 0.5,
        normal_scale: 0.75,
        normal_image: Some(TextureRef { image: 0, sampler: Sampler::default() }),
        ..MaterialAsset::default()
    }
}

fn assert_import_err(res: Result<efeengine_core::prelude::MeshHandle, AssetError>, label: &str) {
    assert!(matches!(res, Err(AssetError::Import { key: None, .. })), "{label}: got {res:?}");
}

#[test]
fn add_model_accepts_static_and_rigged_fixtures_and_respects_budget() {
    let mut assets = Assets3D::default();
    let expected = fixtures::test_model();
    let handle = assets.add_model(expected.clone()).unwrap();
    assert!(matches!(assets.state(handle), Some(AssetState::Ready { revision: 1 })));
    assert_eq!(assets.snapshot().model(handle.id, 1).unwrap().model, expected);
    assert!(assets.warnings(handle).is_empty());

    let rigged = fixtures::character();
    let rh = assets.add_model(rigged.clone()).unwrap();
    assert_eq!(assets.snapshot().model(rh.id, 1).unwrap().model, rigged);

    // Budget is enforced without leaving a stray entry.
    let used = assets.used_bytes();
    assets.set_budget(used + 1);
    assert!(matches!(assets.add_model(expected), Err(AssetError::Budget { .. })));
    assert_eq!(assets.used_bytes(), used);
    assert_eq!(assets.snapshot().models.len(), 2);
}

#[test]
fn add_model_enforces_importer_checks_and_limits_without_panicking() {
    let valid_cube = || model_of(fixtures::cube(), MaterialAsset { metallic: 0.0, ..MaterialAsset::default() }, Vec::new());

    // Parent order / out-of-range / node depth.
    let mut bad_parent = valid_cube();
    bad_parent.nodes[0].parent = Some(0);
    assert_import_err(Assets3D::default().add_model(bad_parent), "self parent");

    let mut deep = valid_cube();
    deep.nodes.push(ModelNode { parent: Some(0), local: Mat4::IDENTITY.to_cols_array_2d() });
    let mut assets = Assets3D::default();
    assets.set_limits(ImportLimits { node_depth: 1, ..ImportLimits::untrusted() });
    assert_import_err(assets.add_model(deep), "node depth limit");

    // Non-affine and oversized node matrices.
    let mut non_affine = valid_cube();
    non_affine.nodes[0].local[3][3] = 2.0;
    assert_import_err(Assets3D::default().add_model(non_affine), "non-affine matrix");

    let mut huge_node = valid_cube();
    huge_node.nodes[0].local[3][0] = 1e13;
    assert_import_err(Assets3D::default().add_model(huge_node), "oversized node translation");

    // Out-of-range part references.
    let mut bad_part = valid_cube();
    bad_part.parts[0].geometry = 9;
    assert_import_err(Assets3D::default().add_model(bad_part), "bad part geometry");

    let mut bad_part_mat = valid_cube();
    bad_part_mat.parts[0].material = 4;
    assert_import_err(Assets3D::default().add_model(bad_part_mat), "bad part material");

    let mut bad_part_node = valid_cube();
    bad_part_node.parts[0].node = 3;
    assert_import_err(Assets3D::default().add_model(bad_part_node), "bad part node");

    // Empty, non-multiple-of-3, and out-of-range indices.
    let mut empty = valid_cube();
    empty.geometries[0].vertices.clear();
    assert_import_err(Assets3D::default().add_model(empty), "empty vertices");

    let mut bad_tri = valid_cube();
    bad_tri.geometries[0].indices.pop();
    assert_import_err(Assets3D::default().add_model(bad_tri), "indices not multiple of 3");

    let mut oob_idx = valid_cube();
    oob_idx.geometries[0].indices[0] = 999;
    assert_import_err(Assets3D::default().add_model(oob_idx), "index out of range");

    // Vertex bounds: NaN position, oversized UV, NaN normal, NaN tangent.
    let mut nan_pos = valid_cube();
    nan_pos.geometries[0].vertices[0].position[0] = f32::NAN;
    assert_import_err(Assets3D::default().add_model(nan_pos), "NaN position");

    let mut big_uv = valid_cube();
    big_uv.geometries[0].vertices[0].uv[0] = 1e7;
    assert_import_err(Assets3D::default().add_model(big_uv), "huge UV");

    let mut nan_normal = valid_cube();
    nan_normal.geometries[0].vertices[0].normal[1] = f32::INFINITY;
    assert_import_err(Assets3D::default().add_model(nan_normal), "Inf normal");

    let mut nan_tangent = valid_cube();
    nan_tangent.geometries[0].vertices[0].tangent[2] = f32::NAN;
    assert_import_err(Assets3D::default().add_model(nan_tangent), "NaN tangent");

    // Zero-length normal is warned and replaced with +Z.
    let mut zero_normal = valid_cube();
    zero_normal.geometries[0].vertices[0].normal = [0.0; 3];
    let mut assets = Assets3D::default();
    let h = assets.add_model(zero_normal).unwrap();
    assert_eq!(assets.snapshot().model(h.id, 1).unwrap().model.geometries[0].vertices[0].normal, [0.0, 0.0, 1.0]);
    assert!(assets.warnings(h).iter().any(|w| w.kind == ImportWarningKind::Ignored("zero-length normal")));

    // Material checks: out-of-range image, factor clamping, non-finite factor/scale, negative cutoff.
    let mut bad_tex = valid_cube();
    bad_tex.materials[0].base_image = Some(TextureRef { image: 0, sampler: Sampler::default() });
    assert_import_err(Assets3D::default().add_model(bad_tex), "image ref out of range");

    let mut clamp_mat = valid_cube();
    clamp_mat.materials[0].base_color = [2.0, -0.5, 0.5, 1.0];
    clamp_mat.materials[0].normal_scale = 3.0;
    let mut assets = Assets3D::default();
    let ch = assets.add_model(clamp_mat).unwrap();
    let snap = assets.snapshot();
    let mat = &snap.model(ch.id, 1).unwrap().model.materials[0];
    assert_eq!(mat.base_color, [1.0, 0.0, 0.5, 1.0]);
    assert_eq!(mat.normal_scale, 1.0, "normal_scale resets when no normal image");

    let mut nan_color = valid_cube();
    nan_color.materials[0].base_color[0] = f32::NAN;
    assert_import_err(Assets3D::default().add_model(nan_color), "NaN base_color");

    let mut nan_scale = valid_cube();
    nan_scale.materials[0].normal_scale = f32::INFINITY;
    assert_import_err(Assets3D::default().add_model(nan_scale), "Inf normal_scale");

    let mut neg_cutoff = valid_cube();
    neg_cutoff.materials[0].alpha_cutoff = Some(-0.1);
    assert_import_err(Assets3D::default().add_model(neg_cutoff), "negative alpha_cutoff");

    // Image limits.
    let mut big_img = valid_cube();
    big_img.images.push(Arc::new(Image::solid(4, 4, [255, 0, 0, 255])));
    let mut assets = Assets3D::default();
    assets.set_limits(ImportLimits { image_dimension: 2, ..ImportLimits::untrusted() });
    assert!(matches!(
        assets.add_model(big_img),
        Err(AssetError::Import { error, .. }) if matches!(error.kind, ImportErrorKind::Limit { what: "image dimension", .. })
    ));

    // Geometry count limits & model_bytes limit.
    let mut assets = Assets3D::default();
    assets.set_limits(ImportLimits { vertices: 10, ..ImportLimits::untrusted() });
    assert!(matches!(
        assets.add_model(valid_cube()),
        Err(AssetError::Import { error, .. }) if matches!(error.kind, ImportErrorKind::Limit { what: "vertices", .. })
    ));

    let mut assets = Assets3D::default();
    assets.set_limits(ImportLimits { model_bytes: 64, ..ImportLimits::untrusted() });
    assert!(matches!(
        assets.add_model(valid_cube()),
        Err(AssetError::Import { error, .. }) if matches!(error.kind, ImportErrorKind::Limit { what: "model bytes", .. })
    ));

    // Rig checks: missing skin weights, bad joint index, duplicate joints, unsorted skinned_nodes, bad key times.
    let mut bad_rig = valid_cube();
    bad_rig.rig.skins.push(Skin { joints: vec![0, 0], inverse_bind: vec![Mat4::IDENTITY.to_cols_array_2d(); 2] });
    bad_rig.rig.skinned_nodes.push((0, 0));
    assert_import_err(Assets3D::default().add_model(bad_rig), "duplicate joint");

    let mut missing_skin_verts = valid_cube();
    missing_skin_verts.rig.skins.push(Skin { joints: vec![0], inverse_bind: vec![Mat4::IDENTITY.to_cols_array_2d()] });
    missing_skin_verts.rig.skinned_nodes.push((0, 0));
    assert_import_err(Assets3D::default().add_model(missing_skin_verts), "missing skin vertices");

    let mut bad_joint = valid_cube();
    bad_joint.rig.skins.push(Skin { joints: vec![0], inverse_bind: vec![Mat4::IDENTITY.to_cols_array_2d()] });
    bad_joint.rig.skinned_nodes.push((0, 0));
    bad_joint.geometries[0].skin = vec![SkinVertex { joints: [1, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }; 24];
    assert_import_err(Assets3D::default().add_model(bad_joint), "joint out of range");

    let mut bad_times = valid_cube();
    bad_times.rig.targets.push(Target { node: 0, rest: Trs::default() });
    bad_times.rig.clips.push(channel_clip(vec![1.0, 0.5], vec![[0.0; 3]; 2]));
    assert_import_err(Assets3D::default().add_model(bad_times), "non-increasing key times");

    let mut bad_counts = valid_cube();
    bad_counts.rig.targets.push(Target { node: 0, rest: Trs::default() });
    bad_counts.rig.clips.push(channel_clip(vec![0.0, 1.0], vec![[0.0; 3]; 1]));
    assert_import_err(Assets3D::default().add_model(bad_counts), "key/value count mismatch");

    // Recomputes stale bounds on valid model.
    let mut stale_bounds = valid_cube();
    stale_bounds.geometries[0].bounds = Sphere { center: [999.0; 3], radius: -5.0 };
    let mut assets = Assets3D::default();
    let bh = assets.add_model(stale_bounds).unwrap();
    let snap = assets.snapshot();
    let g = &snap.model(bh.id, 1).unwrap().model.geometries[0];
    assert_eq!(g.bounds, Sphere::of(&g.vertices));
}

fn channel_clip(times: Vec<f32>, vals: Vec<[f32; 3]>) -> efeengine_render3d::Clip {
    efeengine_render3d::Clip {
        name: "bad".into(),
        duration: 0.0,
        channels: vec![Channel { target: 0, times, interpolation: Interpolation::Linear, values: ChannelValues::Translation(vals) }],
    }
}

#[test]
fn generate_tangents_matches_fixtures_handles_mirroring_and_degenerate_uvs() {
    // 1. Cube: matches fixtures::cube() on all 6 faces with handedness +1.
    let mut cube = fixtures::cube();
    let expected_cube: Vec<[f32; 4]> = cube.vertices.iter().map(|v| v.tangent).collect();
    for v in &mut cube.vertices {
        v.tangent = [0.0; 4];
    }
    generate_tangents(&mut cube.vertices, &cube.indices);
    for (i, (v, exp)) in cube.vertices.iter().zip(&expected_cube).enumerate() {
        let got = Vec3::from_slice(&v.tangent);
        let want = Vec3::from_slice(exp);
        assert!(got.abs_diff_eq(want, 1e-5), "cube vertex {i}: got {got:?}, want {want:?}");
        assert_eq!(v.tangent[3], exp[3], "cube vertex {i} handedness");
    }

    // 2. Sphere: finite unit orthogonal everywhere; matches fixture away from degenerate poles.
    let mut sphere = fixtures::sphere(16, 8);
    let expected_sphere: Vec<[f32; 4]> = sphere.vertices.iter().map(|v| v.tangent).collect();
    for v in &mut sphere.vertices {
        v.tangent = [0.0; 4];
    }
    generate_tangents(&mut sphere.vertices, &sphere.indices);
    for (i, v) in sphere.vertices.iter().enumerate() {
        let t = Vec3::from_slice(&v.tangent);
        let n = Vec3::from_array(v.normal);
        assert!(t.is_finite() && (t.length() - 1.0).abs() < 1e-4, "sphere {i}: {v:?}");
        assert!(t.dot(n).abs() < 1e-4, "sphere {i}: {v:?}");
        assert!(v.tangent[3] == 1.0 || v.tangent[3] == -1.0, "sphere {i}: {v:?}");
    }
    for row in 1..8 {
        for col in 0..=16 {
            let i = (row * 17 + col) as usize;
            let got = Vec3::from_slice(&sphere.vertices[i].tangent);
            let want = Vec3::from_slice(&expected_sphere[i]);
            // Seam columns and rings adjacent to the poles have asymmetric triangle fans; interior
            // vertices have full symmetric fans and match the analytic tangent tightly.
            let interior = (2..7).contains(&row) && (1..16).contains(&col);
            let tol = if interior { 0.05 } else { 0.25 };
            assert!(got.abs_diff_eq(want, tol), "sphere ({row},{col}): got {got:?}, want {want:?}");
            assert_eq!(sphere.vertices[i].tangent[3], 1.0, "sphere ({row},{col}) handedness");
        }
    }

    // 3. Mirrored U (u runs right-to-left) gives tangent = -X, w = -1 so cross(n, t) * w = +Y (image up).
    let mut mirrored = single_quad([[1.0, 1.0], [0.0, 1.0], [0.0, 0.0], [1.0, 0.0]], [[0.0; 4]; 4]);
    generate_tangents(&mut mirrored.vertices, &mirrored.indices);
    for v in &mirrored.vertices {
        let t = Vec3::from_slice(&v.tangent);
        let n = Vec3::from_array(v.normal);
        assert!(t.abs_diff_eq(Vec3::NEG_X, 1e-5), "{v:?}");
        assert_eq!(v.tangent[3], -1.0, "{v:?}");
        assert!(n.cross(t) * v.tangent[3] == Vec3::Y || (n.cross(t) * v.tangent[3]).abs_diff_eq(Vec3::Y, 1e-5));
    }

    // 4. Flipped V (v = 0 at bottom, v = 1 at top) gives tangent = +X, w = -1 so cross(n, t) * w = -Y (-V).
    let mut flipped_v = single_quad([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], [[0.0; 4]; 4]);
    generate_tangents(&mut flipped_v.vertices, &flipped_v.indices);
    for v in &flipped_v.vertices {
        let t = Vec3::from_slice(&v.tangent);
        assert!(t.abs_diff_eq(Vec3::X, 1e-5), "{v:?}");
        assert_eq!(v.tangent[3], -1.0, "{v:?}");
    }

    // 5. Degenerate UVs (identical, collinear, NaN) never produce NaN and stay unit & orthogonal.
    for uvs in
        [[[0.5, 0.5]; 4], [[0.0, 0.0], [0.1, 0.1], [0.3, 0.3], [0.7, 0.7]], [[f32::NAN, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, f32::INFINITY]]]
    {
        let mut deg = single_quad(uvs, [[0.0; 4]; 4]);
        generate_tangents(&mut deg.vertices, &deg.indices);
        for v in &deg.vertices {
            let t = Vec3::from_slice(&v.tangent);
            let n = Vec3::from_array(v.normal);
            assert!(t.is_finite() && (t.length() - 1.0).abs() < 1e-5, "{v:?}");
            assert!(t.dot(n).abs() < 1e-5, "{v:?}");
            assert!(v.tangent[3] == 1.0 || v.tangent[3] == -1.0, "{v:?}");
        }
    }
}

#[test]
fn add_model_generates_tangents_only_when_needed_and_never_replaces_explicit() {
    let img = Arc::new(Image::solid(2, 2, [128, 128, 255, 255]));
    let mut assets = Assets3D::default();

    // Normal-mapped quad with no tangents: tangents generated, normal map kept, no MissingTangents.
    let quad = single_quad([[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]], [[0.0; 4]; 4]);
    let h = assets.add_model(model_of(quad.clone(), normal_material(), vec![img.clone()])).unwrap();
    assert!(!assets.warnings(h).iter().any(|w| w.kind == ImportWarningKind::MissingTangents));
    let snap = assets.snapshot();
    let m = &snap.model(h.id, 1).unwrap().model;
    assert!(m.materials[0].normal_image.is_some());
    assert_eq!(m.materials[0].normal_scale, 0.75);
    for v in &m.geometries[0].vertices {
        assert!(Vec3::from_slice(&v.tangent).abs_diff_eq(Vec3::X, 1e-5), "{v:?}");
        assert_eq!(v.tangent[3], 1.0);
    }

    // Explicit tangents are never replaced.
    let custom = [0.0, 1.0, 0.0, -1.0];
    let explicit_quad = single_quad([[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]], [custom; 4]);
    let eh = assets.add_model(model_of(explicit_quad, normal_material(), vec![img.clone()])).unwrap();
    for v in &assets.snapshot().model(eh.id, 1).unwrap().model.geometries[0].vertices {
        assert_eq!(v.tangent, custom);
    }

    // Without a normal map, zero tangents stay zero.
    let ph = assets.add_model(model_of(quad.clone(), MaterialAsset { metallic: 0.0, ..MaterialAsset::default() }, Vec::new())).unwrap();
    for v in &assets.snapshot().model(ph.id, 1).unwrap().model.geometries[0].vertices {
        assert_eq!(v.tangent, [0.0; 4]);
    }

    // Shared normal-mapped material: good quad keeps the map; all-degenerate quad gets fallback
    // tangents (no NaN), warns MissingTangents, and receives a copy without the normal map.
    let bad_uv = single_quad([[0.25, 0.25]; 4], [[0.0; 4]; 4]);
    let shared = ModelAsset {
        geometries: vec![quad, bad_uv],
        nodes: vec![
            ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() },
            ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() },
        ],
        node_names: Vec::new(),
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }, ModelPart { node: 1, geometry: 1, material: 0 }],
        materials: vec![normal_material()],
        images: vec![img],
        rig: Rig::default(),
    };
    let sh = assets.add_model(shared).unwrap();
    assert!(assets.warnings(sh).iter().any(|w| w.kind == ImportWarningKind::MissingTangents));
    let snap = assets.snapshot();
    let sm = &snap.model(sh.id, 1).unwrap().model;
    assert_eq!(sm.materials.len(), 2);
    assert!(sm.materials[sm.parts[0].material as usize].normal_image.is_some());
    assert!(sm.materials[sm.parts[1].material as usize].normal_image.is_none());
    assert_eq!(sm.materials[sm.parts[1].material as usize].normal_scale, 1.0);
    for v in &sm.geometries[1].vertices {
        let t = Vec3::from_slice(&v.tangent);
        assert!(t.is_finite() && (t.length() - 1.0).abs() < 1e-5);
    }
}

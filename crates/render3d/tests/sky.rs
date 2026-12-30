//! Cube maps on the CPU: the image layouts, their mean colour and the asset store.

use efeengine_core::render::Image;
use efeengine_render3d::contract::Cubemap;
use efeengine_render3d::{AssetError, Assets3D, ImportLimits};

const SIDE: u32 = 4;

/// A face of one colour with a marked first texel.
fn face(i: u8) -> Image {
    let mut rgba: Vec<u8> = (0..SIDE * SIDE).flat_map(|_| [i * 40, 10, 20, 255]).collect();
    rgba[..3].copy_from_slice(&[255, 255, i]);
    Image::new(SIDE, SIDE, rgba).unwrap()
}

/// The faces pasted into a grid at `cells`.
fn sheet(columns: u32, rows: u32, cells: [(u32, u32); 6]) -> Image {
    let (w, h) = (columns * SIDE, rows * SIDE);
    let mut rgba = vec![0; (w * h * 4) as usize];
    for (i, (column, row)) in cells.into_iter().enumerate() {
        let face = face(i as u8);
        for y in 0..SIDE {
            let to = (((row * SIDE + y) * w + column * SIDE) * 4) as usize;
            let from = (y * SIDE * 4) as usize;
            rgba[to..to + (SIDE * 4) as usize].copy_from_slice(&face.rgba8()[from..from + (SIDE * 4) as usize]);
        }
    }
    Image::new(w, h, rgba).unwrap()
}

#[test]
fn crosses_and_strips_are_cut_into_the_six_faces() {
    let faces = Cubemap::from_faces(std::array::from_fn(|i| face(i as u8))).unwrap();
    // +X right of the front (-Z), -X left of it, +Z right of +X
    let cross = sheet(4, 3, [(2, 1), (0, 1), (1, 0), (1, 2), (3, 1), (1, 1)]);
    let across = sheet(6, 1, [0, 1, 2, 3, 4, 5].map(|i| (i, 0)));
    let down = sheet(1, 6, [0, 1, 2, 3, 4, 5].map(|i| (0, i)));
    for image in [cross, across, down] {
        assert_eq!(Cubemap::from_image(&image), Ok(faces.clone()), "{:?}", image.size());
    }
    for (w, h) in [(4, 4), (8, 6 * 8 + 1), (5, 30 + 1), (2, 1)] {
        let image = Image::new(w, h, vec![0; (w * h * 4) as usize]).unwrap();
        assert!(Cubemap::from_image(&image).is_err(), "{w}x{h}");
    }
    let mut unequal: [Image; 6] = std::array::from_fn(|i| face(i as u8));
    unequal[3] = Image::new(2, 2, vec![0; 16]).unwrap();
    assert!(Cubemap::from_faces(unequal).is_err());
}

#[test]
fn the_mean_colour_is_linear() {
    let grey = || Image::new(8, 8, vec![188; 8 * 8 * 4]).unwrap();
    let average = Cubemap::from_faces(std::array::from_fn(|_| grey())).unwrap().average();
    // 188 is linear 0.5
    assert!(average.iter().all(|c| (c - 0.5029).abs() < 1e-3), "{average:?}");
}

#[test]
fn the_store_publishes_budgets_and_removes_cube_maps() {
    let mut assets = Assets3D::default();
    let cube = || Cubemap::from_faces(std::array::from_fn(|i| face(i as u8))).unwrap();
    let handle = assets.add_cubemap(cube()).unwrap();
    assert_ne!(handle.id, 0);
    assert_eq!(assets.used_bytes(), 6 * 64);
    assert_eq!(assets.snapshot().cubemaps[&handle.id].cubemap, cube());

    assets.set_budget(6 * 64);
    assert!(matches!(assets.add_cubemap(cube()), Err(AssetError::Budget { .. })));
    assert!(assets.remove_cubemap(handle));
    assert!(!assets.remove_cubemap(handle));
    assert_eq!((assets.used_bytes(), assets.snapshot().cubemaps.len()), (0, 0));

    assets.set_limits(ImportLimits { image_dimension: 2, ..ImportLimits::untrusted() });
    assert!(matches!(assets.add_cubemap(cube()), Err(AssetError::InvalidCubemap(_))));
}

fn srgb_byte(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let e = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (e * 255.0).round() as u8
}

#[test]
fn from_equirectangular_maps_poles_and_cardinal_directions() {
    let (w, h) = (64u32, 32u32);
    let colors = [
        [255, 0, 0, 255],   // +X
        [0, 255, 255, 255], // -X
        [0, 255, 0, 255],   // +Y
        [255, 0, 255, 255], // -Y
        [0, 0, 255, 255],   // +Z
        [255, 255, 0, 255], // -Z
    ];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let theta = (y as f32 + 0.5) / h as f32 * std::f32::consts::PI;
        let dy = theta.cos();
        let ring = theta.sin();
        for x in 0..w {
            let phi = ((x as f32 + 0.5) / w as f32 - 0.5) * std::f32::consts::TAU;
            let dx = phi.cos() * ring;
            let dz = phi.sin() * ring;
            let (ax, ay, az) = (dx.abs(), dy.abs(), dz.abs());
            let idx = if ax >= ay && ax >= az {
                usize::from(dx < 0.0)
            } else if ay >= az {
                2 + usize::from(dy < 0.0)
            } else {
                4 + usize::from(dz < 0.0)
            };
            rgba.extend_from_slice(&colors[idx]);
        }
    }
    let eq = Image::new(w, h, rgba).unwrap();
    let cube = Cubemap::from_equirectangular(&eq, 16).unwrap();
    assert_eq!(cube.size(), 16);
    for (face_idx, want) in colors.iter().enumerate() {
        let face = cube.faces()[face_idx].rgba8();
        let p = (8 * 16 + 8) * 4;
        assert_eq!(&face[p..p + 4], want, "face {face_idx}");
    }
    // Non-2:1 and out-of-range face sizes are rejected.
    for (iw, ih) in [(8, 8), (12, 4), (4, 8)] {
        let img = Image::new(iw, ih, vec![0; (iw * ih * 4) as usize]).unwrap();
        assert!(Cubemap::from_equirectangular(&img, 4).is_err(), "{iw}x{ih}");
    }
    assert!(Cubemap::from_equirectangular(&eq, 0).is_err());
    assert!(Cubemap::from_equirectangular(&eq, 4097).is_err());
}

#[test]
fn from_equirectangular_blends_linearly_across_the_wrap_seam() {
    let (w, h) = (8u32, 4u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let p = (y * w as usize + x) * 4;
            let v = if x == 0 { 255 } else { 0 };
            rgba[p..p + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    let eq = Image::new(w, h, rgba).unwrap();
    let cube = Cubemap::from_equirectangular(&eq, 4).unwrap();
    // Face 1 (-X) looks straight along the horizontal wrap seam (eq_u = 0.0 / 1.0).
    let face = cube.faces()[1].rgba8();
    let px = face[20];
    // For face -X at (x=1, y=1) of 4x4, u=-0.25, d=(-1, 0.25, 0.25), eq_u≈0.9610, fx≈7.188
    // between column 7 (0) and column 0 (255). Linear 0.188 encodes to ~120 (gamma would be ~48).
    let d_x = -1.0f32;
    let d_z = 0.25f32;
    let eq_u = (d_z.atan2(d_x) / std::f32::consts::TAU + 0.5).rem_euclid(1.0);
    let tx = (eq_u * w as f32 - 0.5) - (eq_u * w as f32 - 0.5).floor();
    let want = srgb_byte(tx);
    assert!(
        px.abs_diff(want) <= 2,
        "seam pixel should blend in linear space: got {px}, want {want} (gamma would be {})",
        (tx * 255.0).round()
    );
}

#[cfg(feature = "pbr")]
#[test]
fn brdf_lut_bounds_energy_and_timing() {
    use efeengine_render3d::contract::BRDF_LUT_SIZE;
    use efeengine_render3d::prepare::ibl::generate_brdf_lut;

    let start = std::time::Instant::now();
    let lut = generate_brdf_lut(BRDF_LUT_SIZE);
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    println!("measured generate_brdf_lut({BRDF_LUT_SIZE}): {elapsed_ms:.3} ms");

    assert_eq!(lut.len(), (BRDF_LUT_SIZE * BRDF_LUT_SIZE * 4) as usize);
    for (i, px) in lut.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(px[2], 0, "blue channel {i}");
        assert_eq!(px[3], 255, "alpha channel {i}");
        let sum = u16::from(px[0]) + u16::from(px[1]);
        // Allow 1 byte of rounding tolerance on `scale + bias <= 1.0`.
        assert!(sum <= 256, "energy bound violated at texel {i}: scale={} bias={}", px[0], px[1]);
    }
    let at = |x: usize, y: usize| {
        let p = (y * BRDF_LUT_SIZE as usize + x) * 4;
        (f32::from(lut[p]) / 255.0, f32::from(lut[p + 1]) / 255.0)
    };
    let (head_on_scale, head_on_bias) = at(63, 2);
    assert!(head_on_scale > 0.9 && head_on_bias < 0.05, "head-on smooth: ({head_on_scale}, {head_on_bias})");
    let (grazing_scale, grazing_bias) = at(2, 4);
    assert!(grazing_bias > head_on_bias && grazing_scale < head_on_scale, "grazing Fresnel: ({grazing_scale}, {grazing_bias})");
}

#[cfg(feature = "pbr")]
#[test]
fn prefilter_sh_and_mips_match_analytic_reference() {
    use efeengine_render3d::contract::ENV_PREFILTER_BYTES;
    use efeengine_render3d::prepare::ibl::{eval_sh, prefilter_cubemap};

    let white = Cubemap::from_faces(std::array::from_fn(|_| Image::solid(8, 8, [255, 255, 255, 255]))).unwrap();
    let built = prefilter_cubemap(&white);
    assert_eq!(built.data.len() as u64, ENV_PREFILTER_BYTES);
    assert!(built.data.iter().all(|&b| b == 255), "uniform white stays white across all mips");
    for n in [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]] {
        let e = eval_sh(&built.sh, n);
        assert!(e.iter().all(|c| (c - 1.0).abs() < 1e-2), "white SH at {n:?}: {e:?}");
    }

    // Linear gradient sky `L(d) = 0.5 + 0.5 * d.y`: exact diffuse / PI = 0.5 + d.y / 3.0.
    let grad = |size: u32| {
        let faces: [[[f32; 3]; 3]; 6] = [
            [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
            [[-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
            [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]],
            [[0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        ];
        Cubemap::from_faces(std::array::from_fn(|f| {
            let [fwd, right, up] = faces[f];
            let mut rgba = Vec::with_capacity((size * size * 4) as usize);
            for y in 0..size {
                let v = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                for x in 0..size {
                    let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                    let d = [fwd[0] + right[0] * u - up[0] * v, fwd[1] + right[1] * u - up[1] * v, fwd[2] + right[2] * u - up[2] * v];
                    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    let b = srgb_byte(0.5 + 0.5 * (d[1] / len));
                    rgba.extend_from_slice(&[b, b, b, 255]);
                }
            }
            Image::new(size, size, rgba).unwrap()
        }))
        .unwrap()
    };
    let g64 = grad(64);
    let start = std::time::Instant::now();
    let built_grad = prefilter_cubemap(&g64);
    let elapsed_64 = start.elapsed().as_secs_f64() * 1000.0;
    println!("measured prefilter_cubemap(64): {elapsed_64:.3} ms");

    for (n, want) in [([0.0, 1.0, 0.0], 5.0 / 6.0), ([0.0, -1.0, 0.0], 1.0 / 6.0), ([1.0, 0.0, 0.0], 0.5)] {
        let got = eval_sh(&built_grad.sh, n);
        assert!(got.iter().all(|c| (c - want).abs() < 2e-2), "gradient SH at {n:?}: got {got:?}, want {want}");
    }

    let g256 = grad(256);
    let start = std::time::Instant::now();
    let _ = prefilter_cubemap(&g256);
    let elapsed_256 = start.elapsed().as_secs_f64() * 1000.0;
    println!("measured prefilter_cubemap(256): {elapsed_256:.3} ms");

    // Layer order check on mip 0: world -Z (face 5) lands at GPU layer 4, world +Z (face 4) at GPU layer 5.
    let face_colors = [[255, 0, 0, 255], [0, 255, 255, 255], [0, 255, 0, 255], [255, 0, 255, 255], [0, 0, 255, 255], [255, 255, 0, 255]];
    let colored = Cubemap::from_faces(std::array::from_fn(|i| Image::solid(4, 4, face_colors[i]))).unwrap();
    let built_c = prefilter_cubemap(&colored);
    let layer_bytes = (ENV_PREFILTER_BYTES / 6) as usize;
    for (gpu_layer, &engine_face) in [0usize, 1, 2, 3, 5, 4].iter().enumerate() {
        let p = gpu_layer * layer_bytes + (32 * 64 + 32) * 4;
        assert_eq!(&built_c.data[p..p + 4], &face_colors[engine_face], "gpu layer {gpu_layer} -> face {engine_face}");
    }
}

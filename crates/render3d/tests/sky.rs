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

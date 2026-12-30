//! The asset store: handles, revisions, budgets and requests.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use efeengine_core::prelude::MeshHandle;
use efeengine_platform::fs::{AssetStore, ByteStream, Entry, Key, MemoryAssets};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result};
use efeengine_render3d::contract::{GeometryKey, ImportErrorKind, MaterialKey};
use efeengine_render3d::{AssetError, AssetState, Assets3D, ImportLimits, MaterialAsset, MaterialHandle, fixtures};

/// What a stream gives next: data, "not yet", or a failure.
#[derive(Clone)]
enum Step {
    Chunk(Vec<u8>),
    Wait,
    Fail,
}

#[derive(Default)]
struct Script {
    files: Mutex<std::collections::BTreeMap<String, VecDeque<Step>>>,
    opened: AtomicUsize,
    cancelled: Arc<AtomicUsize>,
}

struct Stream {
    steps: VecDeque<Step>,
    cancelled: Arc<AtomicUsize>,
}

impl ByteStream for Stream {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        match self.steps.pop_front() {
            Some(Step::Chunk(c)) => Ok(Some(c.into())),
            Some(Step::Wait) => Err(Error::new(ErrorKind::WouldBlock, "test", "not yet")),
            Some(Step::Fail) => Err(Error::new(ErrorKind::Io, "test", "broken")),
            None => Ok(None),
        }
    }
    fn cancel(&mut self) {
        self.cancelled.fetch_add(1, Ordering::SeqCst);
    }
}

impl AssetStore for Script {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        Err(Error::new(ErrorKind::Unsupported, "test", key.as_str()))
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        Err(Error::new(ErrorKind::Unsupported, "test", key.as_str()))
    }
    fn list(&self, _: Option<&Key>) -> Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        Err(Error::new(ErrorKind::Unsupported, "test", key.as_str()))
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        let steps = self.files.lock().unwrap().get(key.as_str()).cloned();
        let steps = steps.ok_or_else(|| Error::new(ErrorKind::NotFound, "test", key.as_str()))?;
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Stream { steps, cancelled: self.cancelled.clone() }))
    }
}

fn store(files: &[(&str, Vec<Step>)]) -> Arc<Script> {
    let script = Script::default();
    script.files.lock().unwrap().extend(files.iter().map(|(k, s)| ((*k).to_owned(), s.clone().into())));
    Arc::new(script)
}

fn chunked(bytes: &[u8]) -> Vec<Step> {
    bytes.chunks(500).flat_map(|c| [Step::Wait, Step::Chunk(c.to_vec())]).collect()
}

fn key(k: &str) -> Key {
    Key::parse(k).unwrap()
}

/// Update until the model is no longer loading.
fn finish(assets: &mut Assets3D, handle: MeshHandle) {
    for _ in 0..100_000 {
        if !matches!(assets.state(handle), Some(AssetState::Loading)) {
            return;
        }
        assets.update();
        std::thread::yield_now();
    }
    panic!("never finished");
}

fn drain(assets: &mut Assets3D) {
    for _ in 0..100_000 {
        if assets.pending_requests() == 0 {
            return;
        }
        assets.update();
        std::thread::yield_now();
    }
    panic!("never drained");
}

fn revision(assets: &Assets3D, handle: MeshHandle) -> u64 {
    match assets.state(handle) {
        Some(AssetState::Ready { revision }) => *revision,
        other => panic!("{other:?}"),
    }
}

#[test]
fn add_replace_remove() {
    let glb = fixtures::test_glb();
    let mut assets = Assets3D::default();
    assert_eq!(assets.limits(), &ImportLimits::trusted());
    let empty = assets.snapshot();
    let a = assets.add_glb(&glb).unwrap();
    let b = assets.add_glb(&glb).unwrap();
    assert!(a.id != 0 && b.id != 0 && a.id != b.id);
    let snapshot = assets.snapshot();
    assert!(Arc::ptr_eq(&snapshot, &assets.snapshot()), "unchanged");
    assert!(empty.models.is_empty());
    assert_eq!(snapshot.model(a.id, 1).unwrap().model, fixtures::test_model());
    assert!(snapshot.geometry(GeometryKey { model: a.id, revision: 1, geometry: 1 }).is_some());
    assert!(snapshot.material(MaterialKey { owner: a.id, revision: 1, material: 1, standalone: false }).is_some());

    assets.replace_glb(a, &common::triangle().bytes()).unwrap();
    assert_eq!(revision(&assets, a), 2);
    assert!(!assets.warnings(a).is_empty() && assets.warnings(b).is_empty());
    assert!(assets.snapshot().model(a.id, 1).is_none());
    assert_eq!(assets.snapshot().model(a.id, 2).unwrap().model.parts.len(), 1);
    // a frame still holding the old snapshot keeps the old version
    assert_eq!(snapshot.model(a.id, 1).unwrap().model, fixtures::test_model());

    assert!(assets.remove(a));
    assert!(!assets.remove(a));
    assert!(assets.state(a).is_none() && !assets.snapshot().models.contains_key(&a.id));
    assert!(matches!(assets.replace_glb(a, &glb), Err(AssetError::UnknownHandle(id)) if id == a.id));
    let c = assets.add_glb(&glb).unwrap();
    assert!(c.id > b.id, "ids are not used again");
}

#[test]
fn a_failed_replacement_keeps_the_working_revision() {
    let mut assets = Assets3D::default();
    let a = assets.add_glb(&fixtures::test_glb()).unwrap();
    let snapshot = assets.snapshot();
    let used = assets.used_bytes();
    assert!(matches!(assets.replace_glb(a, b"nonsense"), Err(AssetError::Import { key: None, .. })));
    assert_eq!(revision(&assets, a), 1);
    assert!(Arc::ptr_eq(&snapshot, &assets.snapshot()));
    assert_eq!(assets.used_bytes(), used);
    assert!(matches!(assets.last_error(a).map(Arc::as_ref), Some(AssetError::Import { .. })));
    assets.replace_glb(a, &fixtures::test_glb()).unwrap();
    assert!(assets.last_error(a).is_none());
    assert_eq!(revision(&assets, a), 2);
    // and a failed add leaves nothing behind
    assert!(assets.add_glb(b"nonsense").is_err());
    assert_eq!(assets.snapshot().models.len(), 1);
}

#[test]
fn the_budget_covers_everything_published() {
    let glb = fixtures::test_glb();
    let mut assets = Assets3D::default();
    let a = assets.add_glb(&glb).unwrap();
    let one = assets.used_bytes();
    assert!(one > 256, "vertices and the image are counted: {one}");
    assets.set_budget(one + one / 2);
    assert_eq!(assets.budget(), one + one / 2);
    assert!(matches!(assets.add_glb(&glb), Err(AssetError::Budget { needed, .. }) if needed == 2 * one));
    // replacing counts the old revision as gone
    assets.replace_glb(a, &glb).unwrap();
    assert_eq!(assets.used_bytes(), one);
    assets.set_budget(one - 1);
    assets.replace_glb(a, &common::triangle().bytes()).unwrap();
    assert!(matches!(assets.replace_glb(a, &glb), Err(AssetError::Budget { .. })));
    assert!(matches!(assets.last_error(a).map(Arc::as_ref), Some(AssetError::Budget { .. })));
    assert_eq!(revision(&assets, a), 3);

    let handle = assets.request_glb(store(&[("m.glb", chunked(&glb))]), key("m.glb")).unwrap();
    finish(&mut assets, handle);
    assert!(matches!(assets.state(handle), Some(AssetState::Failed(e)) if matches!(**e, AssetError::Budget { .. })));
    assert!(assets.remove(a));
    assert_eq!(assets.used_bytes(), 0);
}

#[test]
fn standalone_materials() {
    let mut assets = Assets3D::default();
    let red = MaterialAsset { base_color: [1.0, 0.0, 0.0, 1.0], ..MaterialAsset::default() };
    let handle = assets.add_material(red.clone()).unwrap();
    assert_ne!(handle.id, 0);
    let snapshot = assets.snapshot();
    let key = MaterialKey { owner: handle.id, revision: 1, material: 0, standalone: true };
    assert_eq!(snapshot.material(key), Some(&red));
    let image = fixtures::test_model().materials[0].base_image;
    for bad in [
        MaterialAsset { base_image: image, ..red.clone() },
        MaterialAsset { roughness: f32::NAN, ..red.clone() },
        MaterialAsset { metallic: 2.0, ..red.clone() },
        MaterialAsset { alpha_cutoff: Some(-1.0), ..red.clone() },
    ] {
        assert!(matches!(assets.add_material(bad), Err(AssetError::InvalidMaterial(_))));
    }
    assert!(assets.remove_material(handle));
    assert!(!assets.remove_material(handle));
    assert!(!assets.remove_material(MaterialHandle { id: 77 }));
    assert!(assets.snapshot().materials.is_empty() && assets.used_bytes() == 0);
}

#[test]
fn standalone_materials_with_images_and_add_quad() {
    use efeengine_core::render::Image;
    use efeengine_render3d::contract::{BlendMode, Sampler, TextureRef};

    let mut assets = Assets3D::default();
    let img = Image::new(2, 2, vec![255, 0, 0, 128, 0, 255, 0, 128, 0, 0, 255, 128, 255, 255, 255, 255]).unwrap();
    let mat = MaterialAsset {
        base_image: Some(TextureRef { image: 0, sampler: Sampler::default() }),
        blend: BlendMode::Alpha,
        unlit: true,
        ..MaterialAsset::default()
    };
    let handle = assets.add_material_with_images(mat.clone(), vec![img.clone()]).unwrap();
    let key = MaterialKey { owner: handle.id, revision: 1, material: 0, standalone: true };
    let snap = assets.snapshot();
    assert_eq!(snap.material(key), Some(&mat));
    assert_eq!(snap.material_images(key).map(|i| i.len()), Some(1));
    assert!(assets.used_bytes() >= 16 + size_of::<MaterialAsset>() as u64);

    // Out-of-range image index and oversized image are rejected.
    let bad = MaterialAsset { base_image: Some(TextureRef { image: 1, sampler: Sampler::default() }), ..mat.clone() };
    assert!(matches!(assets.add_material_with_images(bad, vec![img.clone()]), Err(AssetError::InvalidMaterial(_))));
    let mut small = Assets3D::default();
    let mut limits = ImportLimits::trusted();
    limits.image_dimension = 1;
    small.set_limits(limits);
    assert!(matches!(small.add_material_with_images(mat.clone(), vec![img.clone()]), Err(AssetError::InvalidMaterial(_))));

    // Budget enforcement accounts for owned image bytes and removal reclaims them.
    let mut tight = Assets3D::default();
    tight.set_budget(size_of::<MaterialAsset>() as u64 + 8);
    assert!(matches!(tight.add_material_with_images(mat.clone(), vec![img.clone()]), Err(AssetError::Budget { .. })));
    assert!(assets.remove_material(handle));
    assert_eq!(assets.used_bytes(), 0);

    // add_quad produces a valid 1x1 XY quad model facing +Z.
    let quad = assets.add_quad(mat.clone(), vec![img]).unwrap();
    let published = assets.snapshot().models[&quad.id].clone();
    assert_eq!(published.model.geometries[0].vertices.len(), 4);
    assert_eq!(published.model.geometries[0].indices, [0, 1, 2, 0, 2, 3]);
    assert_eq!(published.model.materials[0].blend, BlendMode::Alpha);
}

/// Both decode paths: the platform's workers, and steps on the calling thread.
fn both(test: impl Fn(&mut Assets3D)) {
    for workers in [true, false] {
        let mut assets = Assets3D::default();
        assets.use_workers(workers);
        test(&mut assets);
    }
}

#[test]
fn requests_load_over_updates() {
    let glb = fixtures::test_glb();
    both(|assets| {
        let files = store(&[("m.glb", chunked(&glb))]);
        let handle = assets.request_glb(files.clone(), key("m.glb")).unwrap();
        assert!(matches!(assets.state(handle), Some(AssetState::Loading)));
        assert_eq!(files.opened.load(Ordering::SeqCst), 0, "nothing happens inside the request");
        let empty = assets.snapshot();
        // `WouldBlock` between chunks is waited out, one update at a time
        for _ in 0..glb.len() / 500 {
            assets.update();
            assert!(matches!(assets.state(handle), Some(AssetState::Loading)));
        }
        finish(assets, handle);
        assert_eq!(revision(assets, handle), 1);
        assert!(!Arc::ptr_eq(&empty, &assets.snapshot()));
        assert_eq!(assets.snapshot().model(handle.id, 1).unwrap().model, fixtures::test_model());
        assert_eq!(assets.pending_requests(), 0);
    });
}

#[test]
fn request_failures_show_in_the_state() {
    both(|assets| {
        let files = store(&[("broken.glb", vec![Step::Chunk(vec![1, 2]), Step::Fail]), ("junk.glb", vec![Step::Chunk(vec![0; 64])])]);
        for (name, storage) in [("broken.glb", true), ("missing.glb", true), ("junk.glb", false)] {
            let handle = assets.request_glb(files.clone(), key(name)).unwrap();
            finish(assets, handle);
            let Some(AssetState::Failed(e)) = assets.state(handle) else { panic!("{name}") };
            match &**e {
                AssetError::Storage { key, .. } => assert!(storage && key == name),
                AssetError::Import { key, .. } => assert!(!storage && key.as_deref() == Some(name)),
                e => panic!("{e}"),
            }
            assert!(assets.remove(handle));
        }
        assert!(assets.snapshot().models.is_empty());
    });
}

#[test]
fn a_stream_over_the_limit_is_cancelled() {
    let mut assets = Assets3D::default();
    assets.set_limits(ImportLimits { glb_bytes: 1000, ..ImportLimits::untrusted() });
    // a stream that would not end soon
    let files = store(&[("big.glb", vec![Step::Chunk(vec![0; 400]); 1000])]);
    let handle = assets.request_glb(files.clone(), key("big.glb")).unwrap();
    finish(&mut assets, handle);
    let Some(AssetState::Failed(e)) = assets.state(handle) else { panic!() };
    assert!(matches!(&**e, AssetError::Import { error, .. } if matches!(error.kind, ImportErrorKind::Limit { value: 1200, .. })));
    assert_eq!(files.cancelled.load(Ordering::SeqCst), 1);
}

#[test]
fn one_update_reads_a_bounded_amount() {
    let mut assets = Assets3D::default();
    let files = store(&[("big.glb", vec![Step::Chunk(vec![0; 1 << 20]); 10])]);
    let handle = assets.request_glb(files, key("big.glb")).unwrap();
    // 4 MiB per update: two updates cannot have finished a 10 MiB file
    assets.update();
    assets.update();
    assert!(matches!(assets.state(handle), Some(AssetState::Loading)));
    finish(&mut assets, handle);
    assert!(matches!(assets.state(handle), Some(AssetState::Failed(_))));
}

#[test]
fn only_so_many_imports_at_once() {
    let glb = fixtures::test_glb();
    let waiting = [vec![Step::Wait; 20], chunked(&glb)].concat();
    let files = store(&[("m.glb", waiting)]);
    let mut assets = Assets3D::default();
    let handles: Vec<_> = (0..5).map(|_| assets.request_glb(files.clone(), key("m.glb")).unwrap()).collect();
    for _ in 0..10 {
        assets.update();
    }
    assert_eq!(files.opened.load(Ordering::SeqCst), 2);
    for handle in handles {
        finish(&mut assets, handle);
        assert_eq!(revision(&assets, handle), 1);
    }
    assert_eq!(files.opened.load(Ordering::SeqCst), 5);
}

#[test]
fn removed_and_replaced_requests_are_discarded() {
    let glb = fixtures::test_glb();
    both(|assets| {
        // removed while reading: the stream is cancelled
        let files = store(&[("m.glb", [vec![Step::Wait; 1000], chunked(&glb)].concat())]);
        let handle = assets.request_glb(files.clone(), key("m.glb")).unwrap();
        assets.update();
        assert!(assets.remove(handle));
        assert_eq!((files.cancelled.load(Ordering::SeqCst), assets.pending_requests()), (1, 0));

        // removed at every later point, the decode included: nothing is published
        let files = store(&[("m.glb", vec![Step::Chunk(glb.clone())])]);
        for updates in 0..6 {
            let handle = assets.request_glb(files.clone(), key("m.glb")).unwrap();
            for _ in 0..updates {
                assets.update();
            }
            assets.remove(handle);
            drain(assets);
            assert!(assets.state(handle).is_none() && assets.snapshot().models.is_empty());
            assert_eq!(assets.used_bytes(), 0);
        }

        // replaced while loading: the replacement wins and the request's result never arrives
        let files = store(&[("m.glb", [vec![Step::Wait; 3], vec![Step::Chunk(glb.clone())]].concat())]);
        let handle = assets.request_glb(files.clone(), key("m.glb")).unwrap();
        assets.update();
        assets.update();
        // a bad replacement leaves the request running
        assert!(assets.replace_glb(handle, b"junk").is_err());
        assert!(matches!(assets.state(handle), Some(AssetState::Loading)));
        assets.replace_glb(handle, &common::triangle().bytes()).unwrap();
        drain(assets);
        assert_eq!(revision(assets, handle), 1);
        assert_eq!(assets.snapshot().model(handle.id, 1).unwrap().model.parts.len(), 1);
        assert!(assets.remove(handle));
    });
}

#[test]
fn many_replacements_stay_bounded() {
    let (a, b) = (fixtures::test_glb(), common::triangle().bytes());
    let mut assets = Assets3D::default();
    let handle = assets.add_glb(&a).unwrap();
    let one = assets.used_bytes();
    for i in 0..500 {
        assets.replace_glb(handle, if i % 2 == 0 { &b } else { &a }).unwrap();
        assert!(assets.used_bytes() <= one);
    }
    assert_eq!(revision(&assets, handle), 501);
    assert_eq!(assets.snapshot().models.len(), 1);
}

#[test]
fn works_with_the_platform_memory_store() {
    let files = MemoryAssets::new([(key("m.glb"), Bytes::from(fixtures::test_glb()))]);
    let mut assets = Assets3D::default();
    let handle = assets.request_glb(Arc::new(files), key("m.glb")).unwrap();
    finish(&mut assets, handle);
    assert_eq!(revision(&assets, handle), 1);
}

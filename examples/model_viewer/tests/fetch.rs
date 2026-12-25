//! The committed asset through the game's asset store when it is slow to arrive, decoded on a
//! worker and in steps on the calling thread. The browser half is `web/run.mjs`.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use efeengine_platform::fs::{AssetStore, ByteStream, Entry, Key, mount};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result};
use efeengine_render3d::{AssetState, Assets3D};
use model_viewer::controls::FETCHED;

/// Refuses the first `not_yet` reads of the wrapped stream.
struct Slow(Arc<dyn AssetStore>, Arc<AtomicU32>);

struct SlowStream(Box<dyn ByteStream>, Arc<AtomicU32>);

impl AssetStore for Slow {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        self.0.get_bytes(key)
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        self.0.get_str(key)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        self.0.list(prefix)
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        self.0.fetch(key)
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        Ok(Box::new(SlowStream(self.0.stream(key)?, self.1.clone())))
    }
}

impl ByteStream for SlowStream {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        if self.1.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() {
            return Err(Error::new(ErrorKind::WouldBlock, "test", "on its way"));
        }
        self.0.try_next()
    }
    fn cancel(&mut self) {
        self.0.cancel();
    }
}

#[test]
fn a_slow_asset_arrives_on_a_worker_and_in_steps() {
    let assets_of_the_game = mount("model_viewer", Some(Path::new(env!("CARGO_MANIFEST_DIR")))).unwrap().assets;
    for workers in [true, false] {
        let not_yet = Arc::new(AtomicU32::new(30));
        let mut assets = Assets3D::default();
        assets.use_workers(workers);
        let store = Arc::new(Slow(assets_of_the_game.clone(), not_yet.clone()));
        let model = assets.request_glb(store, Key::parse(FETCHED).unwrap()).unwrap();
        for _ in 0..30 {
            assets.update();
            assert!(matches!(assets.state(model), Some(AssetState::Loading)), "workers {workers}");
        }
        assert_eq!(not_yet.load(Ordering::Relaxed), 0);
        let mut updates = 0;
        while matches!(assets.state(model), Some(AssetState::Loading)) {
            assets.update();
            updates += 1;
            assert!(updates < 10_000, "workers {workers}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(matches!(assets.state(model), Some(AssetState::Ready { revision: 1 })), "{:?}", assets.state(model));
        assert_eq!(assets.snapshot().models[&model.id].model.images[0].size(), (128, 128));
    }
}

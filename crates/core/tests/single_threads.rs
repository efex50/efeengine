//! `Threads::Single` with a real (not headless) engine starts no pool. A test binary of its own:
//! the pool is global to the process.
#![cfg(not(target_family = "wasm"))]

use efeengine_core::prelude::*;
use efeengine_platform::thread::pool;

#[test]
fn single_never_creates_the_pool() {
    for threads in [Threads::Single, Threads::Fixed(1)] {
        let mut cfg = EngineConfig::new("single");
        cfg.offscreen = true;
        cfg.threads = threads;
        let mut engine = Engine::with_config(cfg).expect("offscreen engine");
        assert_eq!(engine.threads(), 1);
        // The logger moves to a pool worker when there is a pool; it must not make one.
        efeengine_core::prelude::global_info("single");
        engine.add_par_system(Stage::Update, Access::new(), |_| {});
        engine.run_frames(3, 1.0 / 60.0);
        assert!(pool::global().is_none(), "{threads:?} created the global pool");
    }
}

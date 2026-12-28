# Background jobs and logging

For per-entity work use [parallel systems](systems.md). For long work (generating a map, decoding) spawn a job on the pool and poll its handle from a system.

```rust,no_run
use std::sync::Mutex;

use efeengine_core::prelude::*;
use efeengine_core::thread::{spawn_global, JobHandle};

// A JobHandle is not Sync, so a resource keeps it in a Mutex.
struct Loading(Mutex<Option<JobHandle<Vec<u32>>>>);

fn start(ctx: &mut Ctx<'_>) {
    match spawn_global(|| (0..1_000_000u32).collect::<Vec<_>>()) {
        Ok(job) => {
            ctx.resources.insert(Loading(Mutex::new(Some(job))));
        }
        Err(e) => global_warn(&format!("no worker threads: {e}")),
    }
}

fn poll(ctx: &mut Ctx<'_>) {
    let Some(loading) = ctx.resources.get_mut::<Loading>() else { return };
    let slot = loading.0.get_mut().expect("lock");
    let Some(map) = slot.as_ref().and_then(|job| job.try_recv()) else { return };
    *slot = None;
    global_info(&format!("map ready: {} tiles", map.len()));
}

fn main() {
    let mut engine = Engine::new("jobs").expect("engine");
    engine.add_system(Stage::Startup, start);
    engine.add_system(Stage::Update, poll);
    engine.game_loop();
}
```

## Jobs

| Call | Does |
|---|---|
| `spawn_global(f)` | `Result<JobHandle<T>>`; `Err` when there are no workers |
| `job.try_recv()` | `Option<T>`, never waits |
| `job.is_finished()` | `bool` |
| `job.join()` | waits; panics if the job panicked |
| `global_pool_size()`, `set_global_pool_size(n)` | worker count |

- Only `Send` data goes into a job. Windows, GPU objects and DOM objects stay on the main thread.
- Never `join` on the web: the browser's main thread must not block. Poll.
- A browser page without cross-origin isolation, and the single-threaded web build, have no workers: keep a fallback that does the work directly.
- Thread count of the schedule: `EngineConfig { threads, .. }`, `engine.set_threads(..)`, or `EFE_THREADS`. Headless with `Auto` is single-threaded.

## Logging

```rust,no_run
use efeengine_core::prelude::*;

fn main() {
    global_info("level loaded");
    global_warn("missing sound");
    global_error("save failed");
    debug_info("only with the cargo feature debug_log");
}
```

| Function | Level |
|---|---|
| `global_info`, `global_warn`, `global_error`, `global_alert` | always |
| `debug_info`, `debug_warn`, `debug_error`, `debug_alert` | only with feature `debug_log` |

- They take `&str`; use `format!`. They work from any thread and on every target (SDL log, browser console).
- To send messages elsewhere, implement the `Logger` trait and call `efeengine_core::log::set_global_logger`.
- Engine and library messages that use the `log` crate are filtered by `RUST_LOG` (default `warn`) and are not set up in a headless engine.
- `println!` is not visible in the browser.

Full signatures: [thread pool](../../reference/rust/core/thread_pool.md), [log](../../reference/rust/core/log.md). More: [threading guide](../../../THREADING.md), [platform](../online/platform.md).

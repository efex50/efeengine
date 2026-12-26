//! A wasm build without atomics: unshared memory, so one thread. No worker is started and nothing of
//! the module is posted to JavaScript; every request for a thread fails with `Unsupported`.

use super::pool::WorkerContext;
use crate::{Error, ErrorKind, Result};

/// The path of the wasm-bindgen module only matters to workers.
pub fn set_wasm_js(_path: &str) {}

pub(super) fn available_to_page() -> bool {
    false
}

pub fn available_parallelism() -> usize {
    1
}

pub fn is_main_thread() -> bool {
    true
}

pub fn yield_now() {
    std::hint::spin_loop()
}

fn unsupported(operation: &'static str) -> Error {
    Error::new(ErrorKind::Unsupported, operation, "this wasm build has no threads")
}

pub(super) struct Workers;

impl Workers {
    pub(super) fn new(_wasm_js: Option<&str>) -> Result<Self> {
        Err(unsupported("thread.pool"))
    }

    pub(super) fn spawn(&mut self, _context: WorkerContext) -> Result<()> {
        Err(unsupported("thread.spawn"))
    }

    pub(super) fn prune(&mut self) {}

    pub(super) fn join(&mut self) {}
}

/// Always `Unsupported`; `f` is dropped unrun.
pub fn spawn_event_worker(_f: Box<dyn FnOnce() + Send>) -> Result<web_sys::Worker> {
    Err(unsupported("thread.event_worker"))
}

/// No effect: there is no worker to close.
pub fn close_current_worker() {}

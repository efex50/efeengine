use std::{thread::JoinHandle, time::Duration};

use super::pool::WorkerContext;
use crate::{Error, Result};

pub fn available_parallelism() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

pub fn is_main_thread() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::is_main_thread();
    #[cfg(not(target_os = "android"))]
    {
        std::thread::current().name() == Some("main")
    }
}

pub fn yield_now() {
    std::thread::yield_now();
}

pub fn sleep(duration: Duration) {
    std::thread::sleep(duration);
}

pub fn spawn_named<T: Send + 'static>(name: &str, job: impl FnOnce() -> T + Send + 'static) -> Result<JoinHandle<T>> {
    if name.contains('\0') {
        return Err(Error::new(crate::ErrorKind::InvalidData, "thread.spawn_named", "name contains NUL"));
    }
    std::thread::Builder::new().name(name.into()).spawn(job).map_err(|e| Error::io("thread.spawn_named", e))
}

#[derive(Default)]
pub(super) struct Workers(Vec<(JoinHandle<()>, std::sync::Arc<std::sync::atomic::AtomicBool>)>);

impl Workers {
    pub(super) fn new(_wasm_js: Option<&str>) -> Result<Self> {
        Ok(Self::default())
    }

    pub(super) fn spawn(&mut self, context: WorkerContext) -> Result<()> {
        let done = context.done.clone();
        let thread = spawn_named("efe-worker", move || context.run())?;
        self.0.push((thread, done));
        Ok(())
    }

    /// Joins the workers that already left their loop.
    pub(super) fn prune(&mut self) {
        let done = |w: &mut (_, std::sync::Arc<std::sync::atomic::AtomicBool>)| w.1.load(std::sync::atomic::Ordering::SeqCst);
        for (thread, _) in self.0.extract_if(.., done) {
            let _ = thread.join();
        }
    }

    pub(super) fn join(&mut self) {
        for (thread, _) in self.0.drain(..) {
            let _ = thread.join();
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

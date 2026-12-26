//! Module Web Workers sharing the wasm memory. Workers are never `terminate()`d: one killed while it
//! holds the allocator or a spinlock deadlocks the whole program. They close themselves.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};

use super::pool::WorkerContext;
use crate::{Error, ErrorKind, Result, sync::lock_nb};

static WASM_JS: Mutex<Option<String>> = Mutex::new(None);

/// Records where the wasm-bindgen JS module is (relative to the page), which workers import.
pub fn set_wasm_js(path: &str) {
    *lock_nb(&WASM_JS) = Some(path.to_owned());
}

fn global_property(object: &str, property: &str) -> Option<JsValue> {
    let object = js_sys::Reflect::get(&js_sys::global(), &object.into()).ok()?;
    js_sys::Reflect::get(&object, &property.into()).ok()
}

pub(super) fn available_to_page() -> bool {
    cross_origin_isolated()
}

fn cross_origin_isolated() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &"crossOriginIsolated".into()).ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// 1 on a page without `SharedArrayBuffer` (not cross-origin isolated): no workers there.
pub fn available_parallelism() -> usize {
    if !cross_origin_isolated() {
        return 1;
    }
    global_property("navigator", "hardwareConcurrency").and_then(|v| v.as_f64()).map_or(1, |n| (n as usize).max(1))
}

pub fn is_main_thread() -> bool {
    js_sys::global().is_instance_of::<web_sys::Window>()
}

/// Workers cannot yield to the scheduler; this is only a spin hint.
pub fn yield_now() {
    std::hint::spin_loop();
}

fn js_error(operation: &'static str, value: JsValue) -> Error {
    Error::new(ErrorKind::Unsupported, operation, format!("{value:?}"))
}

/// A blob URL of `script`, with the absolute URL of the wasm-bindgen module filled in.
fn script_url(script: &str, wasm_js: &str) -> Result<String> {
    const OP: &str = "thread.worker_script";
    let href = global_property("location", "href").and_then(|v| v.as_string());
    let href = href.ok_or_else(|| Error::new(ErrorKind::Unsupported, OP, "no location"))?;
    let module = web_sys::Url::new_with_base(wasm_js, &href).map_err(|e| js_error(OP, e))?.href();
    let source = script.replace("*project_path*", &module);
    let parts = js_sys::Array::of1(&JsValue::from_str(&source));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("application/javascript");
    let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options).map_err(|e| js_error(OP, e))?;
    web_sys::Url::create_object_url_with_blob(&blob).map_err(|e| js_error(OP, e))
}

/// Starts a module worker and hands it `payload`, which the script passes back to a Rust export.
fn start<T>(url: &str, payload: Box<T>) -> Result<web_sys::Worker> {
    const OP: &str = "thread.spawn";
    let options = web_sys::WorkerOptions::new();
    options.set_type(web_sys::WorkerType::Module);
    let worker = web_sys::Worker::new_with_options(url, &options).map_err(|e| js_error(OP, e))?;
    let ptr = Box::into_raw(payload);
    let message = js_sys::Map::new();
    message.set(&"module".into(), &wasm_bindgen::module());
    message.set(&"memory".into(), &wasm_bindgen::memory());
    message.set(&"ptr".into(), &JsValue::from(ptr as usize));
    if let Err(e) = worker.post_message(&message) {
        // SAFETY: `ptr` came from `Box::into_raw` above and the message was not delivered, so
        // nothing else will take ownership of it.
        drop(unsafe { Box::from_raw(ptr) });
        worker.terminate();
        return Err(js_error(OP, e));
    }
    Ok(worker)
}

thread_local! {
    /// Keeps the `Worker` objects of this thread's pools referenced while they run.
    static HANDLES: RefCell<Vec<(web_sys::Worker, Arc<AtomicBool>)>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct Workers {
    url: String,
}

impl Workers {
    pub(super) fn new(wasm_js: Option<&str>) -> Result<Self> {
        let path = wasm_js.map(str::to_owned).or_else(|| lock_nb(&WASM_JS).clone());
        let path = path.ok_or_else(|| Error::new(ErrorKind::NotReady, "thread.pool", "the wasm JS path is not set"))?;
        if !cross_origin_isolated() {
            return Err(Error::new(ErrorKind::Unsupported, "thread.pool", "the page is not cross-origin isolated"));
        }
        Ok(Self { url: script_url(include_str!("worker.js"), &path)? })
    }

    pub(super) fn spawn(&mut self, context: WorkerContext) -> Result<()> {
        if !is_main_thread() {
            return Err(Error::new(ErrorKind::Unsupported, "thread.spawn", "workers are started from the main thread"));
        }
        let done = context.done.clone();
        let worker = start(&self.url, Box::new(context))?;
        HANDLES.with_borrow_mut(|h| h.push((worker, done)));
        Ok(())
    }

    pub(super) fn prune(&mut self) {
        if is_main_thread() {
            HANDLES.with_borrow_mut(|h| h.retain(|(_, done)| !done.load(Ordering::SeqCst)));
        }
    }

    /// The browser main thread cannot wait for workers.
    pub(super) fn join(&mut self) {}
}

#[wasm_bindgen]
pub fn efe_platform_worker_loop(ptr: usize) {
    // SAFETY: `ptr` is the context leaked by `start`, delivered to exactly one worker.
    let context = unsafe { Box::from_raw(ptr as *mut WorkerContext) };
    context.run();
    close_current_worker();
}

type EventJob = Box<dyn FnOnce() + Send>;

/// Starts a worker that runs `f` once and then returns to its event loop, so timers, messages and
/// promises work in it (pool workers block in their job loop instead). Do not `terminate()` it:
/// have it call [`close_current_worker`]. Needs [`set_wasm_js`].
pub fn spawn_event_worker(f: EventJob) -> Result<web_sys::Worker> {
    let path = lock_nb(&WASM_JS).clone();
    let path = path.ok_or_else(|| Error::new(ErrorKind::NotReady, "thread.event_worker", "the wasm JS path is not set"))?;
    let url = script_url(include_str!("worker_event.js"), &path)?;
    start(&url, Box::new(f))
}

#[wasm_bindgen]
pub fn efe_platform_worker_event(ptr: usize) {
    // SAFETY: `ptr` is the `Box<EventJob>` leaked by `start`, delivered to exactly one worker.
    let f = unsafe { Box::from_raw(ptr as *mut EventJob) };
    (*f)();
}

/// Ends the calling worker once it returns to its event loop. No effect on the main thread.
pub fn close_current_worker() {
    if let Some(scope) = js_sys::global().dyn_ref::<web_sys::DedicatedWorkerGlobalScope>() {
        scope.close();
    }
}

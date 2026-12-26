use std::time::Duration;

use wasm_bindgen::prelude::*;

use crate::{Request, Result, web_rt};

#[wasm_bindgen(inline_js = "
export function efeMonotonicMs() { return performance.timeOrigin + performance.now() }
export function efeSetTimeout(f, ms) { setTimeout(f, ms) }
")]
extern "C" {
    fn efeMonotonicMs() -> f64;
    fn efeSetTimeout(f: &js_sys::Function, ms: f64);
}

pub(super) fn monotonic() -> Duration {
    Duration::from_secs_f64((efeMonotonicMs() / 1000.0).max(0.0))
}

pub(super) fn unix_millis() -> Result<u64> {
    Ok(js_sys::Date::now() as u64)
}

pub(super) fn delay(duration: Duration) -> Result<Request<()>> {
    let (done, request) = Request::pending();
    let ms = duration.as_secs_f64() * 1000.0;
    // Timers only fire on a thread with a running event loop: the platform's I/O thread.
    web_rt::run("time.delay", move || {
        let f = Closure::once_into_js(move || done.complete(Ok(())));
        efeSetTimeout(f.unchecked_ref(), ms.min(i32::MAX as f64));
    })?;
    Ok(request)
}

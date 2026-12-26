import {efe_platform_worker_event, initSync} from "*project_path*"

// Runs the Rust entry once and returns, so the event loop keeps serving timers and promises.
self.onmessage = (e) => {
    // Rust may install its own handler for later messages.
    self.onmessage = null
    try {
        initSync({module: e.data.get("module"), memory: e.data.get("memory")})
        efe_platform_worker_event(e.data.get("ptr"))
    } catch (err) {
        console.error("error on event worker", err)
    }
}

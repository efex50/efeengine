import {efe_platform_worker_loop, initSync} from "*project_path*"

self.onmessage = (e) => {
    self.onmessage = null
    initSync({module: e.data.get("module"), memory: e.data.get("memory")})
    try {
        efe_platform_worker_loop(e.data.get("ptr"))
    } catch (err) {
        console.error("error on pool worker", err)
    }
}

import {worker_event_start,initSync} from "*project_path*"

// Event-loop worker: runs the Rust entry once and then RETURNS, so timers, MessagePort messages
// and WebCodecs callbacks keep working. Rust may install its own `onmessage`; later messages
// are ignored here.
let started = false;

self.onmessage = (e) =>{
    if (started) return;
    started = true;
    let module = e.data.get("module");
    let memory = e.data.get("memory");
    let ptr = e.data.get("ptr")
    let id = e.data.get("id")
    try{
        initSync({module,memory})
        worker_event_start(ptr)
    }
    catch(err){
        console.error("error on event worker",id,err);
    }
}

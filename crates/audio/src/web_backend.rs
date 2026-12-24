//! Web output: an `AudioContext` with an `AudioWorklet` (`templates/web/audio-worklet.js`).
//!
//! Two modes, chosen in [`AudioBackend::init`]:
//!
//! - **shared** (page is `crossOriginIsolated`, the wasm memory is a `SharedArrayBuffer` and the
//!   engine knows its wasm JS path): the plugin hands over the [`MixerHost`] ([`MixDrive::External`]),
//!   which runs on an event worker ([`efeengine_core::thread::spawn_event_worker`]) driven by
//!   `setInterval(5 ms)` plus a "kick" `MessagePort` the worklet pings when its ring runs low. The
//!   worklet reads the ring straight from the wasm memory with `Atomics`. The main thread never
//!   waits and never touches the ring or the host after attach.
//! - **post** (fallback: not isolated, no worker, or the worker could not start): the mixer runs
//!   on the main thread from [`AudioBackend::update`] (once per frame), keeping about 100 ms queued
//!   at the worklet, which receives the samples with `postMessage`. Limitation: a hidden tab runs
//!   no frames, so it is silent and its voices freeze.
//!
//! Until the worklet node exists and the context is `running` (browser autoplay lock) the output
//! is "not running": voices advance silently ([`MixerHost::render_discard`]) at real time.
//! Window `focus`/`blur` and `visibilitychange` listeners send `AudioCommand::SetActivity`
//! themselves, because a hidden tab runs no frames for the plugin to notice it.
//!
//! Shutdown never terminates the worker (it stops cooperatively and closes itself) and leaks the
//! [`RingReader`] in shared mode, so the worklet can never read freed memory.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use efeengine_core::{
    ecs::WindowActivity,
    prelude::{global_error, global_info, global_warn},
};
use efeengine_platform::time::Instant;
use js_sys::{Array, Float32Array, Function, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AudioContext, AudioWorkletNode, DedicatedWorkerGlobalScope, EventTarget, MessageChannel, MessageEvent, MessagePort};

use crate::{
    backend::{AudioBackend, AudioBackendCx, AudioError, AudioOutput, ManualMixer, MixDrive, OutputFormat},
    commands::AudioCommand,
    host::{BLOCK_FRAMES, MixerHost},
    ring::{RawRingLayout, RingReader},
};

/// Events that may unlock the autoplay policy.
const UNLOCK_EVENTS: [&str; 5] = ["pointerdown", "pointerup", "touchend", "click", "keydown"];
/// Mixer worker tick period.
const TICK_MS: i32 = 5;
/// Longest stretch of wall-clock time rendered silently in one go (frame hiccups, tab switches).
const MAX_DISCARD_SECS: f64 = 0.25;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Shared,
    Post,
}

/// Flags the main thread writes and the mixer worker reads.
#[derive(Default)]
struct WorkerShared {
    running: AtomicBool,
    stop: AtomicBool,
}

/// What `try_init` posts to the worklet once the node exists.
enum Pending {
    Shared { layout: RawRingLayout, kick: Option<MessagePort>, kick_below: u32 },
    Post { max_queued: u32, low_water: u32 },
}

/// Main-thread driver of the post fallback.
struct Post {
    manual: ManualMixer,
    reader: RingReader,
    scratch: Vec<f32>,
    target_frames: usize,
    /// Frames posted so far (wrapping) and what the worklet last reported.
    posted: u32,
    rep_queued: u32,
    rep_received: u32,
    last: Instant,
    owed: f64,
}

type PortHandler = Closure<dyn FnMut(MessageEvent)>;

/// State shared with the JS callbacks (main thread only; callbacks hold a `Weak`).
struct Ui {
    ctx: AudioContext,
    rate: u32,
    mode: Cell<Mode>,
    node: RefCell<Option<AudioWorkletNode>>,
    pending: RefCell<Option<Pending>>,
    /// The init message was posted: the worklet owns the output now.
    ready: Cell<bool>,
    closed: Cell<bool>,
    running: Cell<bool>,
    worker: RefCell<Option<Arc<WorkerShared>>>,
    commands: RefCell<Option<flume::Sender<AudioCommand>>>,
    activity: Cell<WindowActivity>,
    post: RefCell<Option<Post>>,
    port_handler: RefCell<Option<PortHandler>>,
    /// Shared mode: the host slot (still full if the worker never started) and the ring reader,
    /// which the worklet replaces; both are needed to fall back to post mode on a worker error.
    worker_slot: RefCell<Option<HostSlot>>,
    shared_reader: RefCell<Option<RingReader>>,
    /// `audio-worklet.js` is loaded, so a node can be created.
    module_loaded: Cell<bool>,
}

type HostSlot = Arc<Mutex<Option<MixerHost>>>;

fn set(obj: &Object, key: &str, value: impl Into<JsValue>) {
    let _ = Reflect::set(obj, &JsValue::from_str(key), &value.into());
}

fn get_f64(obj: &JsValue, key: &str) -> f64 {
    Reflect::get(obj, &JsValue::from_str(key)).ok().and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn node_port(node: &AudioWorkletNode) -> Option<MessagePort> {
    Reflect::get(node, &JsValue::from_str("port")).ok()?.dyn_into::<MessagePort>().ok()
}

fn current_activity() -> WindowActivity {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return WindowActivity::Focused };
    if doc.hidden() {
        WindowActivity::Hidden
    } else if doc.has_focus().unwrap_or(true) {
        WindowActivity::Focused
    } else {
        WindowActivity::Unfocused
    }
}

impl Ui {
    fn state(&self) -> String {
        Reflect::get(&self.ctx, &JsValue::from_str("state")).ok().and_then(|v| v.as_string()).unwrap_or_default()
    }

    fn refresh_running(&self) {
        let running = self.ready.get() && !self.closed.get() && self.state() == "running";
        self.running.set(running);
        if let Some(w) = self.worker.borrow().as_ref() {
            w.running.store(running, Ordering::Release);
        }
    }

    fn resume_if_needed(&self) {
        let state = self.state();
        if state == "running" || state == "closed" {
            return;
        }
        if let Ok(p) = self.ctx.resume() {
            wasm_bindgen_futures::spawn_local(async move {
                let _ = JsFuture::from(p).await;
            });
        }
    }

    fn sync_activity(&self) {
        let a = current_activity();
        if a != self.activity.get() {
            self.activity.set(a);
            if let Some(tx) = self.commands.borrow().as_ref() {
                let _ = tx.send(AudioCommand::SetActivity(a));
            }
        }
    }

    /// Posts the init message once both the worklet node and the ring description exist.
    fn try_init(self: &Rc<Self>) {
        if self.ready.get() || self.closed.get() || self.node.borrow().is_none() || self.pending.borrow().is_none() {
            return;
        }
        let node = self.node.borrow().clone().expect("checked above");
        let Some(port) = node_port(&node) else {
            global_error("[efeengine-audio] AudioWorkletNode has no port");
            return;
        };
        let pending = self.pending.borrow_mut().take().expect("checked above");
        let msg = Object::new();
        let result = match pending {
            Pending::Shared { layout, kick, kick_below } => {
                let mem: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
                set(&msg, "type", "shared");
                set(&msg, "buffer", mem.buffer());
                set(&msg, "buf", (layout.buf / 4) as f64);
                set(&msg, "mask", (layout.capacity_samples - 1) as f64);
                set(&msg, "channels", layout.channels as f64);
                set(&msg, "head", (layout.head / 4) as f64);
                set(&msg, "tail", (layout.tail / 4) as f64);
                set(&msg, "underruns", (layout.underruns / 4) as f64);
                set(&msg, "output", (layout.output_frames / 4) as f64);
                set(&msg, "played", (layout.played_frames / 4) as f64);
                set(&msg, "kickBelow", kick_below as f64);
                let transfer = Array::new();
                if let Some(kick) = &kick {
                    set(&msg, "kick", kick.clone());
                    transfer.push(kick);
                }
                let r = port.post_message_with_transferable(&msg, &transfer);
                if r.is_err()
                    && let Some(kick) = &kick
                {
                    kick.close();
                }
                r
            }
            Pending::Post { max_queued, low_water } => {
                set(&msg, "type", "post");
                set(&msg, "maxQueued", max_queued as f64);
                set(&msg, "lowWater", low_water as f64);
                let weak = Rc::downgrade(self);
                let handler = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                    if let Some(ui) = weak.upgrade() {
                        ui.on_worklet_message(&e.data());
                    }
                });
                port.set_onmessage(Some(handler.as_ref().unchecked_ref()));
                *self.port_handler.borrow_mut() = Some(handler);
                port.post_message(&msg)
            }
        };
        if let Err(e) = result {
            global_error(&format!("[efeengine-audio] posting the init message to the worklet failed: {e:?}"));
            return;
        }
        self.ready.set(true);
        self.refresh_running();
    }

    /// Closes a kick port that was never handed to the worklet.
    fn close_pending(&self) {
        if let Some(Pending::Shared { kick: Some(k), .. }) = self.pending.borrow_mut().take() {
            k.close();
        }
    }

    /// Creates and connects the worklet node (the module is loaded). Returns false on failure.
    fn create_node(&self) -> bool {
        let opts = Object::new();
        set(&opts, "numberOfInputs", 0.0);
        set(&opts, "numberOfOutputs", 1.0);
        set(&opts, "outputChannelCount", Array::of1(&JsValue::from_f64(2.0)));
        let node = match AudioWorkletNode::new_with_options(&self.ctx, "efe-ring-player", opts.unchecked_ref()) {
            Ok(n) => n,
            Err(e) => {
                global_error(&format!("[efeengine-audio] creating the worklet node failed: {e:?}; sound is discarded"));
                return false;
            }
        };
        if let Err(e) = node.connect_with_audio_node(&self.ctx.destination()) {
            global_error(&format!("[efeengine-audio] connecting the worklet node failed: {e:?}"));
            return false;
        }
        *self.node.borrow_mut() = Some(node);
        true
    }

    /// Switches to the main-thread post driver.
    fn enter_post(&self, manual: ManualMixer, reader: RingReader, reason: &str) {
        let rate = self.rate;
        let capacity = reader.stats().capacity_frames();
        let target = (rate as usize / 10).min(capacity.saturating_sub(BLOCK_FRAMES)).max(BLOCK_FRAMES);
        self.mode.set(Mode::Post);
        *self.post.borrow_mut() = Some(Post {
            manual,
            reader,
            scratch: Vec::new(),
            target_frames: target,
            posted: 0,
            rep_queued: 0,
            rep_received: 0,
            last: Instant::now(),
            owed: 0.0,
        });
        self.close_pending();
        *self.pending.borrow_mut() = Some(Pending::Post { max_queued: rate / 2, low_water: (target / 2) as u32 });
        global_info(&format!("[efeengine-audio] web output: post fallback, mixer on the main thread ({rate} Hz): {reason}"));
    }

    /// The mixer worker raised an error event. If it never took the host (script or wasm init
    /// failed) the host is reclaimed and the output restarts in post mode on a fresh worklet node.
    fn worker_failed(self: &Rc<Self>) {
        if self.closed.get() || self.mode.get() == Mode::Post {
            return;
        }
        let slot = self.worker_slot.borrow_mut().take();
        let host = slot.and_then(|s| s.try_lock().ok().and_then(|mut g| g.take()));
        let Some(host) = host else {
            global_error("[efeengine-audio] the mixer worker raised an error after it started; sound may be silent");
            return;
        };
        if let Some(w) = self.worker.borrow_mut().take() {
            w.stop.store(true, Ordering::Release);
        }
        if let Some(node) = self.node.borrow_mut().take() {
            if let Some(port) = node_port(&node) {
                let stop = Object::new();
                set(&stop, "type", "stop");
                let _ = port.post_message(&stop);
                port.set_onmessage(None);
            }
            let _ = node.disconnect();
        }
        self.ready.set(false);
        self.running.set(false);
        let Some(reader) = self.shared_reader.borrow_mut().take() else { return };
        self.enter_post(ManualMixer::new(host), reader, "the mixer worker failed to start");
        if self.module_loaded.get() && self.create_node() {
            self.try_init();
        }
    }

    /// Post mode: the worklet's periodic report.
    fn on_worklet_message(&self, data: &JsValue) {
        if Reflect::get(data, &JsValue::from_str("type")).ok().and_then(|v| v.as_string()).as_deref() != Some("stats") {
            return;
        }
        if let Some(p) = self.post.borrow_mut().as_mut() {
            p.rep_queued = get_f64(data, "queued") as u32;
            p.rep_received = get_f64(data, "received") as u32;
            p.reader.count_output(get_f64(data, "output") as u32, get_f64(data, "played") as u32, get_f64(data, "underruns") as u32);
        }
    }

    /// Post mode, once per frame: keep ~100 ms queued at the worklet, or advance silently.
    fn post_frame(&self) {
        let mut guard = self.post.borrow_mut();
        let Some(p) = guard.as_mut() else { return };
        let now = Instant::now();
        let dt = (now - p.last).as_secs_f64().min(MAX_DISCARD_SECS);
        p.last = now;
        if !self.running.get() {
            p.owed += dt * self.rate as f64;
            let n = p.owed as usize;
            p.owed -= n as f64;
            p.manual.render_discard(n);
            return;
        }
        p.owed = 0.0;
        let in_flight = p.posted.wrapping_sub(p.rep_received);
        let in_flight = if in_flight > (1 << 30) { 0 } else { in_flight as usize };
        let queued = p.rep_queued as usize + in_flight;
        if queued >= p.target_frames {
            p.manual.drain_commands();
            return;
        }
        p.manual.render(p.target_frames - queued);
        let frames = p.reader.available_frames();
        if frames == 0 {
            return;
        }
        p.scratch.resize(frames * 2, 0.0);
        let got = p.reader.read(&mut p.scratch[..frames * 2]);
        let frames = got / 2;
        // `read` counted these as played; the worklet's report is the truth, so take them back.
        p.reader.count_output(0, 0u32.wrapping_sub(frames as u32), 0);
        let Some(node) = self.node.borrow().clone() else { return };
        let Some(port) = node_port(&node) else { return };
        let arr = Float32Array::new_with_length(got as u32);
        arr.copy_from(&p.scratch[..got]);
        if port.post_message_with_transferable(&arr, &Array::of1(&arr.buffer())).is_ok() {
            p.posted = p.posted.wrapping_add(frames as u32);
        }
    }
}

struct Listener {
    target: EventTarget,
    name: &'static str,
    f: Closure<dyn FnMut(web_sys::Event)>,
}

pub struct WebBackend {
    ui: Option<Rc<Ui>>,
    shared_wanted: bool,
    ahead: usize,
    listeners: Vec<Listener>,
    statechange: Option<Closure<dyn FnMut()>>,
    worker: Option<web_sys::Worker>,
    shut: bool,
}

impl Default for WebBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WebBackend {
    pub fn new() -> Self {
        Self { ui: None, shared_wanted: false, ahead: 0, listeners: Vec::new(), statechange: None, worker: None, shut: false }
    }

    fn listen(&mut self, target: &EventTarget, name: &'static str, ui: &Rc<Ui>, action: fn(&Rc<Ui>)) {
        let weak: Weak<Ui> = Rc::downgrade(ui);
        let f = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if let Some(ui) = weak.upgrade() {
                action(&ui);
            }
        });
        if target.add_event_listener_with_callback_and_bool(name, f.as_ref().unchecked_ref(), true).is_ok() {
            self.listeners.push(Listener { target: target.clone(), name, f });
        }
    }
}

fn is_cross_origin_isolated() -> bool {
    Reflect::get(&js_sys::global(), &JsValue::from_str("crossOriginIsolated")).ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// `?efe_audio=post` in the page URL forces the post fallback (testing it on an isolated page).
fn post_forced() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.trim_start_matches('?').split('&').any(|kv| kv == "efe_audio=post"))
}

fn memory_is_shared() -> bool {
    let mem: js_sys::WebAssembly::Memory = wasm_bindgen::memory().unchecked_into();
    mem.buffer().is_instance_of::<js_sys::SharedArrayBuffer>()
}

fn make_context() -> Result<AudioContext, AudioError> {
    let opts = Object::new();
    set(&opts, "sampleRate", 48_000.0);
    set(&opts, "latencyHint", "interactive");
    match AudioContext::new_with_context_options(opts.unchecked_ref()) {
        Ok(c) => Ok(c),
        Err(_) => AudioContext::new().map_err(|e| AudioError::Device(format!("cannot create an AudioContext: {e:?}"))),
    }
}

impl AudioBackend for WebBackend {
    fn name(&self) -> &str {
        "web"
    }

    fn init(&mut self, _cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError> {
        let ctx = make_context()?;
        let worklet_missing =
            Reflect::get(&ctx, &JsValue::from_str("audioWorklet")).map(|v| v.is_undefined() || v.is_null()).unwrap_or(true);
        if worklet_missing {
            let _ = ctx.close();
            return Err(AudioError::Device("AudioWorklet is not available (is the page served over https or localhost?)".into()));
        }
        let rate = (ctx.sample_rate().round() as u32).max(8000);
        let shared =
            !post_forced() && is_cross_origin_isolated() && memory_is_shared() && efeengine_core::engine::config::wasm_js_path().is_some();
        let ahead = (((2048.0 * rate as f64 / 48_000.0).ceil() as u32).div_ceil(128) * 128) as usize;
        self.shared_wanted = shared;
        self.ahead = ahead;

        let ui = Rc::new(Ui {
            ctx: ctx.clone(),
            rate,
            mode: Cell::new(if shared { Mode::Shared } else { Mode::Post }),
            node: RefCell::new(None),
            pending: RefCell::new(None),
            ready: Cell::new(false),
            closed: Cell::new(false),
            running: Cell::new(false),
            worker: RefCell::new(None),
            commands: RefCell::new(None),
            activity: Cell::new(current_activity()),
            post: RefCell::new(None),
            port_handler: RefCell::new(None),
            worker_slot: RefCell::new(None),
            shared_reader: RefCell::new(None),
            module_loaded: Cell::new(false),
        });

        // Load the worklet module; the node is created when it is there and the ring is known.
        let worklet = ctx.audio_worklet().map_err(|e| {
            let _ = ctx.close();
            AudioError::Device(format!("no audioWorklet: {e:?}"))
        })?;
        let promise = worklet.add_module("audio-worklet.js").map_err(|e| {
            let _ = ctx.close();
            AudioError::Device(format!("audio-worklet.js: {e:?}"))
        })?;
        let task_ui = ui.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let loaded = JsFuture::from(promise).await;
            if task_ui.closed.get() {
                return;
            }
            if let Err(e) = loaded {
                global_error(&format!("[efeengine-audio] loading audio-worklet.js failed: {e:?}; sound is discarded"));
                return;
            }
            task_ui.module_loaded.set(true);
            if !task_ui.create_node() {
                return;
            }
            task_ui.try_init();
        });

        // Autoplay unlock, activity and state listeners.
        if let Some(window) = web_sys::window() {
            let wt: EventTarget = window.clone().into();
            for name in UNLOCK_EVENTS {
                self.listen(&wt, name, &ui, |ui| ui.resume_if_needed());
            }
            self.listen(&wt, "focus", &ui, |ui| ui.sync_activity());
            self.listen(&wt, "blur", &ui, |ui| ui.sync_activity());
            if let Some(doc) = window.document() {
                let dt: EventTarget = doc.into();
                self.listen(&dt, "visibilitychange", &ui, |ui| ui.sync_activity());
            }
        }
        let weak = Rc::downgrade(&ui);
        let on_state = Closure::<dyn FnMut()>::new(move || {
            if let Some(ui) = weak.upgrade() {
                ui.refresh_running();
            }
        });
        ctx.set_onstatechange(Some(on_state.as_ref().unchecked_ref::<Function>()));
        self.statechange = Some(on_state);
        self.ui = Some(ui);

        let drive = if shared { MixDrive::External { ahead_frames: ahead as u32 } } else { MixDrive::Manual };
        Ok(OutputFormat { sample_rate: rate, channels: 2, drive })
    }

    fn attach(&mut self, output: AudioOutput) {
        let Some(ui) = self.ui.clone() else { return };
        let rate = ui.rate;
        *ui.commands.borrow_mut() = Some(output.commands.clone());
        // A tab opened in the background must not start as Focused.
        let activity = current_activity();
        ui.activity.set(activity);
        let _ = output.commands.send(AudioCommand::SetActivity(activity));
        let layout = output.stats.raw_layout();
        let AudioOutput { ring, manual, host, .. } = output;

        let mut reason = String::new();
        let mut host = host;
        if let Some(h) = host.take() {
            match self.start_worker(h, rate) {
                Ok((worker, shared, kick, slot)) => {
                    let target: EventTarget = worker.clone().into();
                    self.listen(&target, "error", &ui, |ui| ui.worker_failed());
                    self.worker = Some(worker);
                    *ui.worker.borrow_mut() = Some(shared);
                    *ui.worker_slot.borrow_mut() = Some(slot);
                    *ui.pending.borrow_mut() = Some(Pending::Shared { layout, kick, kick_below: (self.ahead / 2) as u32 });
                    *ui.shared_reader.borrow_mut() = Some(ring);
                    ui.mode.set(Mode::Shared);
                    global_info(&format!("[efeengine-audio] web output: shared ring, mixer on a worker ({rate} Hz)"));
                    ui.try_init();
                    return;
                }
                Err(failed) => {
                    let (h, why) = *failed;
                    reason = why;
                    host = Some(h);
                }
            }
        }
        let manual = manual.or_else(|| host.map(ManualMixer::new));
        let Some(manual) = manual else { return };
        if reason.is_empty() {
            reason = if post_forced() {
                "forced by ?efe_audio=post".into()
            } else if !is_cross_origin_isolated() {
                "page is not cross-origin isolated".into()
            } else if !memory_is_shared() {
                "wasm memory is not shared".into()
            } else {
                "no wasm JS path for workers".into()
            };
        }
        ui.enter_post(manual, ring, &reason);
        ui.try_init();
    }

    fn update(&mut self, _cx: &mut AudioBackendCx) {
        if let Some(ui) = &self.ui {
            ui.refresh_running();
            if ui.mode.get() == Mode::Post {
                ui.post_frame();
            }
        }
    }

    fn shutdown(&mut self) {
        if self.shut {
            return;
        }
        self.shut = true;
        for l in self.listeners.drain(..) {
            let _ = l.target.remove_event_listener_with_callback_and_bool(l.name, l.f.as_ref().unchecked_ref(), true);
        }
        if let Some(ui) = self.ui.take() {
            ui.closed.set(true);
            ui.ctx.set_onstatechange(None);
            self.statechange = None;
            if let Some(w) = ui.worker.borrow().as_ref() {
                w.stop.store(true, Ordering::Release);
            }
            if let Some(node) = ui.node.borrow_mut().take() {
                if let Some(port) = node_port(&node) {
                    let stop = Object::new();
                    set(&stop, "type", "stop");
                    let _ = port.post_message(&stop);
                    port.set_onmessage(None);
                }
                let _ = node.disconnect();
            }
            *ui.port_handler.borrow_mut() = None;
            ui.close_pending();
            *ui.worker_slot.borrow_mut() = None;
            // The worklet may still be mid-quantum: the ring must never be freed.
            if let Some(reader) = ui.shared_reader.borrow_mut().take() {
                std::mem::forget(reader);
            }
            *ui.post.borrow_mut() = None;
            if let Ok(p) = ui.ctx.close() {
                wasm_bindgen_futures::spawn_local(async move {
                    let _ = JsFuture::from(p).await;
                });
            }
        }
        // The worker closes itself once it sees `stop`; dropping the handle does not terminate it.
        self.worker = None;
    }
}

impl Drop for WebBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type Started = (web_sys::Worker, Arc<WorkerShared>, Option<MessagePort>, HostSlot);

impl WebBackend {
    /// Starts the mixer worker. On failure the host is handed back.
    fn start_worker(&self, host: MixerHost, rate: u32) -> Result<Started, Box<(MixerHost, String)>> {
        let channel = match MessageChannel::new() {
            Ok(c) => c,
            Err(e) => return Err(Box::new((host, format!("MessageChannel failed: {e:?}")))),
        };
        let slot: HostSlot = Arc::new(Mutex::new(Some(host)));
        let shared = Arc::new(WorkerShared::default());
        let (s2, sh2, ahead) = (slot.clone(), shared.clone(), self.ahead);
        let spawned = efeengine_core::thread::spawn_event_worker(Box::new(move || worker_main(s2, sh2, rate, ahead)));
        let Some(worker) = spawned else {
            // The closure was dropped unrun, so the slot is uncontended: the host is still there.
            let host = slot.try_lock().ok().and_then(|mut g| g.take());
            return match host {
                Some(h) => Err(Box::new((h, "the mixer worker could not be created".into()))),
                None => unreachable!("the worker closure never ran"),
            };
        };
        let (port1, port2) = (channel.port1(), channel.port2());
        let kick = if let Err(e) = worker.post_message_with_transfer(&port2, &Array::of1(&port2)) {
            // The worker still ticks on its interval; only the low-ring kick is missing.
            global_warn(&format!("[efeengine-audio] could not hand the kick port to the mixer worker: {e:?}"));
            port1.close();
            port2.close();
            None
        } else {
            Some(port1)
        };
        Ok((worker, shared, kick, slot))
    }
}

// ---- the mixer worker -------------------------------------------------------------------

struct WorkerState {
    host: Option<MixerHost>,
    shared: Arc<WorkerShared>,
    rate: u32,
    ahead: usize,
    interval: Option<i32>,
    port: Option<MessagePort>,
    tick: Option<Closure<dyn FnMut()>>,
    onmsg: Option<Closure<dyn FnMut(MessageEvent)>>,
    was_running: bool,
    last: Instant,
    owed: f64,
    stopped: bool,
}

fn worker_main(slot: HostSlot, shared: Arc<WorkerShared>, rate: u32, ahead: usize) {
    let Some(host) = slot.lock().ok().and_then(|mut g| g.take()) else {
        efeengine_core::thread::close_current_worker();
        return;
    };
    if shared.stop.load(Ordering::Acquire) {
        drop(host);
        efeengine_core::thread::close_current_worker();
        return;
    }
    let global: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let state = Rc::new(RefCell::new(WorkerState {
        host: Some(host),
        shared,
        rate,
        ahead,
        interval: None,
        port: None,
        tick: None,
        onmsg: None,
        was_running: false,
        last: Instant::now(),
        owed: 0.0,
        stopped: false,
    }));
    let st = state.clone();
    let tick = Closure::<dyn FnMut()>::new(move || worker_tick(&st, &global_scope()));
    let tick_fn: Function = tick.as_ref().unchecked_ref::<Function>().clone();
    let interval = match global.set_interval_with_callback_and_timeout_and_arguments_0(&tick_fn, TICK_MS) {
        Ok(i) => i,
        Err(e) => {
            global_error(&format!("[efeengine-audio] mixer worker: setInterval failed: {e:?}"));
            state.borrow_mut().host = None;
            efeengine_core::thread::close_current_worker();
            // The closures are leaked: a failed worker is rare and about to close.
            std::mem::forget(tick);
            return;
        }
    };

    // port2 of the kick channel arrives as the first message to the worker's global scope.
    let st = state.clone();
    let kick_fn = tick_fn.clone();
    let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
        let mut s = st.borrow_mut();
        if s.stopped {
            return;
        }
        if let Ok(port) = e.ports().get(0).dyn_into::<MessagePort>() {
            if let Some(old) = s.port.take() {
                old.set_onmessage(None);
                old.close();
            }
            port.set_onmessage(Some(&kick_fn));
            s.port = Some(port);
            // The kick port is the only message the worker expects.
            global_scope().set_onmessage(None);
        }
    });
    global.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
    let mut s = state.borrow_mut();
    s.interval = Some(interval);
    s.tick = Some(tick);
    s.onmsg = Some(onmsg);
}

fn global_scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

fn worker_tick(st: &Rc<RefCell<WorkerState>>, global: &DedicatedWorkerGlobalScope) {
    let mut s = st.borrow_mut();
    let s = &mut *s;
    if s.stopped {
        return;
    }
    if s.shared.stop.load(Ordering::Acquire) {
        worker_stop(s, global);
        return;
    }
    let Some(host) = s.host.as_mut() else { return };
    let now = Instant::now();
    if s.shared.running.load(Ordering::Acquire) {
        s.was_running = true;
        s.last = now;
        s.owed = 0.0;
        host.pump(s.ahead);
    } else {
        if s.was_running {
            s.last = now;
            s.owed = 0.0;
            s.was_running = false;
        }
        let dt = (now - s.last).as_secs_f64().min(MAX_DISCARD_SECS);
        s.last = now;
        s.owed += dt * s.rate as f64;
        let n = s.owed as usize;
        s.owed -= n as f64;
        host.render_discard(n);
    }
}

/// Drops the host and tears the JS side down. The closures are dropped from a later task (a
/// closure must not free itself while it runs), then the worker closes itself.
fn worker_stop(s: &mut WorkerState, global: &DedicatedWorkerGlobalScope) {
    s.stopped = true;
    if let Some(i) = s.interval.take() {
        global.clear_interval_with_handle(i);
    }
    global.set_onmessage(None);
    if let Some(p) = s.port.take() {
        p.set_onmessage(None);
        p.close();
    }
    s.host = None;
    let keep = (s.tick.take(), s.onmsg.take());
    let cleanup = Closure::once_into_js(move || {
        drop(keep);
        efeengine_core::thread::close_current_worker();
    });
    if global.set_timeout_with_callback_and_timeout_and_arguments_0(cleanup.unchecked_ref(), 0).is_err() {
        efeengine_core::thread::close_current_worker();
    }
}

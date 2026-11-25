//! Ogg Opus on the web through WebCodecs `AudioDecoder` (wasm32 only).
//!
//! The browser object graph is `!Send` while [`AsyncPacketCodec`] must be `Send`, so a [`WebOpus`] holds
//! plain data only and keeps every JS object in a thread-local registry on the thread that first
//! submits a packet (its owner). Nothing JS is created before that first `submit`, because `prepare`
//! builds the codec on the main thread just to read metadata. The decoder is configured with a copy of
//! `OpusHead` whose pre-skip is zeroed, so the browser trims nothing and the stream layer does it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use js_sys::{Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};

use super::async_ogg::AsyncPacketCodec;
use super::ogg_stream::{self, CodecBuild, CodecSpec, OggClip};
use super::stream::{DecodeError, PcmDecoder, PreparedClip};
use super::webcodecs_util::{
    PcmFormat, append_interleaved, head_without_pre_skip, parse_format, parse_opus_head,
};

/// Opus always decodes at 48 kHz.
const RATE: u32 = 48_000;
/// RFC 7845 recommends 80 ms of pre-roll when seeking.
const PREROLL: u64 = 3840;
/// Timestamps are only labels (positions come from counting output): 20 ms per packet.
const PACKET_US: f64 = 20_000.0;

static SPEC: CodecSpec = CodecSpec {
    header_packets: 2,
    probe: |p| p.starts_with(b"OpusHead"),
    build: CodecBuild::Async(|h| Ok(Box::new(WebOpus::new(&h[0], &h[1])?))),
};

/// Ogg Opus decoder (mapping family 0: mono or stereo) backed by the browser's WebCodecs.
#[derive(Debug, Default, Clone, Copy)]
pub struct OpusDecoder;

impl PcmDecoder for OpusDecoder {
    fn name(&self) -> &str {
        "opus"
    }

    fn probe(&self, bytes: &[u8]) -> bool {
        ogg_stream::probe(bytes, &SPEC)
    }

    fn prepare(&self, bytes: Arc<[u8]>) -> Result<Arc<dyn PreparedClip>, DecodeError> {
        OggClip::prepare(bytes, &SPEC)
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = AudioDecoder)]
    #[derive(Clone)]
    type JsAudioDecoder;
    #[wasm_bindgen(constructor, catch)]
    fn new(init: &Object) -> Result<JsAudioDecoder, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn configure(this: &JsAudioDecoder, config: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn decode(this: &JsAudioDecoder, chunk: &JsEncodedAudioChunk) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn flush(this: &JsAudioDecoder) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn close(this: &JsAudioDecoder) -> Result<(), JsValue>;
    #[wasm_bindgen(method, getter, js_name = decodeQueueSize)]
    fn decode_queue_size(this: &JsAudioDecoder) -> u32;
    #[wasm_bindgen(method, getter)]
    fn state(this: &JsAudioDecoder) -> String;

    #[wasm_bindgen(js_name = EncodedAudioChunk)]
    type JsEncodedAudioChunk;
    #[wasm_bindgen(constructor, catch)]
    fn new(init: &Object) -> Result<JsEncodedAudioChunk, JsValue>;

    #[wasm_bindgen(js_name = AudioData)]
    type JsAudioData;
    #[wasm_bindgen(method, getter, js_name = numberOfFrames)]
    fn number_of_frames(this: &JsAudioData) -> u32;
    #[wasm_bindgen(method, getter, js_name = numberOfChannels)]
    fn number_of_channels(this: &JsAudioData) -> u32;
    #[wasm_bindgen(method, getter)]
    fn format(this: &JsAudioData) -> Option<String>;
    #[wasm_bindgen(method, catch, js_name = allocationSize)]
    fn allocation_size(this: &JsAudioData, options: &Object) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch, js_name = copyTo)]
    fn copy_to(this: &JsAudioData, dest: &Object, options: &Object) -> Result<(), JsValue>;
    #[wasm_bindgen(method, js_name = close)]
    fn close_data(this: &JsAudioData);
}

/// An object literal from `(key, value)` pairs.
fn object(fields: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in fields {
        // Setting a property on a fresh plain object cannot fail.
        let _ = Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o
}

fn js_message(e: &JsValue) -> String {
    Reflect::get(e, &JsValue::from_str("message"))
        .ok()
        .and_then(|m| m.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "unknown error".into())
}

fn js_err(what: &str, e: &JsValue) -> DecodeError {
    DecodeError::Codec(format!("{what}: {}", js_message(e)))
}

/// Copies one `AudioData` out in its native format and converts it to interleaved f32 with `channels`.
fn read_audio_data(data: &JsAudioData, channels: usize) -> Result<Vec<f32>, String> {
    let name = data.format().ok_or("AudioData without a sample format")?;
    let fmt: PcmFormat = parse_format(&name).ok_or_else(|| format!("unsupported AudioData format {name}"))?;
    let frames = data.number_of_frames() as usize;
    let src_channels = data.number_of_channels() as usize;
    let plane_count = if fmt.planar { src_channels } else { 1 };
    let mut planes = Vec::with_capacity(plane_count);
    for i in 0..plane_count {
        let opts = object(&[("planeIndex", JsValue::from(i as u32))]);
        let size = data
            .allocation_size(&opts)
            .map_err(|e| format!("allocationSize: {}", js_message(&e)))?;
        // A fresh JS buffer (not a view of wasm memory), then one copy into Rust.
        let buf = Uint8Array::new_with_length(size);
        data.copy_to(&buf, &opts)
            .map_err(|e| format!("copyTo: {}", js_message(&e)))?;
        planes.push(buf.to_vec());
    }
    let mut out = Vec::new();
    append_interleaved(fmt, frames, src_channels, &planes, channels, &mut out)?;
    Ok(out)
}

/// The JS callbacks of one `AudioDecoder`; must outlive it (and any callback task already queued).
struct Callbacks {
    _output: Closure<dyn FnMut(JsAudioData)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

/// Everything JS-side of one `WebOpus`; lives in the owner thread's registry.
struct WebState {
    decoder: Option<JsAudioDecoder>,
    /// Callbacks of the current decoder.
    callbacks: Option<Callbacks>,
    /// Callbacks of the decoder replaced by the last `reset`: a closed decoder may still have a callback
    /// task queued, so they are dropped one reset later (at most two sets exist).
    retired: Option<Callbacks>,
    buf: Vec<f32>,
    error: Option<String>,
    flush_done: bool,
    generation: u32,
}

thread_local! {
    static REGISTRY: RefCell<HashMap<u32, WebState>> = RefCell::new(HashMap::new());
    static THREAD_TOKEN: u32 = NEXT_THREAD.fetch_add(1, Ordering::Relaxed);
}
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_THREAD: AtomicU32 = AtomicU32::new(1);
static WARNED_FOREIGN_DROP: AtomicBool = AtomicBool::new(false);

fn thread_token() -> u32 {
    THREAD_TOKEN.with(|t| *t)
}

/// Runs `f` on the state of `id`. `f` must not call into JS (callbacks borrow the registry too).
fn with_state<R>(id: u32, f: impl FnOnce(&mut WebState) -> R) -> Option<R> {
    REGISTRY
        .try_with(|r| r.borrow_mut().get_mut(&id).map(f))
        .ok()
        .flatten()
}

/// Output callback: copy, convert, ALWAYS close the `AudioData`, then store (unless it is stale).
fn on_output(id: u32, generation: u32, channels: usize, data: JsAudioData) {
    let samples = read_audio_data(&data, channels);
    data.close_data();
    with_state(id, |s| {
        if s.generation != generation {
            return;
        }
        match samples {
            Ok(v) => s.buf.extend_from_slice(&v),
            Err(e) => {
                s.error.get_or_insert(e);
            }
        }
    });
}

fn on_error(id: u32, generation: u32, e: &JsValue) {
    let msg = js_message(e);
    with_state(id, |s| {
        if s.generation == generation {
            s.error.get_or_insert(msg);
        }
    });
}

/// Creates and configures an `AudioDecoder` whose callbacks report to `id` as `generation`.
fn create_decoder(
    id: u32,
    generation: u32,
    channels: u16,
    description: &[u8],
) -> Result<(JsAudioDecoder, Callbacks), DecodeError> {
    let ch = usize::from(channels);
    let output = Closure::<dyn FnMut(JsAudioData)>::new(move |d| on_output(id, generation, ch, d));
    let error = Closure::<dyn FnMut(JsValue)>::new(move |e| on_error(id, generation, &e));
    let init = object(&[
        ("output", output.as_ref().clone()),
        ("error", error.as_ref().clone()),
    ]);
    let decoder = JsAudioDecoder::new(&init).map_err(|e| js_err("AudioDecoder", &e))?;
    let config = object(&[
        ("codec", JsValue::from_str("opus")),
        ("sampleRate", JsValue::from(RATE)),
        ("numberOfChannels", JsValue::from(u32::from(channels))),
        ("description", Uint8Array::from(description).into()),
    ]);
    if let Err(e) = decoder.configure(&config) {
        close_decoder(&decoder);
        return Err(js_err("AudioDecoder.configure", &e));
    }
    Ok((
        decoder,
        Callbacks {
            _output: output,
            _error: error,
        },
    ))
}

fn close_decoder(d: &JsAudioDecoder) {
    if d.state() != "closed" {
        let _ = d.close();
    }
}

/// An Opus decoder over WebCodecs. Plain data only (so `Send`); the JS objects live in the registry
/// of its owner thread, the one that first submitted a packet.
pub struct WebOpus {
    id: u32,
    channels: u16,
    pre_skip: u64,
    /// `OpusHead` with pre-skip zeroed: the decoder description.
    description: Vec<u8>,
    /// Thread token of the owner; `None` until the first use (nothing JS exists then).
    owner: Option<u32>,
    next_timestamp: f64,
    /// `flush` was called while no state exists (nothing was ever submitted).
    flush_empty: bool,
}

impl WebOpus {
    /// Validates the headers like the native decoder and checks that the browser has `AudioDecoder`.
    /// Creates no JS objects.
    pub fn new(opus_head: &[u8], opus_tags: &[u8]) -> Result<Self, DecodeError> {
        let info = parse_opus_head(opus_head, opus_tags)?;
        if !Reflect::has(&js_sys::global(), &JsValue::from_str("AudioDecoder")).unwrap_or(false) {
            return Err(DecodeError::Unsupported(
                "Opus on the web needs WebCodecs AudioDecoder, which this browser does not provide".into(),
            ));
        }
        Ok(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            channels: info.channels,
            pre_skip: info.pre_skip,
            description: head_without_pre_skip(opus_head),
            owner: None,
            next_timestamp: 0.0,
            flush_empty: false,
        })
    }

    fn check_thread(&self) -> Result<(), DecodeError> {
        match self.owner {
            Some(o) if o != thread_token() => Err(DecodeError::Codec(
                "web Opus decoder used from another thread".into(),
            )),
            _ => Ok(()),
        }
    }

    /// The decoder, created (and the state registered) on first use on this thread.
    fn ensure_decoder(&mut self) -> Result<JsAudioDecoder, DecodeError> {
        self.check_thread()?;
        if self.owner.is_none() {
            self.owner = Some(thread_token());
            REGISTRY.with(|r| {
                r.borrow_mut().insert(
                    self.id,
                    WebState {
                        decoder: None,
                        callbacks: None,
                        retired: None,
                        buf: Vec::new(),
                        error: None,
                        flush_done: false,
                        generation: 0,
                    },
                );
            });
        }
        let (existing, generation) = with_state(self.id, |s| (s.decoder.clone(), s.generation))
            .ok_or_else(|| DecodeError::Codec("web Opus decoder state is gone".into()))?;
        if let Some(d) = existing {
            return Ok(d);
        }
        let (decoder, callbacks) = create_decoder(self.id, generation, self.channels, &self.description)?;
        with_state(self.id, |s| {
            s.decoder = Some(decoder.clone());
            s.callbacks = Some(callbacks);
        });
        Ok(decoder)
    }
}

impl AsyncPacketCodec for WebOpus {
    fn sample_rate(&self) -> u32 {
        RATE
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn pre_skip(&self) -> u64 {
        self.pre_skip
    }

    fn seek_preroll(&self) -> u64 {
        PREROLL
    }

    fn submit(&mut self, packet: &[u8]) -> Result<(), DecodeError> {
        let decoder = self.ensure_decoder()?;
        if let Some(Some(e)) = with_state(self.id, |s| s.error.clone()) {
            return Err(DecodeError::Codec(e));
        }
        let init = object(&[
            ("type", JsValue::from_str("key")),
            ("timestamp", JsValue::from_f64(self.next_timestamp)),
            ("data", Uint8Array::from(packet).into()),
        ]);
        self.next_timestamp += PACKET_US;
        let result = JsEncodedAudioChunk::new(&init)
            .map_err(|e| js_err("EncodedAudioChunk", &e))
            .and_then(|chunk| decoder.decode(&chunk).map_err(|e| js_err("AudioDecoder.decode", &e)));
        if let Err(DecodeError::Codec(msg)) = &result {
            // Also reported by `take_output`, like an asynchronous decoder error.
            with_state(self.id, |s| {
                s.error.get_or_insert_with(|| msg.clone());
            });
        }
        result
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        self.check_thread()?;
        let (id, decoder, generation) = match self.owner {
            None => {
                self.flush_empty = true;
                return Ok(());
            }
            Some(_) => match with_state(self.id, |s| (self.id, s.decoder.clone(), s.generation)) {
                Some(t) => t,
                None => return Ok(()),
            },
        };
        if let Some(Some(e)) = with_state(id, |s| s.error.clone()) {
            return Err(DecodeError::Codec(e));
        }
        let Some(decoder) = decoder else {
            // Nothing was submitted since the last reset: nothing to wait for.
            with_state(id, |s| s.flush_done = true);
            return Ok(());
        };
        match decoder.state().as_str() {
            "configured" => {}
            "closed" => return Err(DecodeError::Codec("AudioDecoder closed before flush".into())),
            _ => {
                with_state(id, |s| s.flush_done = true);
                return Ok(());
            }
        }
        let promise = decoder.flush().map_err(|e| js_err("AudioDecoder.flush", &e))?;
        // Settles once (a reset rejects it); the task and its captures are freed when it does.
        spawn_local(async move {
            match JsFuture::from(promise).await {
                Ok(_) => {
                    with_state(id, |s| {
                        if s.generation == generation {
                            s.flush_done = true;
                        }
                    });
                }
                Err(e) => on_error(id, generation, &e),
            }
        });
        Ok(())
    }

    fn flushed(&self) -> bool {
        if self.owner.is_none() {
            return self.flush_empty;
        }
        if self.check_thread().is_err() {
            return false;
        }
        with_state(self.id, |s| s.flush_done && s.buf.is_empty()).unwrap_or(false)
    }

    fn queued(&self) -> usize {
        if self.check_thread().is_err() {
            return 0;
        }
        with_state(self.id, |s| s.decoder.clone())
            .flatten()
            .map_or(0, |d| d.decode_queue_size() as usize)
    }

    fn take_output(&mut self, out: &mut Vec<f32>) -> Result<usize, DecodeError> {
        self.check_thread()?;
        let ch = usize::from(self.channels);
        // Frames decoded before an error are handed out first; the error follows on the next call.
        let r = with_state(self.id, |s| match &s.error {
            Some(e) if s.buf.is_empty() => Err(DecodeError::Codec(e.clone())),
            _ => {
                let frames = s.buf.len() / ch;
                out.append(&mut s.buf);
                Ok(frames)
            }
        });
        r.unwrap_or(Ok(0))
    }

    fn reset(&mut self) {
        if self.check_thread().is_err() {
            return;
        }
        self.flush_empty = false;
        // The decoder is replaced rather than `reset()`: the new one gets callbacks of the new
        // generation, so nothing of the old one can leak in. It is created again on the next submit.
        let old = with_state(self.id, |s| {
            s.generation = s.generation.wrapping_add(1);
            s.buf.clear();
            s.error = None;
            s.flush_done = false;
            // Drops the set retired by the previous reset.
            if let Some(c) = s.callbacks.take() {
                s.retired = Some(c);
            }
            s.decoder.take()
        })
        .flatten();
        if let Some(d) = old {
            close_decoder(&d);
        }
    }
}

impl Drop for WebOpus {
    fn drop(&mut self) {
        let Some(owner) = self.owner else { return };
        let on_owner = THREAD_TOKEN.try_with(|t| *t == owner).unwrap_or(false);
        if !on_owner {
            // JS objects of another thread cannot be touched from here; the registry entry leaks.
            if !WARNED_FOREIGN_DROP.swap(true, Ordering::Relaxed) {
                efeengine_core::log::global_warn(
                    "web Opus decoder dropped on a different thread than it was used on; its AudioDecoder leaks",
                );
            }
            return;
        }
        let state = REGISTRY.try_with(|r| r.borrow_mut().remove(&self.id)).ok().flatten();
        if let Some(d) = state.as_ref().and_then(|s| s.decoder.as_ref()) {
            close_decoder(d);
        }
        // `state` (and with it the closures) drops after the decoder is closed.
    }
}

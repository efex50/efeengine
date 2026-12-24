//! Browser machinery shared by the web and PWA backends: the bindings of `browser.js`, the asset
//! index (network or Cache Storage) and user storage. Requests run on the platform's I/O thread.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::spawn_local;

use super::{
    AssetStore, ByteStream, Entry, Estimate, Key, Persistence, UserStorage,
    memory::{Chunks, utf8},
};
use crate::{Bytes, Completer, Error, ErrorKind, Request, Result, sync::lock_nb, web_rt};

/// Unread stream data kept before the download pauses.
const STREAM_BUFFER: usize = 1 << 20;

#[wasm_bindgen(module = "/src/fs/browser.js")]
extern "C" {
    #[wasm_bindgen(catch)]
    pub(super) fn efeUrl(base: &str, key: &str) -> std::result::Result<String, JsValue>;
    #[wasm_bindgen(catch)]
    pub(super) fn efePageBase(base: &str) -> std::result::Result<String, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeFetch(url: &str, cache: Option<&str>) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    pub(super) async fn efeManifest(url: &str, cache: Option<&str>) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeSha256(bytes: &js_sys::Uint8Array) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStreamOpen(url: &str, cache: Option<&str>) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStreamRead(reader: &JsValue) -> std::result::Result<JsValue, JsValue>;
    fn efeStreamCancel(reader: &JsValue);

    #[wasm_bindgen(catch)]
    async fn efeStoreOpen(kind: &str, namespace: &str) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStoreRead(store: &JsValue, key: &str) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStoreWrite(store: &JsValue, key: &str, bytes: js_sys::Uint8Array) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStoreRemove(store: &JsValue, key: &str) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeStoreList(store: &JsValue) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    pub(super) async fn efeStoreProbe(kind: &str, namespace: &str) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efeEstimate() -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    async fn efePersist() -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch)]
    pub(super) async fn efePersisted() -> std::result::Result<JsValue, JsValue>;
    pub(super) fn efeRemembered(key: &str) -> Option<String>;
    pub(super) fn efeRemember(key: &str, value: &str);
    #[wasm_bindgen(catch)]
    pub(super) async fn efePwaHandshake(timeout_ms: f64, variant: &str) -> std::result::Result<JsValue, JsValue>;
}

/// Maps a JavaScript exception by its `name`.
pub(super) fn js_error(operation: &'static str, value: JsValue) -> Error {
    let property = |name: &str| js_sys::Reflect::get(&value, &name.into()).ok().and_then(|v| v.as_string()).unwrap_or_default();
    let (name, message) = (property("name"), property("message"));
    let kind = match name.as_str() {
        "QuotaExceededError" => ErrorKind::QuotaExceeded,
        "NotFoundError" => ErrorKind::NotFound,
        "NotAllowedError" | "SecurityError" => ErrorKind::PermissionDenied,
        "TypeMismatchError" => ErrorKind::InvalidPath,
        "NoModificationAllowedError" | "InvalidStateError" => ErrorKind::Busy,
        "AbortError" => ErrorKind::Cancelled,
        "DataError" => ErrorKind::InvalidData,
        "NotSupportedError" => ErrorKind::Unsupported,
        "TimeoutError" => ErrorKind::TimedOut,
        // `fetch` rejects with TypeError when the network fails.
        "NetworkError" | "TypeError" => ErrorKind::Disconnected,
        _ => ErrorKind::Io,
    };
    let message = if message.is_empty() { format!("{value:?}") } else { format!("{name}: {message}") };
    Error::new(kind, operation, message)
}

/// Where bundle files come from. `cache`: a Cache Storage name consulted before the network.
#[derive(Clone)]
pub(super) struct Source {
    pub(super) base: String,
    pub(super) cache: Option<String>,
}

impl Source {
    fn url(&self, key: &Key) -> Result<String> {
        efeUrl(&self.base, key.as_str()).map_err(|e| js_error("fs.url", e))
    }

    async fn load(&self, key: &Key, hash: Option<&str>) -> Result<Bytes> {
        const OP: &str = "fs.fetch";
        let data = efeFetch(&self.url(key)?, self.cache.as_deref()).await.map_err(|e| js_error(OP, e))?;
        let data: js_sys::Uint8Array = data.unchecked_into();
        if let Some(expected) = hash.filter(|h| !h.is_empty()) {
            let actual = efeSha256(&data).await.map_err(|e| js_error(OP, e))?.as_string().unwrap_or_default();
            if !actual.is_empty() && actual != expected {
                return Err(Error::new(ErrorKind::Integrity, OP, format!("{key} does not match the manifest")));
            }
        }
        Ok(data.to_vec().into())
    }
}

enum Data {
    Unloaded,
    /// A download is running; these wait for it.
    Loading(Vec<Completer<Bytes>>),
    Loaded(Bytes),
}

struct Asset {
    hash: Option<String>,
    data: Data,
}

struct Index {
    source: Source,
    assets: Mutex<BTreeMap<Key, Asset>>,
}

/// The bundle: an index of known keys and the content loaded so far.
#[derive(Clone)]
pub(super) struct WebAssets(Arc<Index>);

impl WebAssets {
    pub(super) fn new(source: Source, files: impl IntoIterator<Item = (Key, Option<String>)>) -> Self {
        let assets = files.into_iter().map(|(key, hash)| (key, Asset { hash, data: Data::Unloaded })).collect();
        Self(Arc::new(Index { source, assets: Mutex::new(assets) }))
    }

    /// Content the page already holds; call before anyone reads the store.
    pub(super) fn put(&self, key: &Key, bytes: Bytes) {
        if let Some(asset) = lock_nb(&self.0.assets).get_mut(key) {
            asset.data = Data::Loaded(bytes);
        }
    }

    fn not_found(key: &Key) -> Error {
        Error::new(ErrorKind::NotFound, "fs.get", key.as_str())
    }

    fn finish(&self, key: &Key, result: Result<Bytes>) {
        let waiters = {
            let mut assets = lock_nb(&self.0.assets);
            let Some(asset) = assets.get_mut(key) else { return };
            let next = result.as_ref().map_or(Data::Unloaded, |b| Data::Loaded(b.clone()));
            match std::mem::replace(&mut asset.data, next) {
                Data::Loading(waiters) => waiters,
                _ => Vec::new(),
            }
        };
        waiters.into_iter().for_each(|w| w.complete(result.clone()));
    }
}

impl AssetStore for WebAssets {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        match lock_nb(&self.0.assets).get(key) {
            Some(Asset { data: Data::Loaded(bytes), .. }) => Ok(bytes.clone()),
            Some(_) => Err(Error::new(ErrorKind::NotReady, "fs.get", format!("{key} is not loaded: preload or fetch it"))),
            None => Err(Self::not_found(key)),
        }
    }

    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        utf8(key, self.get_bytes(key)?)
    }

    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        let assets = lock_nb(&self.0.assets);
        let entries = assets.iter().filter(|(k, _)| prefix.is_none_or(|p| k.starts_with(p))).map(|(k, a)| {
            let size = match &a.data {
                Data::Loaded(b) => Some(b.len() as u64),
                _ => None,
            };
            Entry { key: k.clone(), size }
        });
        Ok(entries.collect())
    }

    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        let (done, request) = Request::pending();
        let hash = {
            let mut assets = lock_nb(&self.0.assets);
            let asset = assets.get_mut(key).ok_or_else(|| Self::not_found(key))?;
            match &mut asset.data {
                Data::Loaded(bytes) => {
                    done.complete(Ok(bytes.clone()));
                    return Ok(request);
                }
                Data::Loading(waiters) => {
                    waiters.push(done);
                    return Ok(request);
                }
                Data::Unloaded => asset.data = Data::Loading(vec![done]),
            }
            asset.hash.clone()
        };
        let (this, wanted) = (self.clone(), key.clone());
        let queued = web_rt::run("fs.fetch", move || {
            spawn_local(async move {
                let result = this.0.source.load(&wanted, hash.as_deref()).await;
                this.finish(&wanted, result);
            });
        });
        if let Err(e) = queued {
            self.finish(key, Err(e));
        }
        Ok(request)
    }

    /// Streams are not checked against the manifest hash.
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        match lock_nb(&self.0.assets).get(key) {
            None => return Err(Self::not_found(key)),
            Some(Asset { data: Data::Loaded(bytes), .. }) => return Ok(Box::new(Chunks(VecDeque::from([bytes.clone()])))),
            Some(_) => {}
        }
        let shared = Arc::new(StreamShared::default());
        let (more, wanted) = flume::bounded(1);
        let (source, key, task) = (self.0.source.clone(), key.clone(), shared.clone());
        web_rt::run("fs.stream", move || {
            spawn_local(async move {
                let end = download(source, key, &task, wanted).await;
                *lock_nb(&task.end) = Some(end);
            });
        })?;
        Ok(Box::new(WebStream { shared, more: Some(more) }))
    }
}

#[derive(Default)]
struct StreamShared {
    queue: Mutex<VecDeque<Bytes>>,
    queued_bytes: AtomicUsize,
    end: Mutex<Option<Result<()>>>,
}

/// Reads the response into the queue, pausing while the consumer is behind.
async fn download(source: Source, key: Key, shared: &StreamShared, wanted: flume::Receiver<()>) -> Result<()> {
    const OP: &str = "fs.stream";
    let reader = efeStreamOpen(&source.url(&key)?, source.cache.as_deref()).await.map_err(|e| js_error(OP, e))?;
    loop {
        while shared.queued_bytes.load(Ordering::SeqCst) >= STREAM_BUFFER {
            if wanted.recv_async().await.is_err() {
                break;
            }
        }
        if wanted.is_disconnected() {
            efeStreamCancel(&reader);
            return Err(Error::new(ErrorKind::Cancelled, OP, "cancelled"));
        }
        let chunk = efeStreamRead(&reader).await.map_err(|e| js_error(OP, e))?;
        if chunk.is_null() {
            return Ok(());
        }
        let bytes: Bytes = chunk.unchecked_into::<js_sys::Uint8Array>().to_vec().into();
        shared.queued_bytes.fetch_add(bytes.len(), Ordering::SeqCst);
        lock_nb(&shared.queue).push_back(bytes);
    }
}

struct WebStream {
    shared: Arc<StreamShared>,
    /// Dropped to cancel.
    more: Option<flume::Sender<()>>,
}

impl ByteStream for WebStream {
    fn try_next(&mut self) -> Result<Option<Bytes>> {
        let Some(more) = &self.more else { return Ok(None) };
        if let Some(chunk) = lock_nb(&self.shared.queue).pop_front() {
            self.shared.queued_bytes.fetch_sub(chunk.len(), Ordering::SeqCst);
            let _ = more.try_send(());
            return Ok(Some(chunk));
        }
        match lock_nb(&self.shared.end).clone() {
            // The last chunk may have arrived between the two locks.
            Some(Ok(())) if lock_nb(&self.shared.queue).is_empty() => Ok(None),
            Some(Err(e)) => Err(e),
            _ => Err(Error::new(ErrorKind::WouldBlock, "fs.stream", "no data yet")),
        }
    }
    fn cancel(&mut self) {
        self.more = None;
        lock_nb(&self.shared.queue).clear();
    }
}

pub(super) fn store_kind(persistence: Persistence) -> Option<&'static str> {
    match persistence {
        Persistence::Opfs => Some("opfs"),
        Persistence::IndexedDb => Some("idb"),
        Persistence::Memory | Persistence::NativeDisk => None,
    }
}

enum Op {
    Read(Key, Completer<Bytes>),
    Write(Key, Bytes, Completer<()>),
    Delete(Key, Completer<()>),
    List(Option<Key>, Completer<Vec<Entry>>),
    Estimate(Completer<Estimate>),
    Flush(Completer<()>),
}

async fn list(store: &JsValue, prefix: Option<&Key>) -> Result<Vec<Entry>> {
    let items = efeStoreList(store).await.map_err(|e| js_error("fs.list", e))?;
    let mut out: Vec<Entry> = js_sys::Array::from(&items)
        .iter()
        .filter_map(|item| {
            let item = js_sys::Array::from(&item);
            let key = Key::parse(&item.get(0).as_string()?).ok()?;
            Some(Entry { key, size: item.get(1).as_f64().map(|n| n as u64) })
        })
        .filter(|e| prefix.is_none_or(|p| e.key.starts_with(p)))
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

async fn perform(store: &Result<JsValue>, op: Op) {
    let store = store.as_ref().map_err(Clone::clone);
    match op {
        Op::Read(key, done) => done.complete(match store {
            Ok(store) => match efeStoreRead(store, key.as_str()).await {
                Ok(v) if v.is_null() => Err(Error::new(ErrorKind::NotFound, "fs.read", key.as_str())),
                Ok(v) => Ok(v.unchecked_into::<js_sys::Uint8Array>().to_vec().into()),
                Err(e) => Err(js_error("fs.read", e)),
            },
            Err(e) => Err(e),
        }),
        Op::Write(key, data, done) => done.complete(match store {
            // A copy: the browser refuses views of shared memory.
            Ok(store) => {
                efeStoreWrite(store, key.as_str(), js_sys::Uint8Array::from(&data[..])).await.map(drop).map_err(|e| js_error("fs.write", e))
            }
            Err(e) => Err(e),
        }),
        Op::Delete(key, done) => done.complete(match store {
            Ok(store) => efeStoreRemove(store, key.as_str()).await.map(drop).map_err(|e| js_error("fs.delete", e)),
            Err(e) => Err(e),
        }),
        Op::List(prefix, done) => done.complete(match store {
            Ok(store) => list(store, prefix.as_ref()).await,
            Err(e) => Err(e),
        }),
        Op::Estimate(done) => done.complete(
            async {
                // The browser only knows the whole origin's usage.
                let pair = js_sys::Array::from(&efeEstimate().await.map_err(|e| js_error("fs.estimate", e))?);
                let used = pair.get(0).as_f64().unwrap_or(0.0) as u64;
                Ok(Estimate { used, quota: pair.get(1).as_f64().filter(|q| *q >= 0.0).map(|q| q as u64) })
            }
            .await,
        ),
        Op::Flush(done) => done.complete(Ok(())),
    }
}

/// OPFS or IndexedDB storage. One task takes the operations in order.
pub(super) struct WebStorage {
    ops: flume::Sender<Op>,
}

impl WebStorage {
    pub(super) fn new(kind: &'static str, namespace: String) -> Result<Self> {
        let (ops, queue) = flume::unbounded::<Op>();
        web_rt::run("fs.storage", move || {
            spawn_local(async move {
                let mut store = None;
                while let Ok(op) = queue.recv_async().await {
                    // Opened on first use and retried after a failure.
                    let opened = match store.take() {
                        Some(store) => Ok(store),
                        None => efeStoreOpen(kind, &namespace).await.map_err(|e| js_error("fs.storage", e)),
                    };
                    perform(&opened, op).await;
                    store = opened.ok();
                }
            });
        })?;
        Ok(Self { ops })
    }

    fn submit<T>(&self, op: impl FnOnce(Completer<T>) -> Op) -> Result<Request<T>> {
        let (done, request) = Request::pending();
        self.ops.send(op(done)).map_err(|_| Error::new(ErrorKind::Disconnected, "fs.storage", "the I/O thread stopped"))?;
        Ok(request)
    }
}

impl UserStorage for WebStorage {
    fn read(&self, key: &Key) -> Result<Request<Bytes>> {
        self.submit(|done| Op::Read(key.clone(), done))
    }
    fn write(&self, key: &Key, data: Bytes) -> Result<Request<()>> {
        self.submit(|done| Op::Write(key.clone(), data, done))
    }
    fn delete(&self, key: &Key) -> Result<Request<()>> {
        self.submit(|done| Op::Delete(key.clone(), done))
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Request<Vec<Entry>>> {
        self.submit(|done| Op::List(prefix.cloned(), done))
    }
    fn estimate(&self) -> Result<Request<Estimate>> {
        self.submit(Op::Estimate)
    }
    fn request_persistence(&self) -> Result<Request<bool>> {
        let (done, request) = Request::pending();
        // `persist()` exists only on the main thread.
        web_rt::run_main("fs.persist", move || {
            spawn_local(async move {
                done.complete(efePersist().await.map(|v| v.is_truthy()).map_err(|e| js_error("fs.persist", e)));
            });
        })?;
        Ok(request)
    }
    fn flush(&self) -> Result<Request<()>> {
        self.submit(Op::Flush)
    }
}

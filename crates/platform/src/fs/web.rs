//! The web boot: everything that must happen asynchronously before [`mount`](super::mount) can
//! answer at once. Call [`boot`] (or `efePlatformBoot` from JavaScript) on the main thread after
//! wasm initialization and before starting the game.

use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};

use super::{
    AssetStore, Backend, ByteStream, Capabilities, Entry, Key, MemoryStorage, Mounts, Persistence, UserStorage,
    browser::{
        Source, WebAssets, WebStorage, efeManifest, efePageBase, efePersisted, efeRemember, efeRemembered, efeStoreProbe, js_error,
        store_kind,
    },
    check_game_id, pwa,
};
use crate::{Bytes, Error, ErrorKind, Request, Result, env, sync::lock_nb, thread, web_rt};

const IO_WORKER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct BootConfig {
    pub game_id: String,
    /// Path of the wasm-bindgen JS module, relative to the page. Enables the I/O worker (and the
    /// thread pool); without it storage runs on the main thread.
    pub wasm_js: Option<String>,
    /// Bundle root, relative to the page. Default: the page's directory.
    pub base_url: Option<String>,
    /// The `{build_hash, files: {path: sha256}}` file at the bundle root. Without one (a plain
    /// development server) only the `preload` keys are known.
    pub manifest: String,
    /// Keys to load before the game starts; an entry ending in `/` selects a whole directory.
    pub preload: Vec<String>,
    /// Bundle files the page has already downloaded and verified; they are not fetched again.
    pub preloaded: Vec<(String, Bytes)>,
    /// The `build_hash` the page was loaded from. When given, only a service worker holding this
    /// build selects the PWA backend.
    pub build: Option<String>,
    /// Upper limit for the preloaded bytes.
    pub budget_bytes: u64,
    pub concurrency: usize,
    /// The variables `env::var` will return.
    pub env: Vec<(String, String)>,
    /// Use exactly this storage (tests, settings screens); boot fails if it does not work.
    pub force_persistence: Option<Persistence>,
    /// Permit another storage when the one that holds the player's saves fails. Only set it after
    /// asking the player: the saves will appear empty.
    pub allow_fallback: bool,
    pub pwa_timeout_ms: u32,
}

impl BootConfig {
    pub fn new(game_id: impl Into<String>) -> Self {
        Self {
            game_id: game_id.into(),
            wasm_js: None,
            base_url: None,
            manifest: "asset-manifest.json".into(),
            preload: Vec::new(),
            preloaded: Vec::new(),
            build: None,
            budget_bytes: 64 << 20,
            concurrency: 4,
            env: Vec::new(),
            force_persistence: None,
            allow_fallback: false,
            pwa_timeout_ms: 2000,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub loaded_files: usize,
    pub total_files: usize,
    pub loaded_bytes: u64,
}

static BOOTED: Mutex<Option<(String, Mounts)>> = Mutex::new(None);

/// The stores as seen below a key prefix (the `root` of [`mount`](super::mount)).
struct Below {
    inner: Arc<dyn AssetStore>,
    root: Key,
}

impl Below {
    fn full(&self, key: &Key) -> Result<Key> {
        self.root.join(key.as_str())
    }
}

impl AssetStore for Below {
    fn get_bytes(&self, key: &Key) -> Result<Bytes> {
        self.inner.get_bytes(&self.full(key)?)
    }
    fn get_str(&self, key: &Key) -> Result<Arc<str>> {
        self.inner.get_str(&self.full(key)?)
    }
    fn list(&self, prefix: Option<&Key>) -> Result<Vec<Entry>> {
        let full = match prefix {
            Some(p) => self.full(p)?,
            None => self.root.clone(),
        };
        let strip = self.root.as_str().len() + 1;
        let entries = self.inner.list(Some(&full))?.into_iter();
        Ok(entries.filter_map(|e| Some(Entry { key: Key::parse(e.key.as_str().get(strip..)?).ok()?, size: e.size })).collect())
    }
    fn fetch(&self, key: &Key) -> Result<Request<Bytes>> {
        self.inner.fetch(&self.full(key)?)
    }
    fn stream(&self, key: &Key) -> Result<Box<dyn ByteStream>> {
        self.inner.stream(&self.full(key)?)
    }
}

pub(super) fn mount(game_id: &str, root: Option<&Path>) -> Result<Mounts> {
    let booted = lock_nb(&BOOTED).clone();
    let (booted_id, mut mounts) = booted.ok_or_else(|| Error::new(ErrorKind::NotReady, "fs.mount", "call fs::web::boot first"))?;
    if booted_id != game_id {
        return Err(Error::new(ErrorKind::NotReady, "fs.mount", format!("booted for {booted_id}, not {game_id}")));
    }
    if let Some(root) = root.filter(|r| !r.as_os_str().is_empty() && *r != Path::new(".")) {
        let root = root.to_str().ok_or_else(|| Error::new(ErrorKind::InvalidPath, "fs.mount", "root is not UTF-8"))?;
        mounts.assets = Arc::new(Below { inner: mounts.assets, root: Key::parse(root.trim_end_matches('/'))? });
    }
    Ok(mounts)
}

/// `namespace` is shared by the web and PWA backends, so installing keeps the saves.
async fn select_storage(config: &BootConfig, namespace: &str) -> Result<Persistence> {
    let record = format!("efe-storage:{namespace}");
    let remembered = match efeRemembered(&record).as_deref() {
        Some("opfs") => Some(Persistence::Opfs),
        Some("idb") => Some(Persistence::IndexedDb),
        _ => None,
    };
    let candidates: Vec<Persistence> = match (config.force_persistence, remembered) {
        (Some(forced), _) => vec![forced],
        (None, Some(kind)) if !config.allow_fallback => vec![kind],
        (None, Some(kind)) => vec![kind, Persistence::Opfs, Persistence::IndexedDb],
        (None, None) => vec![Persistence::Opfs, Persistence::IndexedDb],
    };
    let mut failure = None;
    for candidate in candidates {
        let Some(kind) = store_kind(candidate) else { return Ok(Persistence::Memory) };
        // Probed on the thread that will use it: the APIs differ between window and worker.
        let (done, result) = Request::pending();
        let probe_namespace = format!("{namespace}/user");
        web_rt::run("fs.probe", move || {
            wasm_bindgen_futures::spawn_local(async move {
                done.complete(efeStoreProbe(kind, &probe_namespace).await.map(drop).map_err(|e| js_error("fs.probe", e)));
            })
        })?;
        match result.await {
            Ok(()) => {}
            // A full store still holds the saves; writes will report the quota.
            Err(e) if e.kind == ErrorKind::QuotaExceeded && remembered == Some(candidate) => {}
            Err(e) => {
                log::warn!("storage {kind} is not usable: {e}");
                failure = Some(e);
                continue;
            }
        }
        if config.force_persistence.is_none() {
            efeRemember(&record, kind);
        }
        return Ok(candidate);
    }
    match failure {
        // Never show an empty save list where saves are known to exist.
        Some(e) if config.force_persistence.is_some() || (remembered.is_some() && !config.allow_fallback) => Err(e),
        _ => {
            log::warn!("no persistent storage: saves are lost when the page closes");
            Ok(Persistence::Memory)
        }
    }
}

async fn preload(assets: &WebAssets, keys: Vec<Key>, config: &BootConfig, progress: &mut impl FnMut(Progress)) -> Result<()> {
    let total_files = keys.len();
    let (mut loaded_files, mut loaded_bytes) = (0, 0);
    let mut keys = keys.into_iter();
    let mut running = VecDeque::new();
    loop {
        while running.len() < config.concurrency.max(1) {
            let Some(key) = keys.next() else { break };
            running.push_back(assets.fetch(&key)?);
        }
        let Some(request) = running.pop_front() else { return Ok(()) };
        loaded_bytes += request.await?.len() as u64;
        loaded_files += 1;
        if loaded_bytes > config.budget_bytes {
            let message = format!("preload exceeds the {} byte budget", config.budget_bytes);
            return Err(Error::new(ErrorKind::TooLarge, "fs.boot", message));
        }
        progress(Progress { loaded_files, total_files, loaded_bytes });
    }
}

/// Chooses the backend and storage, indexes the bundle and preloads the startup content.
pub async fn boot(config: BootConfig, mut progress: impl FnMut(Progress)) -> Result<Capabilities> {
    const OP: &str = "fs.boot";
    check_game_id(&config.game_id)?;
    if !thread::is_main_thread() {
        return Err(Error::new(ErrorKind::Unsupported, OP, "boot on the main thread"));
    }
    env::set_vars(config.env.iter().cloned());
    // Creates the main-thread queue now, so that pool workers can always reach it.
    web_rt::run_main(OP, || ())?;
    if let Some(path) = &config.wasm_js {
        thread::set_wasm_js(path);
        // Without isolation there is no shared memory for a worker to use.
        if cross_origin_isolated()
            && let Err(e) = web_rt::start_io_worker(IO_WORKER_TIMEOUT).await
        {
            log::warn!("no I/O worker, storage runs on the main thread: {e}");
        }
    }

    let base = efePageBase(config.base_url.as_deref().unwrap_or("")).map_err(|e| js_error(OP, e))?;
    let build = pwa::detect(config.pwa_timeout_ms, config.build.as_deref()).await?;
    let source = Source { base: base.clone(), cache: build.as_ref().map(|b| b.cache.clone()) };

    let manifest_url = super::browser::efeUrl(&base, &config.manifest).map_err(|e| js_error(OP, e))?;
    let manifest = efeManifest(&manifest_url, source.cache.as_deref()).await.map_err(|e| js_error(OP, e))?;
    let mut files = BTreeMap::new();
    if !manifest.is_null() {
        let manifest = js_sys::Array::from(&manifest);
        let hash = manifest.get(0).as_string().unwrap_or_default();
        if let Some(build) = build.as_ref().filter(|b| b.hash != hash) {
            let message = format!("the service worker serves build {} but its manifest says {hash}", build.hash);
            return Err(Error::new(ErrorKind::Integrity, OP, message));
        }
        for pair in js_sys::Array::from(&manifest.get(1)).iter() {
            let pair = js_sys::Array::from(&pair);
            let Some(path) = pair.get(0).as_string() else { continue };
            match Key::parse(&path) {
                Ok(key) => drop(files.insert(key, pair.get(1).as_string())),
                Err(e) => log::warn!("manifest entry skipped: {e}"),
            }
        }
    } else if build.is_some() {
        return Err(Error::new(ErrorKind::Integrity, OP, "the cached build has no manifest"));
    }
    if let Some((a, b)) = Key::case_collision(files.keys()) {
        return Err(Error::new(ErrorKind::InvalidData, OP, format!("{a} and {b} differ only in case")));
    }

    let mut wanted = Vec::new();
    for entry in &config.preload {
        match entry.strip_suffix('/') {
            Some(dir) => {
                let dir = Key::parse(dir)?;
                wanted.extend(files.keys().filter(|k| k.starts_with(&dir)).cloned());
            }
            None => {
                let key = Key::parse(entry)?;
                files.entry(key.clone()).or_insert(None);
                wanted.push(key);
            }
        }
    }
    wanted.sort();
    wanted.dedup();
    let mut preloaded = Vec::with_capacity(config.preloaded.len());
    for (path, bytes) in &config.preloaded {
        let key = Key::parse(path)?;
        files.entry(key.clone()).or_insert(None);
        preloaded.push((key, bytes.clone()));
    }
    let assets = WebAssets::new(source, files);
    for (key, bytes) in preloaded {
        assets.put(&key, bytes);
    }
    preload(&assets, wanted, &config, &mut progress).await?;

    let scope = js_sys::encode_uri_component(&base_path(&base)).as_string().unwrap_or_default();
    let namespace = format!("efe/{scope}/{}", config.game_id);
    let persistence = select_storage(&config, &namespace).await?;
    let (user, cache): (Arc<dyn UserStorage>, Arc<dyn UserStorage>) = match store_kind(persistence) {
        Some(kind) => {
            (Arc::new(WebStorage::new(kind, format!("{namespace}/user"))?), Arc::new(WebStorage::new(kind, format!("{namespace}/cache"))?))
        }
        None => (Arc::new(MemoryStorage::new()), Arc::new(MemoryStorage::new())),
    };
    let persisted = efePersisted().await.map_err(|e| js_error(OP, e))?.is_truthy();
    let capabilities = Capabilities {
        backend: if build.is_some() { Backend::Pwa } else { Backend::Web },
        persistence,
        offline_bundle: build.is_some(),
        eviction_protected: persisted && persistence != Persistence::Memory,
    };
    let mounts = Mounts { assets: Arc::new(assets), user, cache, capabilities };
    *lock_nb(&BOOTED) = Some((config.game_id, mounts));
    Ok(capabilities)
}

/// The path part of an absolute URL.
fn base_path(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    after_scheme.find('/').map_or_else(|| "/".into(), |i| after_scheme[i..].to_owned())
}

fn cross_origin_isolated() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &"crossOriginIsolated".into()).ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

fn options_config(options: &JsValue) -> Result<BootConfig> {
    let invalid = |name: &str| Error::new(ErrorKind::InvalidData, "fs.boot", format!("bad or missing option `{name}`"));
    let get = |name: &str| js_sys::Reflect::get(options, &name.into()).ok().filter(|v| !v.is_undefined() && !v.is_null());
    let string = |name: &str| get(name).map(|v| v.as_string().ok_or_else(|| invalid(name))).transpose();
    let number = |name: &str| get(name).map(|v| v.as_f64().ok_or_else(|| invalid(name))).transpose();

    let mut config = BootConfig::new(string("gameId")?.ok_or_else(|| invalid("gameId"))?);
    config.wasm_js = string("wasmJsPath")?;
    config.base_url = string("baseUrl")?;
    if let Some(manifest) = string("manifest")? {
        config.manifest = manifest;
    }
    if let Some(list) = get("preload") {
        let list = list.dyn_into::<js_sys::Array>().map_err(|_| invalid("preload"))?;
        config.preload = list.iter().map(|v| v.as_string().ok_or_else(|| invalid("preload"))).collect::<Result<_>>()?;
    }
    if let Some(bytes) = number("budgetBytes")? {
        config.budget_bytes = bytes as u64;
    }
    if let Some(n) = number("concurrency")? {
        config.concurrency = n as usize;
    }
    config.build = string("build")?;
    if let Some(map) = get("preloaded") {
        let map = map.dyn_into::<js_sys::Map>().map_err(|_| invalid("preloaded"))?;
        for entry in map.entries().into_iter() {
            let pair = js_sys::Array::from(&entry.map_err(|_| invalid("preloaded"))?);
            let path = pair.get(0).as_string().ok_or_else(|| invalid("preloaded"))?;
            let data = pair.get(1).dyn_into::<js_sys::Uint8Array>().map_err(|_| invalid("preloaded"))?;
            config.preloaded.push((path, data.to_vec().into()));
        }
    }
    if let Some(vars) = get("env") {
        let vars = vars.dyn_into::<js_sys::Object>().map_err(|_| invalid("env"))?;
        for pair in js_sys::Object::entries(&vars).iter() {
            let pair = js_sys::Array::from(&pair);
            let name = pair.get(0).as_string().ok_or_else(|| invalid("env"))?;
            config.env.push((name, pair.get(1).as_string().ok_or_else(|| invalid("env"))?));
        }
    }
    config.force_persistence = match string("persistence")?.as_deref() {
        None => None,
        Some("opfs") => Some(Persistence::Opfs),
        Some("indexeddb") => Some(Persistence::IndexedDb),
        Some("memory") => Some(Persistence::Memory),
        Some(_) => return Err(invalid("persistence")),
    };
    config.allow_fallback = get("allowFallback").is_some_and(|v| v.is_truthy());
    if let Some(ms) = number("pwaTimeoutMs")? {
        config.pwa_timeout_ms = ms as u32;
    }
    Ok(config)
}

fn to_js_error(error: Error) -> JsValue {
    let js = js_sys::Error::new(&error.to_string());
    js.set_name(&format!("{:?}", error.kind));
    js.into()
}

/// [`boot`] for `main.js`. `options`: `{gameId, wasmJsPath, baseUrl, manifest, preload, preloaded,
/// build, budgetBytes, concurrency, env, persistence, allowFallback, pwaTimeoutMs}` (only `gameId`
/// is required). `preloaded` is a `Map<path, Uint8Array>`.
/// Resolves to `{backend, persistence, offlineBundle, evictionProtected}`; rejects with an `Error`
/// whose `name` is the [`ErrorKind`].
#[wasm_bindgen(js_name = efePlatformBoot)]
pub async fn boot_js(options: JsValue, on_progress: Option<js_sys::Function>) -> std::result::Result<JsValue, JsValue> {
    let config = options_config(&options).map_err(to_js_error)?;
    let capabilities = boot(config, |p| {
        if let Some(f) = &on_progress {
            let _ =
                f.call3(&JsValue::NULL, &(p.loaded_files as f64).into(), &(p.total_files as f64).into(), &(p.loaded_bytes as f64).into());
        }
    })
    .await
    .map_err(to_js_error)?;
    let out = js_sys::Object::new();
    let set = |name: &str, value: JsValue| drop(js_sys::Reflect::set(&out, &name.into(), &value));
    set("backend", format!("{:?}", capabilities.backend).into());
    set("persistence", format!("{:?}", capabilities.persistence).into());
    set("offlineBundle", capabilities.offline_bundle.into());
    set("evictionProtected", capabilities.eviction_protected.into());
    Ok(out.into())
}

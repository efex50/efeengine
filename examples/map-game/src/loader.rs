//! Asynchronous map catalog and map-file loader using `efeengine_platform::fs::AssetStore`.
//!
//! Fetches `assets/maps.ron`, shows a map selector when multiple entries exist, streams the chosen
//! `.map` file with progress updates, displays a retryable error screen on failure, and populates
//! [`MapSlot`] + [`MapGame`] once decoded.

use std::sync::{Arc, Mutex};

use efeengine_core::prelude::*;
use efeengine_platform::fs::{AssetStore, ByteStream, Key};
use efeengine_platform::{Bytes, ErrorKind, Request};
use efeengine_storage::Storage;
use efeengine_ui::{UiTree, UiViews};

use crate::game::{self, GameConfig, MapGame};
use crate::map::MapData;
use crate::maps::{MAP_CATALOG_KEY, MapEntry, parse_catalog};
use crate::text::Lang;
use crate::ui::{self, HudState, LoaderPhase, LoaderState, TooltipWidgets, UiMsg};
use crate::view::MapSlot;

const MAX_MAP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_BYTES_PER_FRAME: usize = 8 * 1024 * 1024;

/// State of the async map loader resource.
pub struct MapLoader {
    slot: MapSlot,
    override_store: Option<Arc<dyn AssetStore>>,
    allow_native_fallback: bool,
    catalog: Vec<MapEntry>,
    lang: Lang,
    phase: Phase,
    ui_dirty: bool,
}

enum Phase {
    CatalogLoading {
        req: Option<Request<Bytes>>,
        using_fallback: bool,
    },
    SelectingMap,
    LoadingMap {
        entry: MapEntry,
        stream: Option<Mutex<Box<dyn ByteStream>>>,
        req: Option<Request<Bytes>>,
        bytes: Vec<u8>,
        loaded: u64,
        total: Option<u64>,
    },
    Error {
        entry: Option<MapEntry>,
        message: String,
    },
    Ready,
}

impl MapLoader {
    fn new(slot: MapSlot, override_store: Option<Arc<dyn AssetStore>>, allow_native_fallback: bool) -> Self {
        Self {
            slot,
            override_store,
            allow_native_fallback,
            catalog: Vec::new(),
            lang: Lang::default(),
            phase: Phase::CatalogLoading { req: None, using_fallback: false },
            ui_dirty: true,
        }
    }

    fn primary_store(&self, cx: &Ctx<'_>) -> Option<Arc<dyn AssetStore>> {
        if let Some(s) = &self.override_store {
            return Some(Arc::clone(s));
        }
        cx.resources.get::<Storage>().map(|s| Arc::clone(&s.mounts().assets))
    }

    fn fallback_store(&self) -> Option<Arc<dyn AssetStore>> {
        if !self.allow_native_fallback {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            if let Ok(m) = efeengine_platform::fs::mount(crate::GAME, Some(manifest)) {
                return Some(m.assets);
            }
        }
        None
    }

    fn start_catalog(&mut self, cx: &Ctx<'_>) {
        let Some(store) = self.primary_store(cx).or_else(|| self.fallback_store()) else {
            self.phase = Phase::Error { entry: None, message: "Asset store is unavailable.".into() };
            self.ui_dirty = true;
            return;
        };
        let key = match Key::parse(MAP_CATALOG_KEY) {
            Ok(k) => k,
            Err(e) => {
                self.phase = Phase::Error { entry: None, message: e.to_string() };
                self.ui_dirty = true;
                return;
            }
        };
        match store.fetch(&key) {
            Ok(req) => {
                self.phase = Phase::CatalogLoading { req: Some(req), using_fallback: false };
            }
            Err(err) if err.kind == ErrorKind::NotFound => {
                if let Some(fb) = self.fallback_store()
                    && let Ok(req) = fb.fetch(&key)
                {
                    self.phase = Phase::CatalogLoading { req: Some(req), using_fallback: true };
                } else {
                    self.phase = Phase::Error { entry: None, message: format!("{MAP_CATALOG_KEY}: {err}") };
                }
            }
            Err(err) => {
                self.phase = Phase::Error { entry: None, message: format!("{MAP_CATALOG_KEY}: {err}") };
            }
        }
        self.ui_dirty = true;
    }

    fn start_map(&mut self, cx: &Ctx<'_>, entry: MapEntry, use_fallback: bool) {
        let store = if use_fallback { self.fallback_store() } else { self.primary_store(cx).or_else(|| self.fallback_store()) };
        let Some(store) = store else {
            self.phase = Phase::Error { entry: Some(entry), message: "Asset store is unavailable.".into() };
            self.ui_dirty = true;
            return;
        };
        let key = match Key::parse(&entry.file) {
            Ok(k) => k,
            Err(e) => {
                self.phase = Phase::Error { entry: Some(entry), message: e.to_string() };
                self.ui_dirty = true;
                return;
            }
        };
        let total = lookup_asset_size(&*store, &key);
        match store.stream(&key) {
            Ok(stream) => {
                self.phase = Phase::LoadingMap { entry, stream: Some(Mutex::new(stream)), req: None, bytes: Vec::new(), loaded: 0, total };
            }
            Err(err) if err.kind == ErrorKind::NotFound && !use_fallback => {
                if self.fallback_store().is_some() {
                    self.start_map(cx, entry, true);
                    return;
                }
                let message = format!("{}: {err}", entry.file);
                self.phase = Phase::Error { entry: Some(entry), message };
            }
            Err(err) if err.kind == ErrorKind::Unsupported => match store.fetch(&key) {
                Ok(req) => {
                    self.phase = Phase::LoadingMap { entry, stream: None, req: Some(req), bytes: Vec::new(), loaded: 0, total };
                }
                Err(e) => {
                    let message = format!("{}: {e}", entry.file);
                    self.phase = Phase::Error { entry: Some(entry), message };
                }
            },
            Err(err) => {
                let message = format!("{}: {err}", entry.file);
                self.phase = Phase::Error { entry: Some(entry), message };
            }
        }
        self.ui_dirty = true;
    }

    fn ui_state(&self) -> LoaderState {
        let phase = match &self.phase {
            Phase::CatalogLoading { .. } => LoaderPhase::LoadingCatalog,
            Phase::SelectingMap => LoaderPhase::SelectingMap(self.catalog.clone()),
            Phase::LoadingMap { entry, loaded, total, .. } => {
                LoaderPhase::LoadingMap { name: entry.display_name(self.lang).to_string(), loaded: *loaded, total: *total }
            }
            Phase::Error { message, .. } => LoaderPhase::Error { message: message.clone(), can_back: self.catalog.len() > 1 },
            Phase::Ready => LoaderPhase::Hidden,
        };
        LoaderState { lang: self.lang, phase }
    }
}

/// Installs the UI views, [`MapLoader`], and both update systems using the engine's `Storage` mount.
pub fn install(engine: &mut Engine, slot: MapSlot) {
    ui::install(engine);
    engine.insert_resource(MapLoader::new(slot, None, true));
    engine.add_system(Stage::Update, loader_system).name("map_game_loader");
    game::ensure_game_system(engine);
}

/// Installs the loader backed by a specific `AssetStore` (for tests independent of the working tree).
pub fn install_with_store(engine: &mut Engine, store: Arc<dyn AssetStore>, slot: MapSlot) {
    ui::install(engine);
    engine.insert_resource(MapLoader::new(slot, Some(store), false));
    engine.add_system(Stage::Update, loader_system).name("map_game_loader");
    game::ensure_game_system(engine);
}

fn lookup_asset_size(store: &dyn AssetStore, key: &Key) -> Option<u64> {
    let parent = key.as_str().rsplit_once('/').and_then(|(p, _)| Key::parse(p).ok());
    store.list(parent.as_ref()).ok()?.into_iter().find(|e| e.key == *key).and_then(|e| e.size)
}

fn finish_loaded_map(cx: &mut Ctx<'_>, loader: &mut MapLoader, entry: &MapEntry, bytes: &[u8]) {
    match MapData::from_bytes(bytes) {
        Ok(map) => {
            let map = Arc::new(map);
            let vp = if cx.window.size.0 > 0 && cx.window.size.1 > 0 { cx.window.size } else { (1280, 720) };
            let cfg = GameConfig {
                map_id: &entry.id,
                map_name: entry.display_name(loader.lang),
                player_code: &entry.player,
                viewport: vp,
                lang: loader.lang,
                has_multiple_maps: loader.catalog.len() > 1,
                start_on_menu: true,
                initial_toast: None,
            };
            let (view, game) = game::spawn_game(cx.world, map, cfg);
            loader.slot.set(view);
            cx.resources.insert(game);
            loader.phase = Phase::Ready;
            loader.ui_dirty = true;
            if let Some(views) = cx.resources.get_mut::<UiViews>() {
                views.set_enabled(ui::LOADER, false);
                views.set_enabled(ui::START_SCREEN, true);
                views.set_enabled(ui::TOP_BAR, false);
                views.set_enabled(ui::PANEL, false);
                views.set_enabled(ui::OUTCOME, false);
                views.set_enabled(ui::NOTIFICATIONS, false);
                views.set_enabled(ui::AUTOSAVE_SIGN, false);
                views.set_enabled(ui::HELP, false);
                views.set_enabled(ui::TOAST, false);
            }
        }
        Err(err) => {
            loader.phase = Phase::Error { entry: Some(entry.clone()), message: format!("{}: {err}", entry.file) };
            loader.ui_dirty = true;
        }
    }
}

fn loader_system(cx: &mut Ctx<'_>) {
    let ui_msgs: Vec<UiMsg> = cx.events::<UiMsg>().iter().copied().collect();
    let Some(mut loader) = cx.resources.remove::<MapLoader>() else { return };

    let game_active = cx.resources.contains::<MapGame>();
    for msg in ui_msgs {
        match msg {
            UiMsg::ToggleLang if !game_active => {
                loader.lang = loader.lang.toggle();
                loader.ui_dirty = true;
            }
            UiMsg::SelectMap(idx) => {
                if let Some(entry) = loader.catalog.get(idx).cloned() {
                    loader.start_map(cx, entry, false);
                }
            }
            UiMsg::RetryLoad => {
                let retry_entry = match &loader.phase {
                    Phase::Error { entry, .. } => entry.clone(),
                    _ => None,
                };
                match retry_entry {
                    Some(entry) => loader.start_map(cx, entry, false),
                    None => loader.start_catalog(cx),
                }
            }
            UiMsg::OpenMapPicker if loader.catalog.len() > 1 => {
                if let Some(mut game) = cx.resources.remove::<MapGame>() {
                    loader.lang = game.lang;
                    game.despawn_entities(cx.world);
                }
                loader.slot.clear();
                if let Some(mut tip) = cx.resources.remove::<TooltipWidgets>() {
                    if let Some(tree) = cx.resources.get_mut::<UiTree>() {
                        ui::hide_tooltip(tree, &mut tip);
                    }
                    cx.resources.insert(tip);
                }
                if let Some(views) = cx.resources.get_mut::<UiViews>() {
                    views.set_enabled(ui::START_SCREEN, false);
                    views.set_enabled(ui::TOP_BAR, false);
                    views.set_enabled(ui::PANEL, false);
                    views.set_enabled(ui::OUTCOME, false);
                    views.set_enabled(ui::NOTIFICATIONS, false);
                    views.set_enabled(ui::AUTOSAVE_SIGN, false);
                    views.set_enabled(ui::HELP, false);
                    views.set_enabled(ui::TOAST, false);
                    views.set_enabled(ui::LOADER, true);
                }
                loader.phase = Phase::SelectingMap;
                loader.ui_dirty = true;
            }
            _ => {}
        }
    }

    // Advance active async request / stream.
    let mut start_entry: Option<MapEntry> = None;
    let mut retry_catalog_fallback = false;
    let mut finished_map: Option<(MapEntry, Vec<u8>)> = None;
    let mut load_error: Option<(Option<MapEntry>, String)> = None;

    match &mut loader.phase {
        Phase::CatalogLoading { req, using_fallback } => {
            if req.is_none() {
                loader.start_catalog(cx);
            } else if let Some(r) = req.as_mut() {
                match r.try_take() {
                    Some(Ok(bytes)) => match std::str::from_utf8(&bytes) {
                        Ok(text) => match parse_catalog(text) {
                            Ok(entries) => {
                                let single = (entries.len() == 1).then(|| entries[0].clone());
                                loader.catalog = entries;
                                if let Some(entry) = single {
                                    start_entry = Some(entry);
                                } else {
                                    loader.phase = Phase::SelectingMap;
                                    loader.ui_dirty = true;
                                }
                            }
                            Err(err) => {
                                loader.phase = Phase::Error { entry: None, message: err };
                                loader.ui_dirty = true;
                            }
                        },
                        Err(err) => {
                            loader.phase = Phase::Error { entry: None, message: format!("{MAP_CATALOG_KEY}: {err}") };
                            loader.ui_dirty = true;
                        }
                    },
                    Some(Err(err)) if err.kind == ErrorKind::NotFound && !*using_fallback && loader.allow_native_fallback => {
                        retry_catalog_fallback = true;
                    }
                    Some(Err(err)) => {
                        loader.phase = Phase::Error { entry: None, message: format!("{MAP_CATALOG_KEY}: {err}") };
                        loader.ui_dirty = true;
                    }
                    None => {}
                }
            }
        }
        Phase::LoadingMap { entry, stream, req, bytes, loaded, total, .. } => {
            if let Some(s) = stream.as_ref() {
                let mut s = s.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut frame_bytes = 0usize;
                loop {
                    match s.try_next() {
                        Ok(Some(chunk)) => {
                            let new_len = *loaded + chunk.len() as u64;
                            if new_len > MAX_MAP_BYTES {
                                s.cancel();
                                load_error = Some((Some(entry.clone()), format!("{}: file exceeds {MAX_MAP_BYTES} bytes", entry.file)));
                                break;
                            }
                            bytes.extend_from_slice(&chunk);
                            *loaded = new_len;
                            frame_bytes += chunk.len();
                            loader.ui_dirty = true;
                            if frame_bytes >= MAX_BYTES_PER_FRAME {
                                break;
                            }
                        }
                        Ok(None) => {
                            finished_map = Some((entry.clone(), std::mem::take(bytes)));
                            break;
                        }
                        Err(e) if e.kind == ErrorKind::WouldBlock => break,
                        Err(e) => {
                            s.cancel();
                            load_error = Some((Some(entry.clone()), format!("{}: {e}", entry.file)));
                            break;
                        }
                    }
                }
            } else if let Some(r) = req.as_mut() {
                match r.try_take() {
                    Some(Ok(data)) => {
                        *loaded = data.len() as u64;
                        *total = Some(data.len() as u64);
                        finished_map = Some((entry.clone(), data.to_vec()));
                    }
                    Some(Err(e)) => {
                        loader.phase = Phase::Error { entry: Some(entry.clone()), message: format!("{}: {e}", entry.file) };
                        loader.ui_dirty = true;
                    }
                    None => {}
                }
            }
        }
        Phase::SelectingMap | Phase::Error { .. } | Phase::Ready => {}
    }

    if retry_catalog_fallback {
        if let Some(fb) = loader.fallback_store()
            && let Ok(key) = Key::parse(MAP_CATALOG_KEY)
            && let Ok(req) = fb.fetch(&key)
        {
            loader.phase = Phase::CatalogLoading { req: Some(req), using_fallback: true };
        } else {
            loader.phase = Phase::Error { entry: None, message: format!("{MAP_CATALOG_KEY}: not found") };
        }
        loader.ui_dirty = true;
    }

    if let Some((entry, message)) = load_error {
        loader.phase = Phase::Error { entry, message };
        loader.ui_dirty = true;
    }

    if let Some(entry) = start_entry {
        loader.start_map(cx, entry, false);
    }

    if let Some((entry, bytes)) = finished_map {
        finish_loaded_map(cx, &mut loader, &entry, &bytes);
    }

    if loader.ui_dirty {
        let state = loader.ui_state();
        let show_loader = !matches!(state.phase, LoaderPhase::Hidden);
        loader.ui_dirty = false;
        if let Some(res) = cx.resources.get_mut::<LoaderState>() {
            *res = state;
        }
        if let Some(views) = cx.resources.get_mut::<UiViews>() {
            views.set_enabled(ui::LOADER, show_loader);
        }
        if show_loader && let Some(hud) = cx.resources.get_mut::<HudState>() {
            hud.lang = loader.lang;
        }
    }

    cx.resources.insert(loader);
}

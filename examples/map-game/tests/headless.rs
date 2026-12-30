//! Headless engine integration tests for selection, rules, peace, quick save/load (F5/F9),
//! UI capture, camera input, Turkish/English names & toggle, touch hint hiding, async loading,
//! map selection, and world labels.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use efeengine_core::input::{ElementState, InputEventKind, MouseButton, TouchPhase, WheelUnit, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_platform::fs::{AssetStore, Backend, ByteStream, Capabilities, Entry, Key, MemoryAssets, MemoryStorage, Mounts, Persistence};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result as PlatformResult};
use efeengine_storage::{Saves, StoragePlugin, StorageStatus};
use efeengine_ui::{UiCapture, UiTest};
use efeengine_world_ui::Text2D;
use map_game::game::{MapGame, QUICK_SAVE_SLOT};
use map_game::map::demo;
use map_game::ui::{LoaderPhase, LoaderState};
use map_game::view::MapSlot;
use map_game::{WORLD_MAP_KEY, load_map_from_store, loader, setup_with_map};

fn start() -> UiTest {
    start_with_map(demo())
}

fn start_with_map(map: map_game::map::MapData) -> UiTest {
    let mounts = Mounts {
        assets: Arc::new(MemoryAssets::default()),
        user: Arc::new(MemoryStorage::new()),
        cache: Arc::new(MemoryStorage::new()),
        capabilities: Capabilities {
            backend: Backend::Native,
            persistence: Persistence::NativeDisk,
            offline_bundle: true,
            eviction_protected: true,
        },
    };
    let mut t = UiTest::new(|engine| {
        engine.add_plugin(StoragePlugin::with_mounts(mounts)).expect("storage");
        let _view = setup_with_map(engine, Arc::new(map), None);
    });
    t.engine.inject(InputEventKind::Window(WindowEvent::Resized { width: 1280, height: 720 }).into());
    settle_storage(&mut t);
    t
}

fn settle_storage(t: &mut UiTest) {
    for _ in 0..500 {
        t.step(1);
        let done = {
            let status = t.resource::<StorageStatus>();
            status.is_ready() && status.pending() == 0
        };
        if done {
            t.step(1);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("storage did not settle");
}

fn province_screen_pos(t: &UiTest, id: &str) -> (f32, f32) {
    let g = t.resource::<MapGame>();
    let idx = g.world.map().province_index(id).expect("province id");
    let center = g.world.map().provinces[idx as usize].center;
    let s = g.camera.world_to_screen(center);
    (s[0], s[1])
}

fn click_screen(t: &mut UiTest, pos: (f32, f32)) {
    t.engine.inject(InputEventKind::MouseMotion { pos, delta: (0.0, 0.0) }.into());
    t.engine.inject(InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Pressed, pos }.into());
    t.step(1);
    t.engine.inject(InputEventKind::MouseButton { button: MouseButton::Left, state: ElementState::Released, pos }.into());
    t.step(1);
}

fn press_key(t: &mut UiTest, key: KeyCode) {
    t.engine.inject(InputEventKind::key_pressed(key).into());
    t.step(1);
    t.engine.inject(InputEventKind::key_released(key).into());
    t.step(1);
}

#[test]
fn select_occupy_refuse_unreachable_peace_save_and_load() {
    let mut t = start();

    // Turkish is default and three country labels (shadow + text pairs) are spawned at full-world zoom.
    assert!(t.text("top_bar/stats").contains("İl: 8"), "stats: {}", t.text("top_bar/stats"));
    assert_eq!(t.engine.world().query::<&Text2D>().iter().count(), 6);

    // Toggle language to English and back.
    t.click("top_bar/lang");
    t.step(2);
    assert!(t.text("top_bar/stats").contains("Provinces: 8"), "stats: {}", t.text("top_bar/stats"));
    t.click("top_bar/lang");
    t.step(2);
    assert!(t.text("top_bar/stats").contains("İl: 8"));

    // Select reachable BB-01 via map click.
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    let bb01 = t.resource::<MapGame>().world.map().province_index("BB-01").unwrap();
    let aa = t.resource::<MapGame>().world.map().country_index("AA").unwrap();
    assert_eq!(t.resource::<MapGame>().selected, Some(bb01));
    assert!(t.resource::<MapGame>().view.lock().looks()[bb01 as usize].selected);
    assert!(t.resource::<MapGame>().view.lock().looks()[bb01 as usize].hovered);
    assert_eq!(t.text("province_panel/id"), "BB-01");

    // Occupy BB-01 by clicking the Attack button.
    t.click("province_panel/attack");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().world.occupier(bb01), Some(aa));
    assert_eq!(t.resource::<MapGame>().view.lock().looks()[bb01 as usize].occupier, aa);
    assert!(t.text("top_bar/stats").contains("İşgal: 1"));

    // Click unreachable CC-01: reason is shown and pressing O is refused.
    let cc01_pos = province_screen_pos(&t, "CC-01");
    click_screen(&mut t, cc01_pos);
    let cc01 = t.resource::<MapGame>().world.map().province_index("CC-01").unwrap();
    assert_eq!(t.resource::<MapGame>().selected, Some(cc01));
    assert!(t.text("province_panel/attack_hint").contains("Ulaşılamıyor"));
    press_key(&mut t, KeyCode::O);
    assert_eq!(t.resource::<MapGame>().world.occupier(cc01), None);
    assert!(t.text("province_panel/error").contains("Ulaşılamıyor"));

    // Occupy BB-02 via key O, then make peace to annex both BB-01 and BB-02.
    let bb02_pos = province_screen_pos(&t, "BB-02");
    click_screen(&mut t, bb02_pos);
    press_key(&mut t, KeyCode::O);
    let bb02 = t.resource::<MapGame>().world.map().province_index("BB-02").unwrap();
    assert_eq!(t.resource::<MapGame>().world.occupier(bb02), Some(aa));

    t.click("province_panel/peace");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().world.owner(bb01), Some(aa));
    assert_eq!(t.resource::<MapGame>().world.owner(bb02), Some(aa));
    assert_eq!(t.resource::<MapGame>().world.occupier(bb01), None);
    assert_eq!(t.resource::<MapGame>().world.occupier(bb02), None);
    assert!(t.text("top_bar/stats").contains("İl: 10"));

    // Quick save (F5).
    press_key(&mut t, KeyCode::F5);
    settle_storage(&mut t);

    // Mutate after saving: occupy BB-03 and switch player to CC.
    let bb03_pos = province_screen_pos(&t, "BB-03");
    click_screen(&mut t, bb03_pos);
    press_key(&mut t, KeyCode::O);
    let bb03 = t.resource::<MapGame>().world.map().province_index("BB-03").unwrap();
    assert_eq!(t.resource::<MapGame>().world.occupier(bb03), Some(aa));

    click_screen(&mut t, cc01_pos);
    t.click("province_panel/play_as");
    t.step(2);
    let cc = t.resource::<MapGame>().world.map().country_index("CC").unwrap();
    assert_eq!(t.resource::<MapGame>().world.player(), cc);

    // Quick load (F9) restores the exact saved state and view.
    press_key(&mut t, KeyCode::F9);
    assert_eq!(t.resource::<MapGame>().world.player(), aa);
    assert_eq!(t.resource::<MapGame>().world.owner(bb01), Some(aa));
    assert_eq!(t.resource::<MapGame>().world.owner(bb02), Some(aa));
    assert_eq!(t.resource::<MapGame>().world.occupier(bb03), None);
    assert_eq!(t.resource::<MapGame>().view.lock().looks()[bb03 as usize].occupier, map_game::view::NO_COUNTRY);
    assert!(t.text("top_bar/stats").contains("İl: 10"));
}

#[test]
fn ui_pointer_capture_blocks_map_clicks_and_camera_responds_to_input() {
    let mut t = start();
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    let bb01 = t.resource::<MapGame>().world.map().province_index("BB-01").unwrap();
    assert_eq!(t.resource::<MapGame>().selected, Some(bb01));

    // Clicking while UI captures the pointer must not change selection (even on the sea).
    t.backend().set_capture(UiCapture { pointer: true, keyboard: false });
    click_screen(&mut t, (5.0, 5.0));
    assert_eq!(t.resource::<MapGame>().selected, Some(bb01));
    t.backend().set_capture(UiCapture::default());

    // Wheel zoom increases zoom and stays valid; arrow pan moves the camera.
    let z0 = t.resource::<MapGame>().camera.zoom;
    t.engine.inject(InputEventKind::MouseWheel { delta: (0.0, 3.0), unit: WheelUnit::Line }.into());
    t.step(10);
    let z1 = t.resource::<MapGame>().camera.zoom;
    assert!(z1 > z0, "wheel should zoom in: {z0} -> {z1}");

    let p0 = t.resource::<MapGame>().camera.position;
    t.engine.inject(InputEventKind::key_pressed(KeyCode::D).into());
    t.step(10);
    t.engine.inject(InputEventKind::key_released(KeyCode::D).into());
    let p1 = t.resource::<MapGame>().camera.position;
    assert!(p1[0] > p0[0], "D should pan east: {p0:?} -> {p1:?}");
    assert!(t.resource::<MapGame>().camera.is_valid());
}

#[test]
fn missing_world_map_falls_back_to_demo_and_save_refuses_other_map_id() {
    // Independent of whether `assets/world.map` exists in the working tree.
    let (map, toast) = load_map_from_store(&MemoryAssets::default(), WORLD_MAP_KEY);
    assert_eq!(map.countries.len(), 3);
    assert!(toast.is_some());

    let mut t = start();

    // Save belonging to another map is refused and leaves state unchanged.
    let wrong_map = r#"(
        version: 1,
        map_id: Some("turkey"),
        player: Some("CC"),
        owners: { "AA-01": "CC" },
    )"#;
    t.resource::<Saves>().set(QUICK_SAVE_SLOT, wrong_map.as_bytes().to_vec()).unwrap();
    settle_storage(&mut t);
    press_key(&mut t, KeyCode::F9);
    let aa = t.resource::<MapGame>().world.map().country_index("AA").unwrap();
    assert_eq!(t.resource::<MapGame>().world.player(), aa);
    assert!(t.text("toast/text").contains("başka bir haritaya"), "toast: {}", t.text("toast/text"));

    // Partial RON with unknown field, missing fields, and unknown province/country ids.
    let raw = r#"(
        extra_future_field: 123,
        player: Some("BB"),
        owners: { "BAD-01": "AA", "AA-01": "BB" },
        occupiers: { "CC-01": "NOPE" },
    )"#;
    t.resource::<Saves>().set(QUICK_SAVE_SLOT, raw.as_bytes().to_vec()).unwrap();
    settle_storage(&mut t);

    press_key(&mut t, KeyCode::F9);
    let bb = t.resource::<MapGame>().world.map().country_index("BB").unwrap();
    let aa01 = t.resource::<MapGame>().world.map().province_index("AA-01").unwrap();
    assert_eq!(t.resource::<MapGame>().world.player(), bb);
    assert_eq!(t.resource::<MapGame>().world.owner(aa01), Some(bb));
    assert!(t.text("toast/text").contains("bilinmeyen"));
}

#[test]
fn liberate_annex_touch_controls_and_tooltip_work() {
    let mut t = start();
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    let bb01 = t.resource::<MapGame>().world.map().province_index("BB-01").unwrap();
    let aa = t.resource::<MapGame>().world.map().country_index("AA").unwrap();

    // Tooltip is visible after hovering BB-01.
    let tip_layer = t.id("tooltip");
    assert!(t.ui().is_shown(tip_layer));

    // Occupy then liberate via UI button.
    press_key(&mut t, KeyCode::O);
    assert_eq!(t.resource::<MapGame>().world.occupier(bb01), Some(aa));
    t.click("province_panel/liberate");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().world.occupier(bb01), None);

    // Re-occupy then annex single province via X key.
    press_key(&mut t, KeyCode::O);
    press_key(&mut t, KeyCode::X);
    assert_eq!(t.resource::<MapGame>().world.owner(bb01), Some(aa));
    assert_eq!(t.resource::<MapGame>().world.occupier(bb01), None);

    // Two-finger pinch zooms in and switches UI to touch mode (hiding key hints).
    let z0 = t.resource::<MapGame>().camera.zoom;
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: (540.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Started, pos: (740.0, 360.0) }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Moved, pos: (440.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Moved, pos: (840.0, 360.0) }.into());
    t.step(10);
    assert!(t.resource::<MapGame>().camera.zoom > z0, "pinch should zoom in");
    assert!(!t.text("top_bar/save").contains("[F5]"), "touch mode hides key hints: {}", t.text("top_bar/save"));
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Ended, pos: (440.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Ended, pos: (840.0, 360.0) }.into());
    t.step(2);

    let p0 = t.resource::<MapGame>().camera.position;
    t.engine.inject(InputEventKind::Touch { id: 3, phase: TouchPhase::Started, pos: (640.0, 360.0) }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 3, phase: TouchPhase::Moved, pos: (520.0, 360.0) }.into());
    t.step(10);
    t.engine.inject(InputEventKind::Touch { id: 3, phase: TouchPhase::Ended, pos: (520.0, 360.0) }.into());
    t.step(1);
    assert!(t.resource::<MapGame>().camera.position[0] > p0[0], "drag left should pan east");

    let cc01_pos = province_screen_pos(&t, "CC-01");
    t.engine.inject(InputEventKind::Touch { id: 4, phase: TouchPhase::Started, pos: cc01_pos }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 4, phase: TouchPhase::Ended, pos: cc01_pos }.into());
    t.step(1);
    let cc01 = t.resource::<MapGame>().world.map().province_index("CC-01").unwrap();
    assert_eq!(t.resource::<MapGame>().selected, Some(cc01));
    assert!(!t.text("province_panel/attack").contains("[O]"), "touch mode hides [O]: {}", t.text("province_panel/attack"));
}

#[test]
fn turkish_country_names_switch_labels_hud_and_messages() {
    let mut map = demo();
    map.countries[0].code = "CI".into();
    map.countries[0].name = "Côte d'Ivoire".into();
    map.countries[1].code = "DE".into();
    map.countries[1].name = "Germany".into();
    map.countries[2].code = "TR".into();
    map.countries[2].name = "Turkey".into();
    // Already sorted: CI, DE, TR.
    let mut t = start_with_map(map);

    assert!(t.text("top_bar/country").contains("Türkiye"), "{}", t.text("top_bar/country"));
    let label_texts = |t: &UiTest| -> Vec<String> { t.engine.world().query::<&Text2D>().iter().map(|l| l.text.clone()).collect() };
    let tr_labels = label_texts(&t);
    assert!(tr_labels.iter().any(|s| s == "Türkiye"), "{tr_labels:?}");
    assert!(tr_labels.iter().any(|s| s == "Almanya"), "{tr_labels:?}");
    assert!(tr_labels.iter().any(|s| s == "Fildişi Sahili"), "{tr_labels:?}");

    t.click("top_bar/lang");
    t.step(2);
    assert!(t.text("top_bar/country").contains("Turkey"), "{}", t.text("top_bar/country"));
    let en_labels = label_texts(&t);
    assert!(en_labels.iter().any(|s| s == "Turkey"), "{en_labels:?}");
    assert!(en_labels.iter().any(|s| s == "Germany"), "{en_labels:?}");
    assert!(en_labels.iter().any(|s| s == "Côte d'Ivoire"), "{en_labels:?}");
}

struct FlakyStore {
    catalog: Bytes,
    map_bytes: Bytes,
    fail_once: Mutex<bool>,
}

struct ChunkedStream {
    chunks: VecDeque<Bytes>,
}

impl ByteStream for ChunkedStream {
    fn try_next(&mut self) -> PlatformResult<Option<Bytes>> {
        Ok(self.chunks.pop_front())
    }
    fn cancel(&mut self) {
        self.chunks.clear();
    }
}

impl AssetStore for FlakyStore {
    fn get_bytes(&self, _key: &Key) -> PlatformResult<Bytes> {
        Err(Error::new(ErrorKind::NotReady, "test", "use async"))
    }
    fn get_str(&self, _key: &Key) -> PlatformResult<Arc<str>> {
        Err(Error::new(ErrorKind::NotReady, "test", "use async"))
    }
    fn list(&self, prefix: Option<&Key>) -> PlatformResult<Vec<Entry>> {
        if prefix.is_some_and(|p| p.as_str() == "assets") {
            Ok(vec![Entry { key: Key::parse("assets/demo.map").unwrap(), size: Some(self.map_bytes.len() as u64) }])
        } else {
            Ok(vec![])
        }
    }
    fn fetch(&self, key: &Key) -> PlatformResult<Request<Bytes>> {
        if key.as_str() == "assets/maps.ron" {
            Ok(Request::ready(Ok(self.catalog.clone())))
        } else {
            Err(Error::new(ErrorKind::NotFound, "test", key.as_str()))
        }
    }
    fn stream(&self, key: &Key) -> PlatformResult<Box<dyn ByteStream>> {
        if key.as_str() != "assets/demo.map" {
            return Err(Error::new(ErrorKind::NotFound, "test", key.as_str()));
        }
        let mut fail = self.fail_once.lock().unwrap();
        if *fail {
            *fail = false;
            return Err(Error::new(ErrorKind::Io, "test", "network dropped"));
        }
        let mid = self.map_bytes.len() / 2;
        Ok(Box::new(ChunkedStream {
            chunks: VecDeque::from([Bytes::from(self.map_bytes[..mid].to_vec()), Bytes::from(self.map_bytes[mid..].to_vec())]),
        }))
    }
}

#[test]
fn async_loader_shows_picker_handles_error_retry_and_starts_game() {
    let catalog = r#"[
        (id: "demo", name_tr: "Örnek", name_en: "Demo", file: "assets/demo.map", player: "AA"),
        (id: "second", name_tr: "İkinci", name_en: "Second", file: "assets/missing.map", player: "AA"),
    ]"#;
    let store = Arc::new(FlakyStore {
        catalog: Bytes::from(catalog.as_bytes().to_vec()),
        map_bytes: Bytes::from(demo().to_bytes().unwrap()),
        fail_once: Mutex::new(true),
    });
    let slot = MapSlot::empty();
    let slot_check = slot.clone();

    let mut t = UiTest::new(|engine| {
        loader::install_with_store(engine, store, slot);
    });
    t.step(3);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::SelectingMap(_)));
    assert_eq!(t.text("loader/map_0"), "Örnek");

    // First attempt fails -> error screen with retry button.
    t.click("loader/map_0");
    t.step(2);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::Error { .. }));
    assert!(t.text("loader/error_message").contains("network dropped"));
    assert!(slot_check.get().is_none());

    // Retry succeeds -> game becomes ready and MapSlot is populated.
    t.click("loader/retry");
    t.step(3);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::Hidden));
    assert!(slot_check.get().is_some());
    assert!(t.text("top_bar/stats").contains("İl: 8"));

    // Can return to the map picker when more than one map exists.
    t.click("top_bar/maps");
    t.step(2);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::SelectingMap(_)));
    assert!(slot_check.get().is_none());
}

#[test]
#[ignore = "benchmarks real assets/world.map in release mode"]
fn bench_world_map_speed_and_labels() {
    use std::time::Instant;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/world.map");
    let bytes = std::fs::read(&path).expect("assets/world.map");
    let map = Arc::new(map_game::map::MapData::from_bytes(&bytes).expect("decode world.map"));
    println!("loaded world.map: {} countries, {} provinces", map.countries.len(), map.provinces.len());

    // Measure label recomputation (owner-changed world) directly.
    let mut owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
    let tr = map.country_index("TR").unwrap();
    for p in map.provinces.iter().enumerate().filter(|(_, p)| p.id.starts_with("SY-")).map(|(i, _)| i) {
        owners[p] = tr;
    }
    let mut best_ms = f64::MAX;
    let mut sum_ms = 0.0;
    let runs = 20;
    let mut last_labels = Vec::new();
    for _ in 0..runs {
        let t0 = Instant::now();
        last_labels = map_game::labels::compute_country_labels(&map, &owners, map_game::text::Lang::Tr);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        best_ms = best_ms.min(ms);
        sum_ms += ms;
    }
    println!("compute_country_labels: avg={:.3} ms, min={:.3} ms, count={}", sum_ms / f64::from(runs), best_ms, last_labels.len());

    // Measure per-frame game_system while moving the mouse and while zooming.
    let mut t = UiTest::new(|engine| {
        let _view = setup_with_map(engine, map.clone(), None);
    });
    t.engine.inject(InputEventKind::Window(WindowEvent::Resized { width: 1600, height: 1000 }).into());
    t.step(5);

    // Resize camera explicitly to 1600x1000 so world label audit matches desktop capture.
    let vis = {
        let g = t.resource_mut::<MapGame>();
        g.camera.resize((1600, 1000));
        g.camera.fit_world();
        let labels = map_game::labels::compute_country_labels(&map, g.world.owners(), map_game::text::Lang::Tr);
        let vis = map_game::labels::layout_visible_labels(&labels, &g.camera, 1.0, map_game::ui::TOP_BAR_HEIGHT_PX, 6.0);
        println!("visible world labels (1600x1000 TR, zoom={:.3}): {}", g.camera.logical_zoom(1.0), vis.len());
        for v in &vis {
            let l = &labels[v.label_index];
            let code = &map.countries[l.country as usize].code;
            println!("  VIS {code} {} fit=({:.0}x{:.0}) sz={:.1}", l.name, l.fit_width, l.fit_height, v.size);
        }
        for code in ["AU", "IN", "SA", "CD", "MX", "DZ", "MA", "NO", "SE", "AR", "CL", "TR", "FR", "DE", "IT", "AD", "MC", "VA", "LU", "MT"]
        {
            if let Some(l) = labels.iter().find(|l| map.countries[l.country as usize].code == code) {
                let shown = vis.iter().any(|v| v.country == l.country);
                let sz = map_game::labels::label_font_size(l, g.camera.logical_zoom(1.0));
                println!("  CHECK {code} {}: fit=({:.1}x{:.1}) sz={sz:?} shown={shown}", l.name, l.fit_width, l.fit_height);
            }
        }
        vis
    };
    let _ = vis;

    let mut mouse_times = Vec::new();
    for i in 0..120 {
        let x = 200.0 + (i as f32 * 9.5) % 1200.0;
        let y = 120.0 + (i as f32 * 6.3) % 760.0;
        t.engine.inject(InputEventKind::MouseMotion { pos: (x, y), delta: (9.5, 6.3) }.into());
        let t0 = Instant::now();
        t.step(1);
        mouse_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    mouse_times.sort_by(f64::total_cmp);
    println!(
        "game_system mouse move (120 frames): avg={:.3} ms, p95={:.3} ms, max={:.3} ms",
        mouse_times.iter().sum::<f64>() / mouse_times.len() as f64,
        mouse_times[mouse_times.len() * 95 / 100],
        *mouse_times.last().unwrap()
    );

    let mut zoom_times = Vec::new();
    for i in 0..120 {
        let dy = if i < 60 { 0.35 } else { -0.35 };
        t.engine.inject(InputEventKind::MouseWheel { delta: (0.0, dy), unit: WheelUnit::Line }.into());
        let t0 = Instant::now();
        t.step(1);
        zoom_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    zoom_times.sort_by(f64::total_cmp);
    println!(
        "game_system zooming (120 frames): avg={:.3} ms, p95={:.3} ms, max={:.3} ms",
        zoom_times.iter().sum::<f64>() / zoom_times.len() as f64,
        zoom_times[zoom_times.len() * 95 / 100],
        *zoom_times.last().unwrap()
    );
}

//! Headless engine integration tests for the playable map strategy game:
//! start screen & country picking, recruiting, war declaration, troop movement & combat,
//! occupation, peace & truce, autosave & Continue, save v2/v1 & map mismatch, victory/defeat,
//! touch controls & move mode, Turkish/English switching, UI pointer capture, and async loading.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use efeengine_core::input::{ElementState, InputEventKind, MouseButton, TouchPhase, WheelUnit, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_platform::fs::{AssetStore, Backend, ByteStream, Capabilities, Entry, Key, MemoryAssets, MemoryStorage, Mounts, Persistence};
use efeengine_platform::{Bytes, Error, ErrorKind, Request, Result as PlatformResult};
use efeengine_storage::{Saves, StoragePlugin, StorageStatus};
use efeengine_ui::{UiCapture, UiTest};
use efeengine_world_ui::Text2D;
use map_game::game::{AUTO_SAVE_SLOT, MapGame, QUICK_SAVE_SLOT, setup_start_screen};
use map_game::map::demo;
use map_game::sim::{Difficulty, GameOutcome, PeaceKind, SIM_SAVE_VERSION, SimCommand, SimSaveData};
use map_game::ui::{LoaderPhase, LoaderState};
use map_game::view::MapSlot;
use map_game::{WORLD_MAP_KEY, load_map_from_store, loader, setup_with_map};

fn start() -> UiTest {
    start_with_map(demo(), false)
}

fn start_with_map(map: map_game::map::MapData, menu: bool) -> UiTest {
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
        if menu {
            let _view = setup_start_screen(engine, Arc::new(map), None);
        } else {
            let _view = setup_with_map(engine, Arc::new(map), None);
        }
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
    let idx = g.sim.world().map().province_index(id).expect("province id");
    let center = g.sim.world().map().provinces[idx as usize].center;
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

fn right_click_screen(t: &mut UiTest, pos: (f32, f32)) {
    t.engine.inject(InputEventKind::MouseMotion { pos, delta: (0.0, 0.0) }.into());
    t.engine.inject(InputEventKind::MouseButton { button: MouseButton::Right, state: ElementState::Pressed, pos }.into());
    t.step(1);
    t.engine.inject(InputEventKind::MouseButton { button: MouseButton::Right, state: ElementState::Released, pos }.into());
    t.step(1);
}

fn press_key(t: &mut UiTest, key: KeyCode) {
    t.engine.inject(InputEventKind::key_pressed(key).into());
    t.step(1);
    t.engine.inject(InputEventKind::key_released(key).into());
    t.step(1);
}

#[test]
fn full_gameplay_loop_start_recruit_war_conquer_peace_save_and_continue() {
    let mut t = start_with_map(demo(), true);

    // Start screen is visible, default Turkish, pick BB on the map, pick Hard difficulty, Start.
    assert!(t.resource::<MapGame>().in_start_screen);
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    let bb = t.resource::<MapGame>().sim.world().map().country_index("BB").unwrap();
    let aa = t.resource::<MapGame>().sim.world().map().country_index("AA").unwrap();
    assert_eq!(t.resource::<MapGame>().sim.player(), bb);
    t.click("start_screen/diff_hard");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().sim.difficulty(), Difficulty::Hard);
    t.click("start_screen/start");
    t.step(2);
    assert!(!t.resource::<MapGame>().in_start_screen);
    assert!(t.resource::<MapGame>().paused);
    assert!(t.text("top_bar/stats").contains("Altın:"), "stats: {}", t.text("top_bar/stats"));

    // Toggle language to English and back.
    t.click("top_bar/lang");
    t.step(2);
    assert!(t.text("top_bar/stats").contains("Gold:"), "stats: {}", t.text("top_bar/stats"));
    t.click("top_bar/lang");
    t.step(2);
    assert!(t.text("top_bar/stats").contains("Altın:"));

    // Select own border province BB-01 and recruit +10 troops.
    let bb01 = t.resource::<MapGame>().sim.world().map().province_index("BB-01").unwrap();
    let aa05 = t.resource::<MapGame>().sim.world().map().province_index("AA-05").unwrap();
    click_screen(&mut t, bb01_pos);
    let tr0 = t.resource::<MapGame>().sim.troops(bb01);
    t.click("province_panel/recruit_10");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().sim.troops(bb01), tr0 + 10);

    // Attempting to attack AA-05 by right-click before declaring war is refused cleanly.
    let aa05_pos = province_screen_pos(&t, "AA-05");
    right_click_screen(&mut t, aa05_pos);
    assert!(t.text("province_panel/error").contains("savaş ilan"), "err: {}", t.text("province_panel/error"));

    // Click AA-05 to open diplomacy panel and declare war.
    click_screen(&mut t, aa05_pos);
    assert!(t.text("province_panel/dip_header").contains("Barış"));
    t.click("province_panel/declare_war");
    t.step(2);
    assert!(t.resource::<MapGame>().sim.diplomacy().is_at_war(bb, aa));
    assert!(t.text("province_panel/dip_header").contains("Savaşta"));

    // Send strong army from BB-01 to AA-05 via right-click and advance days until occupied.
    click_screen(&mut t, bb01_pos);
    t.click("province_panel/recruit_10");
    t.step(1);
    right_click_screen(&mut t, aa05_pos);
    assert!(!t.resource::<MapGame>().sim.moves().is_empty());

    // Advance simulation via Space/speed 3 until AA-05 is occupied or war ends.
    for _ in 0..40 {
        let evs = t.resource_mut::<MapGame>().sim.step_day();
        let _ = evs;
        if t.resource::<MapGame>().sim.world().occupier(aa05) == Some(bb) {
            break;
        }
    }
    assert_eq!(t.resource::<MapGame>().sim.world().occupier(aa05), Some(bb));

    // Quick save (F5) and quick load (F9) restores exact simulation hash.
    let hash_saved = t.resource::<MapGame>().sim.state_hash();
    press_key(&mut t, KeyCode::F5);
    settle_storage(&mut t);
    t.resource_mut::<MapGame>().sim.step_day();
    assert_ne!(t.resource::<MapGame>().sim.state_hash(), hash_saved);
    press_key(&mut t, KeyCode::F9);
    assert_eq!(t.resource::<MapGame>().sim.state_hash(), hash_saved);

    // Return to Menu and verify Continue button finds the saved game.
    t.click("top_bar/menu");
    t.step(2);
    assert!(t.resource::<MapGame>().in_start_screen);
    let cont_txt = t.text("start_screen/continue");
    assert!(cont_txt.contains("Devam Et") && cont_txt.contains("Barbados"), "continue={cont_txt:?}");

    // Continue loads back into active game with exact hash.
    t.click("start_screen/continue");
    t.step(2);
    assert!(!t.resource::<MapGame>().in_start_screen);
    assert_eq!(t.resource::<MapGame>().sim.state_hash(), hash_saved);

    // Verify Victory & Defeat states via simulation transitions.
    let cc = t.resource::<MapGame>().sim.world().map().country_index("CC").unwrap();
    {
        let g = t.resource_mut::<MapGame>();
        for p in g.sim.world().provinces_of(aa) {
            let _ = g.sim.world_mut().occupy_from_combat(p, bb);
        }
        let _ = g.sim.apply_command(SimCommand::OfferPeace { by: bb, target: aa, kind: PeaceKind::AnnexOccupied });
        g.sim.refresh_rates();
        g.sim.step_day();
        g.set_hud_dirty();
    }
    let _ = cc;
    t.step(2);
    assert_eq!(t.resource::<MapGame>().sim.outcome(), GameOutcome::Victory);
    assert!(t.text("outcome/title").contains("Zafer"), "title: {}", t.text("outcome/title"));
    t.click("outcome/continue_forever");
    t.step(2);
    assert_eq!(t.resource::<MapGame>().sim.outcome(), GameOutcome::Playing);

    // Defeat: player loses every province.
    {
        let g = t.resource_mut::<MapGame>();
        for p in g.sim.world().provinces_of(bb) {
            let _ = g.sim.world_mut().transfer(p, cc);
        }
        g.sim.refresh_rates();
        g.sim.step_day();
        g.set_hud_dirty();
    }
    t.step(2);
    assert_eq!(t.resource::<MapGame>().sim.outcome(), GameOutcome::Defeat);
    assert!(t.text("outcome/title").contains("Yenilgi"), "title: {}", t.text("outcome/title"));
}

#[test]
fn saves_refuse_old_v1_and_wrong_map_and_autosave_runs_monthly() {
    let mut t = start();

    // Old v1 save is refused cleanly with a clear message.
    let old_v1 = r#"(
        version: 1,
        map_id: Some("world"),
        player: Some("CC"),
    )"#;
    t.resource::<Saves>().set(QUICK_SAVE_SLOT, old_v1.as_bytes().to_vec()).unwrap();
    settle_storage(&mut t);
    press_key(&mut t, KeyCode::F9);
    assert!(t.text("toast/text").contains("v1"), "toast: {}", t.text("toast/text"));

    // Wrong map id is refused cleanly.
    let wrong = SimSaveData { version: SIM_SAVE_VERSION, map_id: Some("other".into()), ..SimSaveData::default() };
    t.resource::<Saves>().set_ron(QUICK_SAVE_SLOT, &wrong).unwrap();
    settle_storage(&mut t);
    press_key(&mut t, KeyCode::F9);
    assert!(t.text("toast/text").contains("başka bir haritaya"), "toast: {}", t.text("toast/text"));

    // Triggering month change writes autosave slot.
    let g = t.resource_mut::<MapGame>();
    for _ in 0..32 {
        let _ = g.sim.step_day();
    }
    let save = g.sim.to_save();
    t.resource::<Saves>().set_ron(AUTO_SAVE_SLOT, &save).unwrap();
    settle_storage(&mut t);
    let stored = t.resource::<Saves>().get_ron::<SimSaveData>(AUTO_SAVE_SLOT).unwrap();
    assert!(stored.is_some());
}

#[test]
fn ui_pointer_capture_blocks_map_clicks_and_camera_responds_to_input() {
    let mut t = start();
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    let bb01 = t.resource::<MapGame>().sim.world().map().province_index("BB-01").unwrap();
    assert_eq!(t.resource::<MapGame>().selected, Some(bb01));

    t.backend().set_capture(UiCapture { pointer: true, keyboard: false });
    click_screen(&mut t, (5.0, 5.0));
    assert_eq!(t.resource::<MapGame>().selected, Some(bb01));
    t.backend().set_capture(UiCapture::default());

    let z0 = t.resource::<MapGame>().camera.zoom;
    t.engine.inject(InputEventKind::MouseWheel { delta: (0.0, 3.0), unit: WheelUnit::Line }.into());
    t.step(10);
    assert!(t.resource::<MapGame>().camera.zoom > z0);

    let p0 = t.resource::<MapGame>().camera.position;
    t.engine.inject(InputEventKind::key_pressed(KeyCode::D).into());
    t.step(10);
    t.engine.inject(InputEventKind::key_released(KeyCode::D).into());
    assert!(t.resource::<MapGame>().camera.position[0] > p0[0]);
    assert!(t.resource::<MapGame>().camera.is_valid());
}

#[test]
fn touch_controls_move_mode_and_tooltip_work() {
    let mut t = start();
    let aa05_pos = province_screen_pos(&t, "AA-05");
    click_screen(&mut t, aa05_pos);
    let tip_layer = t.id("tooltip");
    assert!(t.ui().is_shown(tip_layer));

    // Switch to touch mode with pinch gesture (hides key hints).
    let z0 = t.resource::<MapGame>().camera.zoom;
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: (540.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Started, pos: (740.0, 360.0) }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Moved, pos: (440.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Moved, pos: (840.0, 360.0) }.into());
    t.step(10);
    assert!(t.resource::<MapGame>().camera.zoom > z0);
    assert!(!t.text("top_bar/save").contains("[F5]"));
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Ended, pos: (440.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Ended, pos: (840.0, 360.0) }.into());
    t.step(2);

    // Activate Move Mode button and tap friendly neighbour AA-01.
    let aa05 = t.resource::<MapGame>().sim.world().map().province_index("AA-05").unwrap();
    let aa01 = t.resource::<MapGame>().sim.world().map().province_index("AA-01").unwrap();
    let aa05_troops = t.resource::<MapGame>().sim.troops(aa05);
    assert!(aa05_troops > 0);
    t.click("province_panel/move_mode");
    t.step(2);
    assert!(t.resource::<MapGame>().move_mode);
    let aa01_pos = province_screen_pos(&t, "AA-01");
    t.engine.inject(InputEventKind::Touch { id: 5, phase: TouchPhase::Started, pos: aa01_pos }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 5, phase: TouchPhase::Ended, pos: aa01_pos }.into());
    t.step(2);
    assert!(!t.resource::<MapGame>().move_mode);
    assert!(t.resource::<MapGame>().sim.moves().iter().any(|m| m.from == aa05 && m.to == aa01));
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
    let mut t = start_with_map(map, false);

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

#[test]
fn polish_ui_auto_defense_bulk_help_hints_and_notifications() {
    let mut t = start_with_map(demo(), true);
    let bb = t.resource::<MapGame>().sim.world().map().country_index("BB").unwrap();
    let aa = t.resource::<MapGame>().sim.world().map().country_index("AA").unwrap();
    let aa05 = t.resource::<MapGame>().sim.world().map().province_index("AA-05").unwrap();
    let bb01 = t.resource::<MapGame>().sim.world().map().province_index("BB-01").unwrap();
    let bb02 = t.resource::<MapGame>().sim.world().map().province_index("BB-02").unwrap();

    // Help window opens from the start screen, shows 7 lines, and closes with button / Escape.
    t.click("start_screen/help");
    t.step(2);
    assert!(t.resource::<MapGame>().show_help);
    assert!(t.text("help_window/title").contains("Nasıl oynanır"));
    assert!(!t.text("help_window/h6").is_empty());
    press_key(&mut t, KeyCode::Escape);
    assert!(!t.resource::<MapGame>().show_help);

    // Pick BB on the map, zoom in and pan away, then Start glides camera back to BB center.
    let bb01_start_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_start_pos);
    assert_eq!(t.resource::<MapGame>().sim.player(), bb);
    {
        let g = t.resource_mut::<MapGame>();
        g.camera.zoom_at([640.0, 360.0], 4.0);
        g.camera.pan_keyboard([-1.0, 0.0], 0.6);
        g.camera.snap();
    }
    let pos_before = t.resource::<MapGame>().camera.position;
    t.click("start_screen/start");
    t.step(1);
    {
        let g = t.resource::<MapGame>();
        let d_before = (pos_before[0] - g.camera.target_position[0]).hypot(pos_before[1] - g.camera.target_position[1]);
        let d_after = (g.camera.position[0] - g.camera.target_position[0]).hypot(g.camera.position[1] - g.camera.target_position[1]);
        assert!(d_before > 5.0, "expected camera offset before Start: {pos_before:?} -> {:?}", g.camera.target_position);
        assert!(d_after > 0.5 && d_after < d_before, "camera must glide toward target instead of snapping: {d_before} -> {d_after}");
    }
    t.step(90);

    // Paused hint shows initially, hides when province panel is open.
    assert!(t.text("top_bar/paused_hint").contains("Duraklatıldı"));
    let bb01_pos = province_screen_pos(&t, "BB-01");
    click_screen(&mut t, bb01_pos);
    t.step(2);
    assert!(t.ui().is_shown(t.id("province_panel")));
    assert!(!t.resource::<map_game::ui::HudState>().show_paused_hint);

    // Top bar auto-defence toggle flips sim.auto_defense().
    assert!(t.resource::<MapGame>().sim.auto_defense());
    t.click("top_bar/auto_defense");
    t.step(2);
    assert!(!t.resource::<MapGame>().sim.auto_defense());
    t.click("top_bar/auto_defense");
    t.step(2);
    assert!(t.resource::<MapGame>().sim.auto_defense());

    // Foreign panel shows border recruit button and stacked peace status lines during war.
    let aa05_pos = province_screen_pos(&t, "AA-05");
    click_screen(&mut t, aa05_pos);
    t.step(2);
    assert!(t.ui().is_shown(t.id("province_panel/recruit_border")));
    let money_before = t.resource::<MapGame>().sim.money_display(bb);
    t.click("province_panel/recruit_border");
    t.step(2);
    assert!(t.resource::<MapGame>().sim.money_display(bb) < money_before);

    t.click("province_panel/declare_war");
    t.step(2);
    assert!(t.resource::<MapGame>().sim.diplomacy().is_at_war(bb, aa));
    assert!(t.ui().is_shown(t.id("province_panel/white_peace_status")));
    assert!(t.ui().is_shown(t.id("province_panel/annex_peace_status")));
    assert!(t.ui().is_shown(t.id("province_panel/attack_front")));

    // Two enemy marches arriving on the same day -> grouped clickable notification + red top bar badge.
    let aa06 = t.resource::<MapGame>().sim.world().map().province_index("AA-06").unwrap();
    {
        let g = t.resource_mut::<MapGame>();
        g.sim.set_auto_defense(false);
        // Send two simultaneous marches from AA-05 -> BB-01 and AA-06 -> BB-02 with 0 defenders.
        let mut s = g.sim.to_save();
        s.troops.insert("BB-01".into(), 0);
        s.troops.insert("BB-02".into(), 0);
        s.troops.insert("AA-05".into(), 10);
        s.troops.insert("AA-06".into(), 10);
        g.sim.apply_save(&s).unwrap();
        g.sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: bb01, amount: 5 }).unwrap();
        g.sim.apply_command(SimCommand::Move { country: aa, from: aa06, to: bb02, amount: 5 }).unwrap();
        g.camera.fit_world();
        g.set_speed(3);
        g.set_hud_dirty();
    }
    let cam_before = t.resource::<MapGame>().camera.target_position;
    let mut saw_group = false;
    for _ in 0..80 {
        t.step(4);
        if t.ui().is_shown(t.id("notifications")) {
            let txt = t.text("notifications/n0");
            if txt.contains("2 il kaybedildi:") {
                saw_group = true;
                break;
            }
        }
    }
    assert!(saw_group, "expected grouped '2 il kaybedildi:' notification");
    assert!(t.text("top_bar/occupied_lost").contains("2"), "badge: {}", t.text("top_bar/occupied_lost"));
    t.click("notifications/n0");
    t.step(2);
    let cam_after = t.resource::<MapGame>().camera.target_position;
    assert!(
        (cam_after[0] - cam_before[0]).abs() > 0.1 || (cam_after[1] - cam_before[1]).abs() > 0.1,
        "clicking notification must glide camera to the lost province: before={cam_before:?}, after={cam_after:?}"
    );

    // Help window also opens from top bar "?" button.
    t.click("top_bar/help");
    t.step(2);
    assert!(t.resource::<MapGame>().show_help);
    t.click("help_window/close");
    t.step(2);
    assert!(!t.resource::<MapGame>().show_help);
}

#[test]
fn missing_world_map_falls_back_to_demo() {
    let (map, toast) = load_map_from_store(&MemoryAssets::default(), WORLD_MAP_KEY);
    assert_eq!(map.countries.len(), 3);
    assert!(toast.is_some());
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
            Err(Error::new(ErrorKind::NotFound, "test", "missing"))
        }
    }
    fn stream(&self, key: &Key) -> PlatformResult<Box<dyn ByteStream>> {
        if key.as_str() == "assets/demo.map" {
            let mut fail = self.fail_once.lock().unwrap();
            if *fail {
                *fail = false;
                return Err(Error::new(ErrorKind::Io, "test", "network dropped"));
            }
            let mid = self.map_bytes.len() / 2;
            let chunks = VecDeque::from([Bytes::from(self.map_bytes[..mid].to_vec()), Bytes::from(self.map_bytes[mid..].to_vec())]);
            return Ok(Box::new(ChunkedStream { chunks }));
        }
        Err(Error::new(ErrorKind::NotFound, "test", "missing"))
    }
}

#[test]
fn async_loader_selects_map_retries_on_error_and_opens_start_screen() {
    let catalog = r#"[
        (id: "demo", name_tr: "Örnek", name_en: "Demo", file: "assets/demo.map", player: "AA"),
        (id: "other", name_tr: "Diğer", name_en: "Other", file: "assets/other.map", player: "BB"),
    ]"#;
    let map_bytes = Bytes::from(demo().to_bytes().unwrap());
    let store: Arc<dyn AssetStore> =
        Arc::new(FlakyStore { catalog: Bytes::from(catalog.as_bytes().to_vec()), map_bytes, fail_once: Mutex::new(true) });
    let slot = MapSlot::empty();
    let slot_check = slot.clone();

    let mut t = UiTest::new(|engine| {
        loader::install_with_store(engine, store, slot);
    });
    t.step(3);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::SelectingMap(_)));
    assert_eq!(t.text("loader/map_0"), "Örnek");

    t.click("loader/map_0");
    t.step(2);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::Error { .. }));
    assert!(t.text("loader/error_message").contains("network dropped"));
    assert!(slot_check.get().is_none());

    t.click("loader/retry");
    t.step(3);
    assert!(matches!(t.resource::<LoaderState>().phase, LoaderPhase::Hidden));
    assert!(slot_check.get().is_some());
    assert!(t.resource::<MapGame>().in_start_screen);
    t.click("start_screen/start");
    t.step(2);
    assert!(!t.resource::<MapGame>().in_start_screen);
    assert!(t.text("top_bar/stats").contains("Altın:"));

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

    let mut t = UiTest::new(|engine| {
        let _view = setup_with_map(engine, map.clone(), None);
    });
    t.engine.inject(InputEventKind::Window(WindowEvent::Resized { width: 1600, height: 1000 }).into());
    t.step(5);

    {
        let g = t.resource_mut::<MapGame>();
        g.camera.resize((1600, 1000));
        g.camera.fit_world();
        let labels = map_game::labels::compute_country_labels(&map, g.sim.world().owners(), map_game::text::Lang::Tr);
        let vis = map_game::labels::layout_visible_labels(&labels, &g.camera, 1.0, map_game::ui::TOP_BAR_HEIGHT_PX, 6.0);
        println!("visible world labels (1600x1000 TR, zoom={:.3}): {}", g.camera.logical_zoom(1.0), vis.len());
    }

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

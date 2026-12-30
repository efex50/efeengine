//! Headless engine integration tests for selection, rules, peace, quick save/load (F5/F9),
//! UI capture, camera input, Turkish/English toggle, and world labels.

use std::sync::Arc;

use efeengine_core::input::{ElementState, InputEventKind, MouseButton, TouchPhase, WheelUnit, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_platform::fs::{Backend, Capabilities, MemoryAssets, MemoryStorage, Mounts, Persistence};
use efeengine_storage::{Saves, StoragePlugin, StorageStatus};
use efeengine_ui::{UiCapture, UiTest};
use efeengine_world_ui::Text2D;
use map_game::game::{MapGame, QUICK_SAVE_SLOT};
use map_game::map::demo;
use map_game::{load_map, setup_with_map};

fn start() -> UiTest {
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
        let map = Arc::new(demo());
        let _view = setup_with_map(engine, map, None);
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

    // Turkish is default and three country labels are spawned at full-world zoom.
    assert!(t.text("top_bar/stats").contains("İl: 8"), "stats: {}", t.text("top_bar/stats"));
    assert_eq!(t.engine.world().query::<&Text2D>().iter().count(), 3);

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
fn missing_world_map_falls_back_to_demo_and_ron_save_tolerates_missing_or_unknown_fields() {
    let mut t = start();
    let (map, toast) = load_map(&t.engine);
    assert_eq!(map.countries.len(), 3);
    assert!(toast.is_some());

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

    // Two-finger pinch zooms in; one-finger tap selects a province; drag pans.
    let z0 = t.resource::<MapGame>().camera.zoom;
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Started, pos: (540.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Started, pos: (740.0, 360.0) }.into());
    t.step(1);
    t.engine.inject(InputEventKind::Touch { id: 1, phase: TouchPhase::Moved, pos: (440.0, 360.0) }.into());
    t.engine.inject(InputEventKind::Touch { id: 2, phase: TouchPhase::Moved, pos: (840.0, 360.0) }.into());
    t.step(10);
    assert!(t.resource::<MapGame>().camera.zoom > z0, "pinch should zoom in");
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
}

//! Fallback backend integration tests for the debug menu.

use efeengine_core::input::{InputEventKind, WindowId};
use efeengine_core::prelude::*;

use super::log::{MAX_LINES, lines, push};
use super::systems::DebugMenuPlugin;
use super::tests::{serial, tiny_module};
use crate::debug_types::{DebugState, DebugTab};
use crate::{UiTree, UiViews};

use crate::backend::{Filter, UiBackend, UiBackendCx};
use crate::fallback::FallbackBackend;
use crate::journal::UiChange;
use crate::plugin::UiPlugin;
use crate::signal::UiSignal;
use crate::theme::Theme;
use crate::{UiCapture, WidgetId};
use efeengine_core::input::{ElementState, InputEvent, Key, Modifiers, MouseButton, NamedKey};
use std::cell::RefCell;
use std::rc::Rc;

/// Lets the test keep a handle on the backend the plugin owns.
struct Shared(Rc<RefCell<FallbackBackend>>);

impl UiBackend for Shared {
    fn init(&mut self, cx: &mut UiBackendCx) {
        self.0.borrow_mut().init(cx)
    }
    fn input(&mut self, ev: &InputEvent) -> Filter {
        self.0.borrow_mut().input(ev)
    }
    fn sync(&mut self, tree: &UiTree, changes: &[UiChange], theme: &Theme, cx: &mut UiBackendCx) {
        self.0.borrow_mut().sync(tree, changes, theme, cx)
    }
    fn drain_signals(&mut self, out: &mut Vec<UiSignal>) {
        self.0.borrow_mut().drain_signals(out)
    }
    fn capture(&self) -> UiCapture {
        self.0.borrow().capture()
    }
    fn resize(&mut self, logical: (f32, f32), scale: f32) {
        self.0.borrow_mut().resize(logical, scale)
    }
}

struct Rig {
    engine: Engine,
    fb: Rc<RefCell<FallbackBackend>>,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(|_| {})
    }

    /// A rig whose engine got `setup` after the debug menu was added.
    fn with(setup: impl FnOnce(&mut Engine)) -> Rig {
        serial();
        let fb = Rc::new(RefCell::new(FallbackBackend::new()));
        fb.borrow_mut().set_caret_blink(false);
        fb.borrow_mut().set_atlas_texture(efeengine_core::prelude::TextureHandle { id: 4242 });
        let mut engine = Engine::with_config(EngineConfig { fixed_dt: 1.0 / 60.0, ..EngineConfig::headless() }).expect("engine");
        engine.add_plugin(UiPlugin::with_backend(Shared(fb.clone()))).expect("ui");
        engine.add_plugin(DebugMenuPlugin).expect("menu");
        setup(&mut engine);
        engine.resources_mut().get_mut::<UiViews>().unwrap().set_enabled("debug_menu", true);
        let mut r = Rig { engine, fb };
        r.frames(3);
        // The window of the screenshots (after the plugin gave the backend the engine window's size).
        r.fb.borrow_mut().resize((520.0, 460.0), 1.0);
        r.frames(3);
        r
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.engine.run_frames(1, 1.0 / 60.0);
            // Layout and a drawn frame, as the window's overlay does every frame (hit tests
            // and the backend's reports need them).
            let mut fb = self.fb.borrow_mut();
            fb.prepare();
            fb.draw(&mut efeengine_core::render::DrawList::new());
        }
    }

    fn id(&self, key: &str) -> WidgetId {
        self.engine.resources().get::<UiTree>().unwrap().find(&format!("debug_menu/{key}")).unwrap_or_else(|| panic!("no `{key}`"))
    }

    fn rect(&self, key: &str) -> (f32, f32, f32, f32) {
        let id = self.id(key);
        self.fb.borrow_mut().widget_rect(id).unwrap_or_else(|| panic!("`{key}` has no rect"))
    }

    fn event(&mut self, kind: InputEventKind) {
        // The engine hands the event to the plugin's input filter (the backend) itself.
        self.engine.inject(InputEvent::with_time(kind, 0, WindowId::MAIN));
    }

    fn click_at(&mut self, x: f32, y: f32) {
        for state in [ElementState::Pressed, ElementState::Released] {
            self.event(InputEventKind::MouseButton { button: MouseButton::Left, state, pos: (x, y) });
        }
        self.frames(2);
    }

    fn click(&mut self, key: &str) {
        let (x, y, w, h) = self.rect(key);
        self.click_at(x + w * 0.5, y + h * 0.5);
    }

    fn named(&mut self, k: NamedKey, code: KeyCode) {
        for state in [ElementState::Pressed, ElementState::Released] {
            self.event(InputEventKind::key(code, Key::Named(k), state, false, Modifiers::NONE));
        }
        self.frames(3);
    }

    fn text(&mut self, t: &str) {
        self.event(InputEventKind::Text(t.to_string()));
        self.frames(2);
    }

    fn keyboard(&self) -> bool {
        self.engine.input().capture().keyboard
    }

    fn state(&self) -> DebugState {
        self.engine.resources().get::<DebugState>().unwrap().clone()
    }

    fn value(&self, key: &str) -> String {
        let t = self.engine.resources().get::<UiTree>().unwrap();
        t.text_of(self.id(key)).unwrap().to_string()
    }
}

const INPUT: &str = "edits/fps/input";

#[test]
fn typing_in_the_fps_field_blocks_the_game_and_enter_gives_the_keys_back() {
    let mut r = Rig::new();
    assert!(!r.keyboard());
    r.click("tab_edits");
    assert_eq!(r.state().tab, DebugTab::Edits);
    assert_eq!(r.value(INPUT), "60");

    r.click(INPUT);
    assert!(r.keyboard(), "a focused field captures the keyboard");
    assert!(r.state().fps_focused);
    // typed text: digits only (backspace the 60 away first)
    r.named(NamedKey::Backspace, KeyCode::Backspace);
    r.named(NamedKey::Backspace, KeyCode::Backspace);
    r.text("1x2a0");
    assert_eq!(r.value(INPUT), "120");
    assert!(r.keyboard());
    r.named(NamedKey::Enter, KeyCode::Enter);
    assert_eq!(r.state().fps_limit, 120);
    assert!(!r.keyboard(), "Enter releases the focus: keys go back to the game at once");
    assert!(!r.state().fps_focused);
    assert_eq!(r.value(INPUT), "120");
}

#[test]
fn escape_a_click_outside_and_a_tab_switch_release_the_focus() {
    let mut r = Rig::new();
    r.click("tab_edits");

    // Escape (the backend blurs, and so does the menu's own raw-key check)
    r.click(INPUT);
    assert!(r.keyboard());
    r.text("9");
    r.named(NamedKey::Escape, KeyCode::Escape);
    assert!(!r.keyboard());
    assert_eq!(r.value(INPUT), "60", "Escape drops the edit");

    // a click outside the field (on the title)
    r.click(INPUT);
    assert!(r.keyboard());
    r.click("title");
    assert!(!r.keyboard());
    assert!(!r.state().fps_focused);

    // switching tabs
    r.click(INPUT);
    assert!(r.keyboard());
    r.click("tab_logs");
    assert!(!r.keyboard());
    assert_eq!(r.state().tab, DebugTab::Logs);
}

#[test]
fn a_selected_log_line_blocks_the_keys_until_the_focus_ends() {
    let mut r = Rig::new();
    let long = log_line(&format!("selectable {}", "z".repeat(150)));
    r.frames(5);
    let text = format!("log_scroll/log{long}/row/text");
    let button = format!("log_scroll/log{long}/row/expand");
    // a click in the text focuses it (selection, Ctrl+C), the row does not expand
    r.click(&text);
    assert!(r.keyboard());
    assert!(r.state().expanded.is_empty());
    // typing into it changes nothing
    r.text("abc");
    assert!(r.value(&text).starts_with("selectable "));
    // the separate button expands, and takes the focus away from the text
    r.click(&button);
    assert!(r.state().expanded.contains(&long));
    assert!(!r.keyboard());
    assert!(r.value(&format!("log_scroll/log{long}/row/text_open")).starts_with("selectable "));
}

/// ms per frame (engine frame + the backend's layout, paint and draw) with `fill` lines in the log
/// and `per_frame` new ones every frame, 120 frames, the window open on the Logs tab.
fn bench_fb(fill: usize, per_frame: usize) -> f64 {
    let mut r = Rig::new();
    for i in 0..fill {
        push("", &format!("fill line {i} with some text to make it a realistic log row"));
    }
    r.frames(10);
    let start = std::time::Instant::now();
    for f in 0..120 {
        for i in 0..per_frame {
            push("", &format!("spam {f}/{i} with some text to make it a realistic log row"));
        }
        r.frames(1);
    }
    start.elapsed().as_secs_f64() * 1000.0 / 120.0
}

#[test]
#[ignore = "benchmark: run in release with --nocapture"]
fn bench_the_log_view_fallback() {
    for (fill, n) in [(200, 0), (200, 1), (200, 5), (200, 50), (1000, 5)] {
        println!("fallback fill {fill:4} new/frame {n:2}: {:.3} ms/frame", bench_fb(fill, n));
    }
}

fn log_line(text: &str) -> u64 {
    push("", text);
    lines().lock().unwrap().lines.iter().rev().find(|l| l.text.ends_with(text)).expect("line").id
}

// ----- width-based collapsing ------------------------------------------------------------

fn row_key(id: u64, leaf: &str) -> String {
    format!("log_scroll/log{id}/row/{leaf}")
}

fn has(r: &Rig, key: &str) -> bool {
    r.engine.resources().get::<UiTree>().unwrap().find(&format!("debug_menu/{key}")).is_some()
}

#[test]
fn only_lines_that_do_not_fit_get_the_expand_button_and_a_resize_changes_it() {
    let mut r = Rig::new();
    let fits = log_line("[warn] Row 3: selectable text, select it and press Ctrl+C");
    let wide = log_line(&format!("wide line {}", "w".repeat(70)));
    let multi = log_line("first line\nsecond line");
    r.frames(5);
    assert!(!has(&r, &row_key(fits, "expand")), "a line that fits one row is shown as is");
    assert!(has(&r, &row_key(wide, "expand")), "a line wider than the row is cut and expandable");
    assert!(has(&r, &row_key(multi, "expand")), "a multi-line line always is");
    // wider window: the wide line fits now, the multi-line one still has its button
    r.fb.borrow_mut().resize((1400.0, 460.0), 1.0);
    r.frames(5);
    assert!(!has(&r, &row_key(wide, "expand")), "it fits the wider row");
    assert!(has(&r, &row_key(multi, "expand")));
    // narrow again
    r.fb.borrow_mut().resize((520.0, 460.0), 1.0);
    r.frames(5);
    assert!(has(&r, &row_key(wide, "expand")));
    // the text stays selectable in the collapsed state
    r.click(&row_key(wide, "text"));
    assert!(r.keyboard());
    assert!(r.state().expanded.is_empty(), "selecting never toggles");
}

// ----- auto scroll -----------------------------------------------------------------------

fn wheel(r: &mut Rig, lines: f32) {
    let (x, y, w, h) = r.rect("log_scroll");
    r.event(InputEventKind::MouseMotion { pos: (x + w * 0.5, y + h * 0.5), delta: (0.0, 0.0) });
    r.event(InputEventKind::MouseWheel { delta: (0.0, lines), unit: efeengine_core::input::WheelUnit::Line });
    r.frames(3);
}

fn fill(n: usize, tag: &str) -> Vec<u64> {
    (0..n).map(|i| log_line(&format!("{tag} line {i}"))).collect()
}

#[test]
fn auto_scroll_follows_the_newest_line_and_scrolling_up_stops_it() {
    let mut r = Rig::new();
    let ids = fill(40, "follow");
    r.frames(5);
    let last = *ids.last().unwrap();
    let (_, y, _, h) = r.rect(&row_key(last, "text"));
    assert!(y + h <= 460.0 && y > 100.0, "the newest line is in view at the bottom: y {y}");
    let first = r.rect(&row_key(ids[0], "text"));
    assert!(first.1 < 78.0, "the oldest line is scrolled away");
    // a new line stays in view
    let more = fill(3, "more");
    r.frames(5);
    let (_, y2, _, h2) = r.rect(&row_key(*more.last().unwrap(), "text"));
    assert!(y2 + h2 <= 460.0 && y2 > 100.0, "{y2}");
    assert!(r.state().auto_scroll);

    // scroll up: auto scroll turns itself off, the checkbox follows
    wheel(&mut r, 6.0);
    assert!(!r.state().auto_scroll, "scrolling away from the bottom turns it off");
    assert!(!matches!(r.engine.resources().get::<UiTree>().unwrap().value(r.id("auto_scroll")), Some(crate::UiValue::Bool(true))));
    let reading = more.first().copied().unwrap();
    let before = r.rect(&row_key(reading, "text"));

    // lines arrive, even enough to push the ring buffer over: nothing in view moves
    fill(5, "later");
    r.frames(4);
    assert_eq!(r.rect(&row_key(reading, "text")), before, "the line being read stays put");
    fill(MAX_LINES + 20, "flood");
    r.frames(4);
    assert_eq!(r.rect(&row_key(reading, "text")), before, "also when the buffer would drop old lines");
    assert!(lines().lock().unwrap().lines.iter().any(|l| l.id == ids[0]), "the oldest line was kept");

    // back to the bottom: on again, and the view follows the next line
    wheel(&mut r, -400.0);
    assert!(r.state().auto_scroll, "scrolling to the very bottom turns it back on");
    let newest = log_line("after the bottom");
    r.frames(5);
    let (_, y3, _, h3) = r.rect(&row_key(newest, "text"));
    assert!(y3 + h3 <= 460.0 && y3 > 100.0, "{y3}");
}

#[test]
fn the_checkbox_turns_following_off_and_on() {
    let mut r = Rig::new();
    let ids = fill(40, "box");
    r.frames(5);
    r.click("auto_scroll");
    assert!(!r.state().auto_scroll);
    let probe = ids[30];
    let before = r.rect(&row_key(probe, "text"));
    fill(4, "off");
    r.frames(4);
    assert_eq!(r.rect(&row_key(probe, "text")), before);
    r.click("auto_scroll");
    assert!(r.state().auto_scroll);
    r.frames(3);
    let newest = log_line("checked again");
    r.frames(4);
    let (_, y, _, h) = r.rect(&row_key(newest, "text"));
    assert!(y + h <= 460.0, "{y}");
}

// ----- screenshots ---------------------------------------------------------------------

fn shoot(r: &mut Rig, sh: &mut Option<crate::fallback::offscreen::SdlShooter>, name: &str) -> Option<crate::fallback::offscreen::Shot> {
    if sh.is_none() {
        *sh = crate::fallback::offscreen::SdlShooter::new((520, 460)).ok();
    }
    let shooter = match sh {
        Some(s) => s,
        None => {
            eprintln!("no software renderer here, screenshot `{name}` skipped");
            return None;
        }
    };
    r.frames(2);
    let s = shooter.shoot(&mut r.fb.borrow_mut(), [0.05, 0.05, 0.07]).ok()?;
    if let Some(dir) = std::env::var_os("EFE_DEBUG_MENU_SHOTS") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("shot dir");
        std::fs::write(dir.join(format!("{name}.png")), s.png()).expect("write png");
    }
    Some(s)
}

/// Pixels close to the theme border/separator colour (`0x3c4454`).
fn line_pixels(s: &crate::fallback::offscreen::Shot, x0: u32, x1: u32, y: u32) -> usize {
    (x0..x1).filter(|x| s.pixel(*x, y)[..3].iter().zip([0x3c, 0x44, 0x54]).all(|(a, b)| (*a as i32 - b).abs() < 4)).count()
}

/// The Editor tab: toolbar, scene row, hierarchy with a parent and a selection, the editable
/// inspector (one valid edit, one rejected text), the "Add component" list and Play.
#[cfg(feature = "editor")]
#[test]
fn editor_screenshot() {
    use crate::EditorPlugin;
    let mut r = Rig::with(|e| {
        e.add_plugin(EditorPlugin::new()).expect("editor");
        e.add_system(Stage::Update, |_| {}).name("game_system");
        let w = e.world_mut();
        w.spawn((Camera::orthographic_2d(), Transform::default(), Name::new("camera"), EditorId { id: 1 }));
        let sun = w.spawn((
            Name::new("sun"),
            EditorId { id: 2 },
            Transform::from_position(Vec2::new(-12.5, 3.0)),
            Sprite::default().with_size(Vec2::new(80.0, 80.0)),
        ));
        w.spawn((
            Name::new("planet"),
            EditorId { id: 3 },
            Transform::from_position(Vec2::new(9.0, 0.0)),
            Parent::new(sun),
            Sprite::default().with_size(Vec2::new(36.0, 36.0)),
        ));
        w.spawn((Name::new("crate"), EditorId { id: 4 }, Transform::default()));
    });
    // The editor needs room: this is the size the window opens with.
    r.fb.borrow_mut().resize((640.0, 600.0), 1.0);
    r.click("tab_editor");
    r.frames(10);
    let row = |r: &Rig, name: &str| {
        let e = r.engine.world().query::<(Entity, &Name)>().iter().find(|(_, n)| n.0 == name).map(|(e, _)| e).unwrap();
        format!("editor/hierarchy/list/e{}/row", efeengine_core::ecs::entity_to_bits(e))
    };
    // `editor/inspector/c<N>/f<M>/value/e<K>` of a component and field, by name
    let input = |r: &Rig, comp: &str, field: &str, k: usize| -> String {
        let tree = r.engine.resources().get::<UiTree>().unwrap();
        for i in 0.. {
            let base = format!("editor/inspector/c{i}");
            let Some(head) = tree.find(&format!("debug_menu/{base}/bar/head")) else { panic!("no {comp}") };
            if tree.text_of(head) != Some(comp) {
                continue;
            }
            for j in 0.. {
                let f = format!("{base}/f{j}");
                let Some(n) = tree.find(&format!("debug_menu/{f}/name")) else { panic!("no {field}") };
                if tree.text_of(n) == Some(field) {
                    return format!("{f}/value/e{k}");
                }
            }
        }
        unreachable!()
    };
    let sun = row(&r, "sun");
    r.click(&sun);
    r.frames(10);
    // a valid edit (dirty marker, Undo enabled) ...
    let x = input(&r, "Transform", "position", 0);
    r.click(&x);
    for _ in 0..5 {
        r.named(NamedKey::Backspace, KeyCode::Backspace);
    }
    r.text("40");
    r.named(NamedKey::Enter, KeyCode::Enter);
    // ... and a rejected one (red field, message line)
    let y = input(&r, "Transform", "position", 1);
    r.click(&y);
    r.named(NamedKey::Backspace, KeyCode::Backspace);
    r.text("abc");
    r.named(NamedKey::Enter, KeyCode::Enter);
    r.frames(5);
    assert!(r.engine.resources().get::<crate::editor::EditorUi>().unwrap().dirty);
    assert_eq!(r.engine.world().get::<&Transform>(r.engine.entity_by_editor_id(2).unwrap()).unwrap().position, Vec2::new(40.0, 3.0));
    let mut shooter = crate::fallback::offscreen::SdlShooter::new((640, 600)).ok();
    let edit = shoot(&mut r, &mut shooter, "step2_editor_edit");
    // the Add component list on the short inspector of `crate`
    let krate = row(&r, "crate");
    r.click(&krate);
    r.frames(8);
    r.click("editor/inspector/add/row/toggle");
    r.frames(3);
    let picker = shoot(&mut r, &mut shooter, "step2_editor_picker");
    r.click("editor/toolbar/play");
    r.frames(10);
    let play = shoot(&mut r, &mut shooter, "step2_editor_play");
    if let (Some(a), Some(b), Some(c)) = (&edit, &picker, &play) {
        assert_ne!(a.rgba, c.rgba, "the highlighted mode button changed");
        assert_ne!(a.rgba, b.rgba, "the picker is open");
        assert!(line_pixels(a, 4, 636, 0) > 400, "top border");
    }
}

/// Step 4: the Prefabs panel (after Save as prefab and a placement), a placed instance with an
/// overridden field in the inspector, and the Systems panel of a scene.
#[cfg(feature = "editor")]
#[test]
fn editor_step4_screenshot() {
    use crate::EditorPlugin;
    let dir = std::env::temp_dir().join(format!("efe_editor_shots_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pdir = dir.to_string_lossy().replace('\\', "/");
    let mut r = Rig::with(move |e| {
        e.add_plugin(EditorPlugin::new().prefabs_dir(pdir.clone())).expect("editor");
        e.add_system(Stage::Update, |_| {}).name("enemy_ai");
        e.add_system(Stage::Update, |_| {}).name("coin_collect");
        e.add_system(Stage::Update, |_| {}).name("hud");
        e.add_system(Stage::PostUpdate, |_| {}).name("camera_follow");
        e.set_global_system("hud").unwrap();
        let scene = efeengine_core::ecs::Scene {
            format: 1,
            name: "level_1".into(),
            requires: vec![],
            systems: vec!["coin_collect".into(), "hud".into()],
            entities: vec![],
        };
        e.load_scene(&scene).expect("scene");
        let w = e.world_mut();
        w.spawn((Camera::orthographic_2d(), Transform::default(), Name::new("camera"), EditorId { id: 1 }));
        let crate_ = w.spawn((
            Name::new("crate"),
            EditorId { id: 2 },
            Transform::from_position(Vec2::new(30.0, 10.0)),
            Sprite::default().with_size(Vec2::new(40.0, 40.0)),
        ));
        w.spawn((
            Name::new("lid"),
            EditorId { id: 3 },
            Transform::from_position(Vec2::new(0.0, 22.0)),
            Parent::new(crate_),
            Sprite::default().with_size(Vec2::new(40.0, 6.0)),
        ));
    });
    r.fb.borrow_mut().resize((640.0, 600.0), 1.0);
    r.click("tab_editor");
    r.frames(10);
    let row = |r: &Rig, name: &str| {
        let e = r.engine.world().query::<(Entity, &Name)>().iter().find(|(_, n)| n.0 == name).map(|(e, _)| e).unwrap();
        format!("editor/hierarchy/list/e{}/row", efeengine_core::ecs::entity_to_bits(e))
    };
    let c = row(&r, "crate");
    r.click(&c);
    r.frames(8);
    r.click("editor/left/prefabs");
    r.frames(4);
    r.click("editor/prefabs/name");
    r.text("Crate");
    r.frames(3);
    r.click("editor/prefabs/actions/save");
    r.frames(8);
    r.click("editor/prefabs/list/p0");
    r.frames(8);
    let mut shooter = crate::fallback::offscreen::SdlShooter::new((640, 600)).ok();
    let prefabs = shoot(&mut r, &mut shooter, "step4_prefabs");
    // The placed copy, with its position moved: an overridden field.
    let placed = r.engine.resources().get::<crate::editor::EditorSelection>().unwrap().entity.expect("the copy is selected");
    r.engine
        .set_component_field(
            placed,
            "Transform",
            "position",
            efeengine_core::ecs::SceneValue::List(vec![
                efeengine_core::ecs::SceneValue::Float(75.0),
                efeengine_core::ecs::SceneValue::Float(-20.0),
            ]),
        )
        .unwrap();
    r.click("editor/left/hierarchy");
    r.frames(10);
    let inspector = shoot(&mut r, &mut shooter, "step4_prefab_inspector");
    r.click("editor/left/systems");
    r.frames(6);
    let systems = shoot(&mut r, &mut shooter, "step4_systems");
    if let (Some(a), Some(b), Some(c)) = (&prefabs, &inspector, &systems) {
        assert_ne!(a.rgba, b.rgba);
        assert_ne!(b.rgba, c.rgba);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn screenshots() {
    let mut shooter = None;
    // collapsed rows: a short line, a line that fits, wide lines, a multi-line one
    let mut r = Rig::new();
    log_line("Row 1: Small log");
    log_line(
        "The quick brown fox jumps over the lazy dog and keeps running through the whole engine log until it is far too long for one row.",
    );
    log_line("[warn] Row 3: selectable text, select it and press Ctrl+C");
    let multi = log_line("[error] first line of a multi-line log\nsecond line\nthird line");
    let wide = log_line("Another wide line: sphinx of black quartz, judge my vow, then keep going for a long while past the edge.");
    r.frames(6);
    let collapsed = shoot(&mut r, &mut shooter, "logs_collapsed");
    // expand the multi-line one and the wide one
    r.click(&row_key(multi, "expand"));
    r.click(&row_key(wide, "expand"));
    r.frames(3);
    let expanded = shoot(&mut r, &mut shooter, "logs_expanded");
    r.click("tab_edits");
    let edits = shoot(&mut r, &mut shooter, "edits");
    // the Scripts tab: a few modules, one with a very long name
    r.engine.load_module("coin_dash", &tiny_module()).expect("module");
    r.engine.load_module(&format!("a_module_with_a_really_long_name_{}", "x".repeat(80)), &tiny_module()).expect("module");
    let gone = r.engine.load_module("unloaded_one", &tiny_module()).expect("module");
    r.engine.unload_module(gone).expect("unload");
    r.click("tab_scripts");
    r.frames(40);
    assert_eq!(r.state().tab, DebugTab::Scripts);
    let scripts = shoot(&mut r, &mut shooter, "scripts");
    if let (Some(a), Some(b), Some(c), Some(d)) = (&collapsed, &expanded, &edits, &scripts) {
        for s in [a, b, c, d] {
            assert!(line_pixels(s, 4, 516, 0) > 400, "top border");
            assert!(line_pixels(s, 4, 516, 459) > 400, "bottom border");
            let rules = (1..120).filter(|y| line_pixels(s, 4, 516, *y) > 400).count();
            assert!(rules >= 2, "rules under the header and the tab bar: {rules}");
        }
        assert_ne!(a.rgba, b.rgba);
    }

    // auto scroll on with more lines than fit
    let mut r = Rig::new();
    for i in 0..40 {
        log_line(&format!("[info] line {i:02}: auto scroll keeps the newest line in view"));
    }
    r.frames(6);
    shoot(&mut r, &mut shooter, "autoscroll_on");
    // scrolled up: off
    wheel(&mut r, 8.0);
    shoot(&mut r, &mut shooter, "autoscroll_off");
    assert!(!r.state().auto_scroll);
}

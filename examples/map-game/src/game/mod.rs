//! Engine wiring for the playable grand-strategy map game: simulation clock, camera sync,
//! selection, overlays, saves, notifications, start screen, and victory/defeat states.

mod hud;
mod input;
mod overlays;
mod save_io;

use std::sync::Arc;

use efeengine_core::engine::resources::Resources;
use efeengine_core::input::WindowId;
use efeengine_core::prelude::*;
use efeengine_ui::{UiTree, UiViews};

use crate::camera::MapCamera;
use crate::country_names::country_display_name;
use crate::labels::{CountryLabel, compute_country_labels};
use crate::map::MapData;
use crate::picking::ProvincePicker;
use crate::province_names::province_display_name;
use crate::sim::{DEFAULT_SEED, Difficulty, SimState};
use crate::text::Lang;
use crate::ui::{self, ContinueSummary, HudState, TooltipWidgets, UiMsg};
use crate::view::{MapView, SharedMapView};
use crate::world::DEFAULT_MAP_ID;

pub use save_io::{AUTO_SAVE_SLOT, QUICK_SAVE_SLOT};

const TOAST_SECONDS: f32 = 3.0;
const AUTOSAVE_SIGN_SECONDS: f32 = 2.6;
pub(super) const WHEEL_ZOOM_STEP: f32 = 1.15;
const MAX_DAYS_PER_FRAME: u32 = 2;

pub(super) type LabelCamKey = ([i32; 2], i32, (u32, u32), i32);

/// Parameters for starting a campaign on a loaded map.
pub struct GameConfig<'a> {
    pub map_id: &'a str,
    pub map_name: &'a str,
    pub player_code: &'a str,
    pub viewport: (u32, u32),
    pub lang: Lang,
    pub has_multiple_maps: bool,
    pub start_on_menu: bool,
    pub initial_toast: Option<String>,
}

/// Main game state resource.
pub struct MapGame {
    pub sim: SimState,
    pub view: SharedMapView,
    pub picker: ProvincePicker,
    pub camera: MapCamera,
    pub camera_entity: Entity,
    pub lang: Lang,
    pub hovered: Option<u16>,
    pub selected: Option<u16>,
    pub multi_selected: Vec<u16>,
    pub move_sources: Vec<u16>,
    pub move_mode: bool,
    pub move_ratio_pct: u8,
    pub in_start_screen: bool,
    pub show_help: bool,
    pub paused: bool,
    pub speed: u8,
    pub debug_cheats: bool,
    pub(super) has_unpaused: bool,
    pub(super) day_accum: f32,
    pub(super) autosave_sign_left: f32,
    pub(super) map_id: String,
    pub(super) map_display_name: String,
    pub(super) default_player_code: String,
    pub(super) continue_info: Option<ContinueSummary>,
    pub(super) has_save: bool,
    has_multiple_maps: bool,
    pub(super) is_touch: bool,
    pub(super) compact_ui: bool,
    pub(super) phone_ui: bool,
    pub(super) last_panel_w: f32,
    pub(super) toast: Option<(String, f32)>,
    pub(super) notifications: Vec<hud::ActiveNotification>,
    pub(super) action_error: Option<String>,
    pub(super) labels: Vec<CountryLabel>,
    pub(super) label_entities: Vec<(Entity, Entity)>,
    pub(super) visible_countries: Vec<u16>,
    pub(super) troop_entities: Vec<(Entity, Entity)>,
    pub(super) shown_troop_rects: Vec<(u16, [f32; 4])>,
    pub(super) last_label_cam: Option<LabelCamKey>,
    pub(super) last_troop_cam: Option<LabelCamKey>,
    pub(super) troops_dirty: bool,
    pub(super) labels_dirty: bool,
    pub(super) hud_dirty: bool,
    pub(super) prev_touches: Vec<(u64, [f32; 2])>,
    pub(super) tap_candidate: Option<(u64, [f32; 2])>,
    pub(super) touch_moved: bool,
    pub(super) is_dragging: bool,
    pub(super) right_down_pos: Option<[f32; 2]>,
    pub(super) right_dragged: bool,
    pub(super) box_start: Option<[f32; 2]>,
    pub(super) box_current: Option<[f32; 2]>,
}

impl MapGame {
    fn new(map: Arc<MapData>, view: SharedMapView, camera_entity: Entity, cfg: GameConfig<'_>) -> Self {
        let sim = SimState::new(map.clone(), cfg.map_id, cfg.player_code, Difficulty::Normal, DEFAULT_SEED);
        let picker = ProvincePicker::new(map.clone());
        let camera = MapCamera::new(map.bounds, cfg.viewport);
        let labels = compute_country_labels(&map, sim.world().owners(), cfg.lang);
        Self {
            sim,
            view,
            picker,
            camera,
            camera_entity,
            lang: cfg.lang,
            hovered: None,
            selected: None,
            multi_selected: Vec::new(),
            move_sources: Vec::new(),
            move_mode: false,
            move_ratio_pct: 100,
            in_start_screen: cfg.start_on_menu,
            show_help: false,
            paused: true,
            speed: 1,
            debug_cheats: false,
            has_unpaused: false,
            day_accum: 0.0,
            autosave_sign_left: 0.0,
            map_id: cfg.map_id.to_string(),
            map_display_name: cfg.map_name.to_string(),
            default_player_code: cfg.player_code.to_string(),
            continue_info: None,
            has_save: false,
            has_multiple_maps: cfg.has_multiple_maps,
            is_touch: false,
            compact_ui: false,
            phone_ui: false,
            last_panel_w: 360.0,
            toast: cfg.initial_toast.map(|m| (m, TOAST_SECONDS * 1.5)),
            notifications: Vec::new(),
            action_error: None,
            labels,
            label_entities: Vec::new(),
            visible_countries: Vec::new(),
            troop_entities: Vec::new(),
            shown_troop_rects: Vec::new(),
            last_label_cam: None,
            last_troop_cam: None,
            troops_dirty: true,
            labels_dirty: true,
            hud_dirty: true,
            prev_touches: Vec::new(),
            tap_candidate: None,
            touch_moved: false,
            is_dragging: false,
            right_down_pos: None,
            right_dragged: false,
            box_start: None,
            box_current: None,
        }
    }

    /// Removes the camera and all spawned overlay entities from `world`.
    pub fn despawn_entities(&mut self, world: &mut World) {
        for (shadow, text) in self.label_entities.drain(..) {
            let _ = world.despawn(shadow);
            let _ = world.despawn(text);
        }
        self.despawn_troop_entities(world);
        let _ = world.despawn(self.camera_entity);
    }

    /// Seconds per simulation day at the current speed setting.
    pub fn day_interval_seconds(&self) -> f32 {
        match self.speed {
            1 => 0.85,
            2 => 0.32,
            _ => 0.10,
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if !self.paused {
            self.has_unpaused = true;
        }
        self.hud_dirty = true;
    }

    pub fn set_speed(&mut self, speed: u8) {
        self.speed = speed.clamp(1, 3);
        self.paused = false;
        self.has_unpaused = true;
        self.hud_dirty = true;
    }

    pub fn set_hud_dirty(&mut self) {
        self.hud_dirty = true;
    }

    pub(super) fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), TOAST_SECONDS));
        self.hud_dirty = true;
    }

    pub(super) fn focus_player_country(&mut self) {
        let player = self.sim.player();
        let map = self.sim.world().map();
        let owners = self.sim.world().owners();
        if let Some(bounds) = crate::labels::main_component_bounds(map, owners, player) {
            self.camera.frame_bounds(bounds, 1.6);
        }
    }

    pub(super) fn refresh_continue_info(&mut self, resources: &Resources) {
        self.continue_info = save_io::probe_continue_save(resources, self.sim.world().map(), &self.map_id, self.lang);
        self.has_save = self.continue_info.is_some();
    }

    pub(super) fn reset_campaign(&mut self, resources: &Resources) {
        let map = self.sim.world().map().clone();
        let geo = self.sim.geo().clone();
        let diff = self.sim.difficulty();
        let seed = self.sim.seed().wrapping_add(1);
        self.sim = SimState::with_geo(map, geo, &self.map_id, &self.default_player_code, diff, seed);
        self.in_start_screen = true;
        self.show_help = false;
        self.paused = true;
        self.has_unpaused = false;
        self.day_accum = 0.0;
        self.autosave_sign_left = 0.0;
        self.move_mode = false;
        self.notifications.clear();
        self.action_error = None;
        self.update_selection(None);
        self.clear_multi_selection();
        let mut v = self.view.lock();
        *v = MapView::new(self.sim.world().map().clone());
        drop(v);
        self.labels_dirty = true;
        self.troops_dirty = true;
        self.refresh_continue_info(resources);
        self.hud_dirty = true;
    }

    pub(super) fn update_hover(&mut self, next: Option<u16>) {
        if self.hovered == next {
            return;
        }
        let prev = self.hovered;
        self.hovered = next;
        let mut v = self.view.lock();
        if let Some(p) = prev {
            let mut look = v.looks()[p as usize];
            look.hovered = false;
            v.set(p, look);
        }
        if let Some(p) = next {
            let mut look = v.looks()[p as usize];
            look.hovered = true;
            v.set(p, look);
        }
    }

    pub(super) fn update_selection(&mut self, next: Option<u16>) {
        if self.selected == next {
            return;
        }
        let prev = self.selected;
        self.selected = next;
        self.action_error = None;
        self.hud_dirty = true;
        let mut v = self.view.lock();
        if let Some(p) = prev
            && !self.multi_selected.contains(&p)
        {
            let mut look = v.looks()[p as usize];
            look.selected = false;
            v.set(p, look);
        }
        if let Some(p) = next {
            let mut look = v.looks()[p as usize];
            look.selected = true;
            v.set(p, look);
        }
        self.troops_dirty = true;
    }

    pub(super) fn toggle_multi_select(&mut self, prov: u16) {
        let mut v = self.view.lock();
        if let Some(pos) = self.multi_selected.iter().position(|&p| p == prov) {
            self.multi_selected.remove(pos);
            let mut look = v.looks()[prov as usize];
            look.selected = self.selected == Some(prov);
            v.set(prov, look);
        } else {
            self.multi_selected.push(prov);
            let mut look = v.looks()[prov as usize];
            look.selected = true;
            v.set(prov, look);
        }
        self.hud_dirty = true;
        self.troops_dirty = true;
    }

    pub(super) fn clear_multi_selection(&mut self) {
        if self.multi_selected.is_empty() {
            return;
        }
        let prev = std::mem::take(&mut self.multi_selected);
        let mut v = self.view.lock();
        for p in prev {
            if self.selected != Some(p) {
                let mut look = v.looks()[p as usize];
                look.selected = false;
                v.set(p, look);
            }
        }
        self.hud_dirty = true;
    }

    pub(super) fn select_box(&mut self, a: [f32; 2], b: [f32; 2]) {
        let min_x = a[0].min(b[0]);
        let max_x = a[0].max(b[0]);
        let min_y = a[1].min(b[1]);
        let max_y = a[1].max(b[1]);
        let player = self.sim.player();
        self.clear_multi_selection();
        let mut picked = Vec::new();
        for (i, prov) in self.sim.world().map().provinces.iter().enumerate() {
            let p = i as u16;
            if self.sim.world().controller(p) != Some(player) {
                continue;
            }
            let s = self.camera.world_to_screen(prov.center);
            if s[0] >= min_x && s[0] <= max_x && s[1] >= min_y && s[1] <= max_y {
                picked.push(p);
            }
        }
        if let Some(&first) = picked.first() {
            self.update_selection(Some(first));
            let mut v = self.view.lock();
            for &p in &picked {
                let mut look = v.looks()[p as usize];
                look.selected = true;
                v.set(p, look);
            }
            self.multi_selected = picked;
            self.hud_dirty = true;
        }
    }

    pub(super) fn snapshot_move_sources(&mut self) {
        self.move_sources = if !self.multi_selected.is_empty() {
            self.multi_selected.clone()
        } else if let Some(s) = self.selected {
            vec![s]
        } else {
            Vec::new()
        };
    }

    pub(super) fn flush_world(&mut self, owners_changed: bool) {
        if self.sim.world().dirty_count() > 0 {
            let mut v = self.view.lock();
            self.sim.apply_to(&mut v);
            if owners_changed {
                self.labels_dirty = true;
            }
            self.troops_dirty = true;
            self.hud_dirty = true;
        }
    }

    pub(super) fn province_name(&self, prov: u16) -> &str {
        self.sim.world().map().provinces.get(prov as usize).map_or("", |p| province_display_name(self.lang, &p.id, &p.name))
    }

    pub(super) fn country_name(&self, country: u16) -> &str {
        let Some(c) = self.sim.world().map().countries.get(country as usize) else { return "" };
        country_display_name(self.lang, &c.code, &c.name)
    }
}

/// Registers camera, game resource, UI views, and update systems directly in paused play mode.
pub fn setup(engine: &mut Engine, map: Arc<MapData>, initial_toast: Option<String>) -> SharedMapView {
    setup_mode(engine, map, false, initial_toast)
}

/// Registers camera, game resource, UI views, and update systems showing the Start screen.
pub fn setup_start_screen(engine: &mut Engine, map: Arc<MapData>, initial_toast: Option<String>) -> SharedMapView {
    setup_mode(engine, map, true, initial_toast)
}

fn setup_mode(engine: &mut Engine, map: Arc<MapData>, start_on_menu: bool, initial_toast: Option<String>) -> SharedMapView {
    ui::install(engine);
    let vp = initial_viewport(engine);
    let cfg = GameConfig {
        map_id: DEFAULT_MAP_ID,
        map_name: if Lang::default() == Lang::Tr { "Dünya" } else { "World" },
        player_code: "TR",
        viewport: vp,
        lang: Lang::default(),
        has_multiple_maps: false,
        start_on_menu,
        initial_toast,
    };
    let (view, mut game) = spawn_game(engine.world_mut(), map, cfg);
    game.refresh_continue_info(engine.resources());
    if let Some(hud) = engine.resources_mut().get_mut::<HudState>() {
        *hud = game.build_hud();
    }
    if let Some(views) = engine.resources_mut().get_mut::<UiViews>() {
        views.set_enabled(ui::TOP_BAR, !start_on_menu);
        views.set_enabled(ui::START_SCREEN, start_on_menu);
        views.set_enabled(ui::LOADER, false);
        views.set_enabled(ui::PANEL, false);
        views.set_enabled(ui::OUTCOME, false);
        views.set_enabled(ui::NOTIFICATIONS, false);
        views.set_enabled(ui::AUTOSAVE_SIGN, false);
        views.set_enabled(ui::HELP, false);
        views.set_enabled(ui::TOAST, game.toast.is_some());
    }
    engine.insert_resource(game);
    ensure_game_system(engine);
    view
}

/// Registers the `game_system` update system once.
pub fn ensure_game_system(engine: &mut Engine) {
    engine.add_system(Stage::Update, game_system).name("map_game_update");
}

/// Creates the camera entity, [`SharedMapView`], and [`MapGame`].
pub fn spawn_game(world: &mut World, map: Arc<MapData>, cfg: GameConfig<'_>) -> (SharedMapView, MapGame) {
    let view = SharedMapView::new(MapView::new(map.clone()));
    let cam_entity = world.spawn((Camera { zoom: 1.0, clear_color: [0.06, 0.14, 0.22, 1.0], ..Camera::new_2d() }, Transform::default()));
    let game = MapGame::new(map, view.clone(), cam_entity, cfg);
    apply_camera_entity(world, cam_entity, &game.camera);
    (view, game)
}

fn initial_viewport(engine: &Engine) -> (u32, u32) {
    let sz = engine.windows.size(WindowId::MAIN);
    if sz.0 > 0 && sz.1 > 0 { sz } else { engine.config().size }
}

pub(super) fn apply_camera_entity(world: &mut World, entity: Entity, camera: &MapCamera) {
    if let Ok(mut tr) = world.get::<&mut Transform>(entity) {
        tr.position = vec2(camera.position[0], camera.position[1]);
    }
    if let Ok(mut cam) = world.get::<&mut Camera>(entity) {
        cam.zoom = camera.zoom;
    }
}

fn game_system(cx: &mut Ctx<'_>) {
    let ui_msgs: Vec<UiMsg> = cx.events::<UiMsg>().iter().copied().collect();
    let Some(mut game) = cx.resources.remove::<MapGame>() else { return };

    let dt = cx.time.delta().clamp(0.0, 0.1);
    let win = cx.window;
    let vp = if win.size.0 > 0 && win.size.1 > 0 { win.size } else { game.camera.viewport() };
    if vp != game.camera.viewport() {
        game.camera.resize(vp);
    }

    let scale = if win.scale_factor.is_finite() && win.scale_factor > 0.0 { win.scale_factor as f32 } else { 1.0 };
    let win_logical = win.logical_size();
    let next_compact = win_logical.0 < ui::COMPACT_WIDTH_PX;
    let next_phone = win_logical.0 < ui::PHONE_WIDTH_PX;
    let next_panel_w = ui::panel_width_for_viewport(win_logical.0);
    if next_compact != game.compact_ui || next_phone != game.phone_ui || (next_panel_w - game.last_panel_w).abs() > 1.0 {
        game.compact_ui = next_compact;
        game.phone_ui = next_phone;
        game.last_panel_w = next_panel_w;
        game.hud_dirty = true;
        if let Some(tree) = cx.resources.get_mut::<UiTree>() {
            ui::sync_responsive_layers(tree, win_logical.0);
        }
    }

    if let Some((_, left)) = &mut game.toast {
        *left -= dt;
        if *left <= 0.0 {
            game.toast = None;
            game.hud_dirty = true;
        }
    }
    if game.autosave_sign_left > 0.0 {
        game.autosave_sign_left -= dt;
        if game.autosave_sign_left <= 0.0 {
            game.autosave_sign_left = 0.0;
            game.hud_dirty = true;
        }
    }
    game.tick_notifications(dt);

    if game.in_start_screen && game.continue_info.is_none() {
        game.refresh_continue_info(cx.resources);
    }

    // 1. UI button messages & direct input.
    input::handle_ui_messages(cx, &mut game, ui_msgs);
    input::handle_inputs(cx, &mut game, dt, vp);

    // 2. Fixed day simulation ticks when running.
    if !game.in_start_screen && !game.paused && game.sim.outcome() == crate::sim::GameOutcome::Playing {
        let interval = game.day_interval_seconds();
        game.day_accum += dt;
        let mut ticks = 0u32;
        let mut should_autosave = false;
        while game.day_accum >= interval && ticks < MAX_DAYS_PER_FRAME {
            game.day_accum -= interval;
            ticks += 1;
            let events = game.sim.step_day();
            game.troops_dirty = true;
            if game.handle_sim_events(&events) {
                should_autosave = true;
            }
        }
        if ticks == MAX_DAYS_PER_FRAME {
            game.day_accum = game.day_accum.min(interval);
        }
        if should_autosave && save_io::save_to_slot(cx.resources, &mut game, AUTO_SAVE_SLOT, true) {
            game.autosave_sign_left = AUTOSAVE_SIGN_SECONDS;
            game.hud_dirty = true;
        }
    }

    // 3. World-space overlays (country labels, troop pills, movement arrows, battle rings).
    game.sync_labels(cx.world, scale);
    game.sync_troop_pills(cx.world, scale);
    if let Some(draw) = cx.resources.get_mut::<DebugDraw2D>() {
        game.draw_debug_overlays(draw);
    }

    // 4. Push HUD snapshot & toggle views only when changed.
    if game.hud_dirty {
        let hud = game.build_hud();
        let show_start = hud.in_start_screen;
        let show_top = !hud.in_start_screen;
        let show_panel = !hud.in_start_screen && hud.selected.is_some();
        let show_outcome = hud.outcome.is_some();
        let show_notifs = !hud.in_start_screen && !hud.notifications.is_empty();
        let show_autosave = hud.show_autosave_sign;
        let show_help = hud.show_help;
        let show_toast = hud.toast.is_some();
        game.hud_dirty = false;
        if let Some(state) = cx.resources.get_mut::<HudState>() {
            *state = hud;
        }
        if let Some(views) = cx.resources.get_mut::<UiViews>() {
            views.set_enabled(ui::START_SCREEN, show_start);
            views.set_enabled(ui::TOP_BAR, show_top);
            views.set_enabled(ui::PANEL, show_panel);
            views.set_enabled(ui::OUTCOME, show_outcome);
            views.set_enabled(ui::NOTIFICATIONS, show_notifs);
            views.set_enabled(ui::AUTOSAVE_SIGN, show_autosave);
            views.set_enabled(ui::HELP, show_help);
            views.set_enabled(ui::TOAST, show_toast);
        }
    }

    // 5. Tooltip avoiding the hovered province's troop pill.
    let tip = game.tooltip_content();
    let ptr_logical = cx.game_input().mouse_pos().map(|(x, y)| (x / scale, y / scale));
    let avoid_rect = game.hovered_troop_rect();
    if let Some(mut widgets) = cx.resources.remove::<TooltipWidgets>() {
        if let Some(tree) = cx.resources.get_mut::<UiTree>() {
            ui::update_tooltip(tree, &mut widgets, tip, ptr_logical, win_logical, avoid_rect);
        }
        cx.resources.insert(widgets);
    }

    cx.resources.insert(game);
}

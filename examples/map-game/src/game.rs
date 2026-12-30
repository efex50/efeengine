//! Engine wiring: input handling, camera sync, province hover/selection, quick save/load (F5/F9),
//! UI state sync, localized country names, and world-space country labels with drop shadows.

use std::sync::Arc;

use efeengine_core::engine::resources::Resources;
use efeengine_core::input::{TouchPhase, WindowId};
use efeengine_core::prelude::*;
use efeengine_platform::ErrorKind;
use efeengine_storage::Saves;
use efeengine_ui::{UiTree, UiViews};
use efeengine_world_ui::{Anchor2D, Text2D};

use crate::camera::MapCamera;
use crate::country_names::country_display_name;
use crate::labels::{CountryLabel, LABEL_SHADOW_COLOR, compute_country_labels, layout_visible_labels};
use crate::map::MapData;
use crate::picking::ProvincePicker;
use crate::text::Lang;
use crate::ui::{self, HudState, SelectedProvinceView, TooltipWidgets, UiMsg};
use crate::view::{MapView, SharedMapView};
use crate::world::{DEFAULT_MAP_ID, OccupyOutcome, RuleError, SaveData, SaveError, WorldState};

/// Save slot used by quick save (F5) and quick load (F9).
pub const QUICK_SAVE_SLOT: &str = "quicksave";

const TOAST_SECONDS: f32 = 3.0;
const TAP_SLOP_PX: f32 = 10.0;
const WHEEL_ZOOM_STEP: f32 = 1.15;
const LABEL_EDGE_MARGIN_PX: f32 = 6.0;
const LABEL_SHADOW_OFFSET_PX: [f32; 2] = [1.0, 1.0];

type LabelCamKey = ([i32; 2], i32, (u32, u32), i32);

/// Main game state resource.
pub struct MapGame {
    pub world: WorldState,
    pub view: SharedMapView,
    pub picker: ProvincePicker,
    pub camera: MapCamera,
    pub camera_entity: Entity,
    pub lang: Lang,
    pub hovered: Option<u16>,
    pub selected: Option<u16>,
    has_multiple_maps: bool,
    is_touch: bool,
    compact_ui: bool,
    phone_ui: bool,
    last_panel_w: f32,
    toast: Option<(String, f32)>,
    action_error: Option<String>,
    labels: Vec<CountryLabel>,
    /// `(shadow, text)` entity pairs for currently visible labels, ordered shadow before text.
    label_entities: Vec<(Entity, Entity)>,
    visible_countries: Vec<u16>,
    last_label_cam: Option<LabelCamKey>,
    labels_dirty: bool,
    hud_dirty: bool,
    prev_touches: Vec<(u64, [f32; 2])>,
    tap_candidate: Option<(u64, [f32; 2])>,
    touch_moved: bool,
    is_dragging: bool,
}

/// Parameters for starting a campaign on a loaded map.
pub struct GameConfig<'a> {
    pub map_id: &'a str,
    pub player_code: &'a str,
    pub viewport: (u32, u32),
    pub lang: Lang,
    pub has_multiple_maps: bool,
    pub initial_toast: Option<String>,
}

impl MapGame {
    fn new(map: Arc<MapData>, view: SharedMapView, camera_entity: Entity, cfg: GameConfig<'_>) -> Self {
        let world = WorldState::with_map_and_player(map.clone(), cfg.map_id, cfg.player_code);
        let picker = ProvincePicker::new(map.clone());
        let camera = MapCamera::new(map.bounds, cfg.viewport);
        let labels = compute_country_labels(&map, world.owners(), cfg.lang);
        Self {
            world,
            view,
            picker,
            camera,
            camera_entity,
            lang: cfg.lang,
            hovered: None,
            selected: None,
            has_multiple_maps: cfg.has_multiple_maps,
            is_touch: false,
            compact_ui: false,
            phone_ui: false,
            last_panel_w: 356.0,
            toast: cfg.initial_toast.map(|m| (m, TOAST_SECONDS * 1.5)),
            action_error: None,
            labels,
            label_entities: Vec::new(),
            visible_countries: Vec::new(),
            last_label_cam: None,
            labels_dirty: true,
            hud_dirty: true,
            prev_touches: Vec::new(),
            tap_candidate: None,
            touch_moved: false,
            is_dragging: false,
        }
    }

    /// Removes the camera and all spawned label entities from `world`.
    pub fn despawn_entities(&mut self, world: &mut World) {
        for (shadow, text) in self.label_entities.drain(..) {
            let _ = world.despawn(shadow);
            let _ = world.despawn(text);
        }
        let _ = world.despawn(self.camera_entity);
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), TOAST_SECONDS));
        self.hud_dirty = true;
    }

    fn update_hover(&mut self, next: Option<u16>) {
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

    fn update_selection(&mut self, next: Option<u16>) {
        if self.selected == next {
            return;
        }
        let prev = self.selected;
        self.selected = next;
        self.action_error = None;
        self.hud_dirty = true;
        let mut v = self.view.lock();
        if let Some(p) = prev {
            let mut look = v.looks()[p as usize];
            look.selected = false;
            v.set(p, look);
        }
        if let Some(p) = next {
            let mut look = v.looks()[p as usize];
            look.selected = true;
            v.set(p, look);
        }
    }

    fn flush_world(&mut self, owners_changed: bool) {
        if self.world.dirty_count() > 0 {
            let mut v = self.view.lock();
            self.world.apply_to(&mut v);
            if owners_changed {
                self.labels_dirty = true;
            }
            self.hud_dirty = true;
        }
    }

    fn province_name(&self, prov: u16) -> &str {
        self.world.map().provinces.get(prov as usize).map_or("", |p| p.name.as_str())
    }

    fn country_name(&self, country: u16) -> &str {
        let Some(c) = self.world.map().countries.get(country as usize) else { return "" };
        country_display_name(self.lang, &c.code, &c.name)
    }

    fn do_attack(&mut self) {
        let Some(p) = self.selected else { return };
        let player = self.world.player();
        match self.world.occupy(p, player) {
            Ok(OccupyOutcome::Occupied { .. }) => {
                self.action_error = None;
                self.set_toast(self.lang.msg_occupied(self.province_name(p)));
                self.flush_world(false);
            }
            Ok(OccupyOutcome::Liberated { .. }) => {
                self.action_error = None;
                self.set_toast(self.lang.msg_liberated(self.province_name(p)));
                self.flush_world(false);
            }
            Err(err) => {
                self.action_error = Some(rule_error_text(self.lang, err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    fn do_liberate(&mut self) {
        let Some(p) = self.selected else { return };
        let player = self.world.player();
        match self.world.liberate(p, player) {
            Ok(_) => {
                self.action_error = None;
                self.set_toast(self.lang.msg_liberated(self.province_name(p)));
                self.flush_world(false);
            }
            Err(err) => {
                self.action_error = Some(rule_error_text(self.lang, err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    fn do_annex(&mut self) {
        let Some(p) = self.selected else { return };
        let player = self.world.player();
        match self.world.annex(p, player) {
            Ok(_) => {
                self.action_error = None;
                self.set_toast(self.lang.msg_annexed(self.province_name(p)));
                self.flush_world(true);
            }
            Err(err) => {
                self.action_error = Some(rule_error_text(self.lang, err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    fn do_peace(&mut self) {
        let Some(p) = self.selected else { return };
        let Some(target) = self.world.owner(p) else { return };
        let player = self.world.player();
        match self.world.annex_country(target, player) {
            Ok(list) => {
                self.action_error = None;
                let name = self.country_name(target).to_string();
                self.set_toast(self.lang.msg_peace(&name, list.len()));
                self.flush_world(true);
            }
            Err(err) => {
                self.action_error = Some(rule_error_text(self.lang, err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    fn do_play_as(&mut self) {
        let Some(p) = self.selected else { return };
        let Some(target) = self.world.owner(p) else { return };
        if target == self.world.player() {
            self.action_error = Some(self.lang.hint_same_country().to_string());
            self.hud_dirty = true;
            return;
        }
        if self.world.set_player(target).is_ok() {
            self.action_error = None;
            let name = self.country_name(target).to_string();
            self.set_toast(self.lang.msg_playing_as(&name));
            self.hud_dirty = true;
        }
    }

    fn build_hud(&self) -> HudState {
        let map = self.world.map();
        let player = self.world.player();
        let p_country = map.countries.get(player as usize);
        let totals = self.world.country_totals(player);
        let selected = self.selected.and_then(|p| {
            let prov = map.provinces.get(p as usize)?;
            let owner_idx = self.world.owner(p)?;
            let owner = map.countries.get(owner_idx as usize)?;
            let owner_name = country_display_name(self.lang, &owner.code, &owner.name).to_string();
            let occ_idx = self.world.occupier(p);
            let occupier = occ_idx
                .and_then(|i| map.countries.get(i as usize))
                .map(|c| (country_display_name(self.lang, &c.code, &c.name).to_string(), c.code.clone()));

            let will_liberate = owner_idx == player && occ_idx.is_some();
            let (can_attack, attack_hint) = if owner_idx == player && occ_idx.is_none() {
                (false, Some(self.lang.hint_already_owned().to_string()))
            } else if owner_idx == player && occ_idx.is_some() {
                (true, Some(self.lang.hint_will_liberate().to_string()))
            } else if occ_idx == Some(player) {
                (false, Some(self.lang.hint_already_occupied().to_string()))
            } else if !self.world.is_reachable(p, player) {
                (false, Some(self.lang.hint_unreachable().to_string()))
            } else {
                (true, None)
            };

            Some(SelectedProvinceView {
                id: prov.id.clone(),
                name: prov.name.clone(),
                owner_name,
                owner_code: owner.code.clone(),
                owner_color: owner.color,
                occupier,
                neighbours: prov.neighbours.len(),
                area_km2: prov.area_km2,
                can_attack,
                will_liberate,
                attack_hint,
                can_liberate: occ_idx.is_some_and(|occ| occ == player || owner_idx == player),
                can_annex: occ_idx == Some(player),
                peace_count: self.world.occupied_of_by(owner_idx, player),
                is_player_country: owner_idx == player,
            })
        });

        HudState {
            lang: self.lang,
            is_touch: self.is_touch,
            compact: self.compact_ui,
            phone: self.phone_ui,
            has_multiple_maps: self.has_multiple_maps,
            panel_width: self.last_panel_w,
            player_name: p_country.map_or_else(|| "—".into(), |c| country_display_name(self.lang, &c.code, &c.name).to_string()),
            player_code: p_country.map_or_default(|c| c.code.clone()),
            player_color: p_country.map_or([90, 90, 90], |c| c.color),
            province_count: totals.provinces,
            total_area_km2: totals.area_km2,
            occupied_count: totals.occupied_by,
            selected,
            toast: self.toast.as_ref().map(|(m, _)| m.clone()),
            action_error: self.action_error.clone(),
        }
    }

    fn tooltip_content(&self) -> Option<(String, String, Option<String>)> {
        if self.is_dragging {
            return None;
        }
        let p = self.hovered?;
        let map = self.world.map();
        let prov = map.provinces.get(p as usize)?;
        let owner = map.countries.get(self.world.owner(p)? as usize)?;
        let owner_name = country_display_name(self.lang, &owner.code, &owner.name);
        let occ = self.world.occupier(p).and_then(|i| map.countries.get(i as usize)).map(|c| {
            let occ_name = country_display_name(self.lang, &c.code, &c.name);
            format!("{}: {} ({})", self.lang.occupier(), occ_name, c.code)
        });
        Some((prov.name.clone(), format!("{owner_name} ({})", owner.code), occ))
    }

    fn sync_labels(&mut self, world: &mut World, scale_factor: f32) {
        let recomputed = self.labels_dirty;
        if self.labels_dirty {
            self.labels = compute_country_labels(self.world.map(), self.world.owners(), self.lang);
            self.labels_dirty = false;
            self.last_label_cam = None;
        }

        let cam_key: LabelCamKey = (
            [(self.camera.position[0] * 10.0).round() as i32, (self.camera.position[1] * 10.0).round() as i32],
            (self.camera.zoom * 1000.0).round() as i32,
            self.camera.viewport(),
            (scale_factor * 100.0).round() as i32,
        );
        if !recomputed && self.last_label_cam == Some(cam_key) {
            return;
        }
        self.last_label_cam = Some(cam_key);

        let win_logical_w = self.camera.viewport().0 as f32 / scale_factor.max(0.01);
        let top_inset = ui::top_bar_reserved_px(win_logical_w);
        let visible = layout_visible_labels(&self.labels, &self.camera, scale_factor, top_inset, LABEL_EDGE_MARGIN_PX);

        // Reuse existing entities when the visible country set is unchanged and labels were not
        // recomputed; otherwise rebuild in shadow-then-text order so shadows stay behind text.
        let same_set = !recomputed
            && self.visible_countries.len() == visible.len()
            && self.visible_countries.iter().zip(visible.iter()).all(|(&a, b)| a == b.country);

        if same_set && self.label_entities.len() == visible.len() {
            for (vis, &(shadow_e, text_e)) in visible.iter().zip(self.label_entities.iter()) {
                if let Ok(mut t) = world.get::<&mut Text2D>(text_e)
                    && (t.size - vis.size).abs() > 0.25
                {
                    t.size = vis.size;
                }
                if let Ok(mut s) = world.get::<&mut Text2D>(shadow_e)
                    && (s.size - vis.size).abs() > 0.25
                {
                    s.size = vis.size;
                }
            }
            return;
        }

        for (shadow_e, text_e) in self.label_entities.drain(..) {
            let _ = world.despawn(shadow_e);
            let _ = world.despawn(text_e);
        }
        self.visible_countries.clear();
        for vis in &visible {
            let label = &self.labels[vis.label_index];
            let anchor = Anchor2D::point(vec2(label.position[0], label.position[1]));
            let shadow_e = world.spawn((
                anchor.with_offset(vec2(LABEL_SHADOW_OFFSET_PX[0], LABEL_SHADOW_OFFSET_PX[1])),
                Text2D { text: label.name.clone(), size: vis.size, color: LABEL_SHADOW_COLOR, bold: true },
            ));
            let text_e = world.spawn((anchor, Text2D { text: label.name.clone(), size: vis.size, color: label.color, bold: true }));
            self.label_entities.push((shadow_e, text_e));
            self.visible_countries.push(vis.country);
        }
    }
}

/// Registers camera, game resource, UI views, and update systems for a ready map (used by tests and
/// direct setup).
pub fn setup(engine: &mut Engine, map: Arc<MapData>, initial_toast: Option<String>) -> SharedMapView {
    ui::install(engine);
    let vp = initial_viewport(engine);
    let cfg = GameConfig {
        map_id: DEFAULT_MAP_ID,
        player_code: "TR",
        viewport: vp,
        lang: Lang::default(),
        has_multiple_maps: false,
        initial_toast,
    };
    let (view, game) = spawn_game(engine.world_mut(), map, cfg);
    if let Some(hud) = engine.resources_mut().get_mut::<HudState>() {
        *hud = game.build_hud();
    }
    if let Some(views) = engine.resources_mut().get_mut::<UiViews>() {
        views.set_enabled(ui::TOP_BAR, true);
        views.set_enabled(ui::LOADER, false);
        views.set_enabled(ui::PANEL, false);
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

/// Creates the camera entity, [`SharedMapView`], and [`MapGame`] inside an active system or setup.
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

fn apply_camera_entity(world: &mut World, entity: Entity, camera: &MapCamera) {
    if let Ok(mut tr) = world.get::<&mut Transform>(entity) {
        tr.position = vec2(camera.position[0], camera.position[1]);
    }
    if let Ok(mut cam) = world.get::<&mut Camera>(entity) {
        cam.zoom = camera.zoom;
    }
}

fn rule_error_text(lang: Lang, err: RuleError) -> &'static str {
    match err {
        RuleError::NotReachable { .. } => lang.hint_unreachable(),
        RuleError::AlreadyOwned { .. } => lang.hint_already_owned(),
        RuleError::AlreadyOccupied { .. } => lang.hint_already_occupied(),
        RuleError::NotOccupied { .. } => lang.hint_not_occupied(),
        RuleError::CannotLiberate { .. } => lang.hint_cannot_liberate(),
        RuleError::NotOccupier { .. } => lang.hint_not_occupier(),
        RuleError::NothingToAnnex { .. } => lang.hint_nothing_to_annex(),
        RuleError::InvalidProvince(_) | RuleError::InvalidCountry(_) => lang.hint_unreachable(),
    }
}

fn quick_save(resources: &Resources, game: &mut MapGame) {
    let data = game.world.to_save();
    let Some(saves) = resources.get::<Saves>() else {
        game.set_toast(game.lang.msg_storage_unavailable());
        return;
    };
    match saves.set_ron(QUICK_SAVE_SLOT, &data) {
        Ok(()) => game.set_toast(game.lang.msg_saved(game.is_touch)),
        Err(e) if e.kind == ErrorKind::NotReady => game.set_toast(game.lang.msg_storage_unavailable()),
        Err(e) => {
            let msg = game.lang.msg_save_failed(&e.to_string());
            global_warn(&format!("[map_game] {msg}"));
            game.set_toast(msg);
        }
    }
}

fn quick_load(resources: &Resources, game: &mut MapGame) {
    let Some(saves) = resources.get::<Saves>() else {
        game.set_toast(game.lang.msg_storage_unavailable());
        return;
    };
    match saves.get_ron::<SaveData>(QUICK_SAVE_SLOT) {
        Ok(Some(data)) => match game.world.apply_save(&data) {
            Ok(report) => {
                for w in &report.warnings {
                    global_warn(&format!("[map_game] save warning: {w}"));
                }
                game.flush_world(true);
                game.action_error = None;
                game.hud_dirty = true;
                game.set_toast(game.lang.msg_loaded(report.warnings.len(), game.is_touch));
            }
            Err(SaveError::MapMismatch { saved, current }) => {
                let msg = game.lang.msg_save_map_mismatch(&saved, &current);
                global_warn(&format!("[map_game] {msg}"));
                game.set_toast(msg);
            }
        },
        Ok(None) => game.set_toast(game.lang.msg_no_save()),
        Err(e) if e.kind == ErrorKind::NotReady => game.set_toast(game.lang.msg_storage_unavailable()),
        Err(e) => {
            let msg = game.lang.msg_load_failed(&e.to_string());
            global_warn(&format!("[map_game] {msg}"));
            game.set_toast(msg);
        }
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
            ui::sync_panel_layer(tree, win_logical.0);
        }
    }

    // Toast timeout.
    if let Some((_, left)) = &mut game.toast {
        *left -= dt;
        if *left <= 0.0 {
            game.toast = None;
            game.hud_dirty = true;
        }
    }

    // 1. UI button messages.
    for msg in ui_msgs {
        match msg {
            UiMsg::ToggleLang => {
                game.lang = game.lang.toggle();
                game.labels_dirty = true;
                game.hud_dirty = true;
            }
            UiMsg::QuickSave => quick_save(cx.resources, &mut game),
            UiMsg::QuickLoad => quick_load(cx.resources, &mut game),
            UiMsg::Attack => game.do_attack(),
            UiMsg::Liberate => game.do_liberate(),
            UiMsg::Annex => game.do_annex(),
            UiMsg::Peace => game.do_peace(),
            UiMsg::PlayAs => game.do_play_as(),
            UiMsg::ClosePanel => game.update_selection(None),
            UiMsg::OpenMapPicker | UiMsg::SelectMap(_) | UiMsg::RetryLoad => {}
        }
    }

    // 2. Keyboard input (filtered by UI keyboard capture).
    let gi = cx.game_input();
    let pan_x =
        f32::from(gi.pressed(KeyCode::D) || gi.pressed(KeyCode::Right)) - f32::from(gi.pressed(KeyCode::A) || gi.pressed(KeyCode::Left));
    let pan_y =
        f32::from(gi.pressed(KeyCode::W) || gi.pressed(KeyCode::Up)) - f32::from(gi.pressed(KeyCode::S) || gi.pressed(KeyCode::Down));
    if pan_x != 0.0 || pan_y != 0.0 {
        game.camera.pan_keyboard([pan_x, pan_y], dt);
    }
    if gi.just_pressed(KeyCode::O) {
        game.do_attack();
    }
    if gi.just_pressed(KeyCode::L) {
        game.do_liberate();
    }
    if gi.just_pressed(KeyCode::X) {
        game.do_annex();
    }
    if gi.just_pressed(KeyCode::P) {
        game.do_peace();
    }
    if gi.just_pressed(KeyCode::Escape) {
        game.update_selection(None);
    }
    if gi.just_pressed(KeyCode::Home) {
        game.camera.fit_world();
    }
    if gi.just_pressed(KeyCode::F5) {
        quick_save(cx.resources, &mut game);
    }
    if gi.just_pressed(KeyCode::F9) {
        quick_load(cx.resources, &mut game);
    }

    // 3. Mouse drag, wheel zoom, hover, and left-click selection (filtered by UI pointer capture).
    let pointer = gi.mouse_pos();
    let dragging_mouse = gi.mouse_pressed(MouseButton::Middle) || gi.mouse_pressed(MouseButton::Right);
    let left_clicked = gi.mouse_just_pressed(MouseButton::Left);
    if dragging_mouse {
        let (dx, dy) = gi.mouse_delta();
        if dx != 0.0 || dy != 0.0 {
            game.camera.pan_screen_delta([dx, dy]);
        }
    }
    let wheel_y = gi.wheel().1;
    if wheel_y != 0.0 {
        let cursor = pointer.map_or([vp.0 as f32 * 0.5, vp.1 as f32 * 0.5], |(x, y)| [x, y]);
        game.camera.zoom_at(cursor, WHEEL_ZOOM_STEP.powf(wheel_y));
    }

    // 4. Touch: one-finger drag, two-finger pinch, tap-to-select, and touch-device hint toggle.
    let pointer_captured = cx.input.capture().pointer;
    let active_touches: Vec<(u64, [f32; 2])> = cx.input.touches().map(|(id, (x, y))| (id, [x, y])).collect();
    let mut tap_pos: Option<[f32; 2]> = None;
    let mut dragging_touch = false;

    for ev in cx.input.events() {
        if let efeengine_core::input::InputEventKind::Touch { id, phase, pos } = ev.kind {
            if !game.is_touch {
                game.is_touch = true;
                game.hud_dirty = true;
            }
            match phase {
                TouchPhase::Started if !ev.captured && !pointer_captured => {
                    if active_touches.len() == 1 {
                        game.tap_candidate = Some((id, [pos.0, pos.1]));
                        game.touch_moved = false;
                    } else {
                        game.tap_candidate = None;
                        game.touch_moved = true;
                    }
                }
                TouchPhase::Ended => {
                    if let Some((cand_id, _)) = game.tap_candidate
                        && cand_id == id
                        && !game.touch_moved
                        && !ev.captured
                        && !pointer_captured
                    {
                        tap_pos = Some([pos.0, pos.1]);
                    }
                    if active_touches.is_empty() {
                        game.tap_candidate = None;
                        game.touch_moved = false;
                    }
                }
                TouchPhase::Cancelled => {
                    game.tap_candidate = None;
                    game.touch_moved = false;
                }
                _ => {}
            }
        }
    }

    if !pointer_captured {
        match (game.prev_touches.as_slice(), active_touches.as_slice()) {
            ([(id0, p0)], [(id1, p1)]) if id0 == id1 => {
                let d = [p1[0] - p0[0], p1[1] - p0[1]];
                if d[0] != 0.0 || d[1] != 0.0 {
                    game.camera.pan_screen_delta(d);
                    dragging_touch = true;
                }
                if let Some((_, start)) = game.tap_candidate {
                    let moved = ((p1[0] - start[0]).powi(2) + (p1[1] - start[1]).powi(2)).sqrt();
                    if moved > TAP_SLOP_PX {
                        game.touch_moved = true;
                    }
                }
            }
            (prev, curr) if prev.len() >= 2 && curr.len() >= 2 => {
                if let (Some((_, pa)), Some((_, pb))) =
                    (prev.iter().find(|(id, _)| *id == curr[0].0), prev.iter().find(|(id, _)| *id == curr[1].0))
                {
                    game.camera.pinch(*pa, *pb, curr[0].1, curr[1].1);
                    game.touch_moved = true;
                    dragging_touch = true;
                }
            }
            _ => {}
        }
    }
    game.prev_touches = active_touches;
    game.is_dragging = dragging_mouse || dragging_touch;

    // 5. Smooth camera and push to the engine's Camera + Transform.
    game.camera.step(dt);
    apply_camera_entity(cx.world, game.camera_entity, &game.camera);

    // 6. Hover and click picking (using updated camera).
    if let Some((mx, my)) = pointer {
        let world_pt = game.camera.screen_to_world([mx, my]);
        let hit = game.picker.pick(world_pt);
        game.update_hover(hit);
        if left_clicked {
            game.update_selection(hit);
        }
    } else {
        game.update_hover(None);
    }
    if let Some(pos) = tap_pos {
        let hit = game.picker.pick(game.camera.screen_to_world(pos));
        game.update_selection(hit);
    }

    // 7. World-space country name labels (skipped when camera and owners are unchanged).
    game.sync_labels(cx.world, scale);

    // 8. Push HUD snapshot & visibility only when changed.
    if game.hud_dirty {
        let hud = game.build_hud();
        let has_selected = hud.selected.is_some();
        let has_toast = hud.toast.is_some();
        game.hud_dirty = false;
        if let Some(state) = cx.resources.get_mut::<HudState>() {
            *state = hud;
        }
        if let Some(views) = cx.resources.get_mut::<UiViews>() {
            views.set_enabled(ui::PANEL, has_selected);
            views.set_enabled(ui::TOAST, has_toast);
        }
    }

    // 9. Update cursor-following tooltip.
    let tip = game.tooltip_content();
    let ptr_logical = pointer.map(|(x, y)| (x / scale, y / scale));
    if let Some(mut widgets) = cx.resources.remove::<TooltipWidgets>() {
        if let Some(tree) = cx.resources.get_mut::<UiTree>() {
            ui::update_tooltip(tree, &mut widgets, tip, ptr_logical, win_logical);
        }
        cx.resources.insert(widgets);
    }

    cx.resources.insert(game);
}

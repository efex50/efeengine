//! Input handling: mouse selection, shift-click/box multi-select, right-click move/attack,
//! move-mode touch/mouse targeting, drag pan, wheel zoom, and pinch gestures.

use efeengine_core::input::TouchPhase;
use efeengine_core::prelude::*;

use crate::sim::{PeaceKind, SimCommand};
use crate::ui::UiMsg;

use super::save_io::{AUTO_SAVE_SLOT, QUICK_SAVE_SLOT, load_from_slot, save_to_slot};
use super::{MapGame, WHEEL_ZOOM_STEP};

const TAP_SLOP_PX: f32 = 10.0;
const RIGHT_CLICK_SLOP_PX: f32 = 8.0;

pub(super) fn handle_ui_messages(cx: &mut Ctx<'_>, game: &mut MapGame, ui_msgs: Vec<UiMsg>) {
    for msg in ui_msgs {
        match msg {
            UiMsg::ToggleLang => {
                game.lang = game.lang.toggle();
                game.labels_dirty = true;
                game.hud_dirty = true;
            }
            UiMsg::TogglePause => game.toggle_pause(),
            UiMsg::SetSpeed(s) => game.set_speed(s),
            UiMsg::ToggleAutoDefense => {
                game.sim.set_auto_defense(!game.sim.auto_defense());
                game.hud_dirty = true;
            }
            UiMsg::QuickSave => {
                save_to_slot(cx.resources, game, QUICK_SAVE_SLOT, false);
            }
            UiMsg::QuickLoad => {
                load_from_slot(cx.resources, game, QUICK_SAVE_SLOT);
            }
            UiMsg::OpenMenu => {
                game.in_start_screen = true;
                game.show_help = false;
                game.paused = true;
                game.move_mode = false;
                game.clear_multi_selection();
                game.refresh_continue_info(cx.resources);
                game.hud_dirty = true;
            }
            UiMsg::ToggleHelp => {
                game.show_help = !game.show_help;
                game.hud_dirty = true;
            }
            UiMsg::CloseHelp => {
                game.show_help = false;
                game.hud_dirty = true;
            }
            UiMsg::SelectDifficulty(d) => {
                game.sim.set_difficulty(d);
                game.hud_dirty = true;
            }
            UiMsg::StartGame => {
                game.in_start_screen = false;
                game.show_help = false;
                game.paused = true;
                game.has_unpaused = false;
                game.troops_dirty = true;
                game.hud_dirty = true;
                game.focus_player_country();
            }
            UiMsg::ContinueGame => {
                let slot = game.continue_info.as_ref().map_or(AUTO_SAVE_SLOT, |c| c.slot);
                load_from_slot(cx.resources, game, slot);
            }
            UiMsg::ClosePanel => {
                game.move_mode = false;
                game.update_selection(None);
                game.clear_multi_selection();
            }
            UiMsg::Recruit(amt) => game.do_recruit(amt),
            UiMsg::RecruitAlongBorder => game.do_recruit_along_border(),
            UiMsg::AttackAlongFront => game.do_attack_along_front(),
            UiMsg::FocusNotification(idx) => {
                if let Some(pos) = game.notifications.get(idx).and_then(|n| n.focus_pos) {
                    game.camera.focus_point(pos);
                }
            }
            UiMsg::ToggleMoveMode => {
                game.move_mode = !game.move_mode;
                if game.move_mode {
                    game.snapshot_move_sources();
                }
                game.hud_dirty = true;
            }
            UiMsg::SetMoveRatio(pct) => {
                game.move_ratio_pct = if pct <= 50 { 50 } else { 100 };
                game.hud_dirty = true;
            }
            UiMsg::MoveToSelected => {
                if let Some(target) = game.selected {
                    game.do_move_from_sources(target);
                }
            }
            UiMsg::DeclareWar => game.do_diplomacy_war(),
            UiMsg::WhitePeace => game.do_diplomacy_peace(PeaceKind::WhitePeace),
            UiMsg::AnnexPeace => game.do_diplomacy_peace(PeaceKind::AnnexOccupied),
            UiMsg::AcceptPeaceOffer => game.do_accept_peace_offer(),
            UiMsg::RejectPeaceOffer => {
                if let Some(target) = game.foreign_country_of_selected() {
                    game.sim.reject_peace_offer(target);
                    game.hud_dirty = true;
                }
            }
            UiMsg::ContinueForever => {
                game.sim.continue_after_victory();
                game.hud_dirty = true;
            }
            UiMsg::NewGame => game.reset_campaign(cx.resources),
            UiMsg::OpenMapPicker | UiMsg::SelectMap(_) | UiMsg::RetryLoad => {}
        }
    }
}

pub(super) fn handle_inputs(cx: &mut Ctx<'_>, game: &mut MapGame, dt: f32, vp: (u32, u32)) {
    let gi = cx.game_input();
    let pan_x =
        f32::from(gi.pressed(KeyCode::D) || gi.pressed(KeyCode::Right)) - f32::from(gi.pressed(KeyCode::A) || gi.pressed(KeyCode::Left));
    let pan_y =
        f32::from(gi.pressed(KeyCode::W) || gi.pressed(KeyCode::Up)) - f32::from(gi.pressed(KeyCode::S) || gi.pressed(KeyCode::Down));
    if pan_x != 0.0 || pan_y != 0.0 {
        game.camera.pan_keyboard([pan_x, pan_y], dt);
    }

    if !game.in_start_screen {
        if gi.just_pressed(KeyCode::Space) {
            game.toggle_pause();
        }
        if gi.just_pressed(KeyCode::Key1) {
            game.set_speed(1);
        }
        if gi.just_pressed(KeyCode::Key2) {
            game.set_speed(2);
        }
        if gi.just_pressed(KeyCode::Key3) {
            game.set_speed(3);
        }
    }
    if gi.just_pressed(KeyCode::Escape) {
        if game.show_help {
            game.show_help = false;
            game.hud_dirty = true;
        } else if game.move_mode {
            game.move_mode = false;
            game.hud_dirty = true;
        } else {
            game.update_selection(None);
            game.clear_multi_selection();
        }
    }
    if gi.just_pressed(KeyCode::Home) {
        game.camera.fit_world();
    }
    if gi.just_pressed(KeyCode::F5) && !game.in_start_screen {
        save_to_slot(cx.resources, game, QUICK_SAVE_SLOT, false);
    }
    if gi.just_pressed(KeyCode::F9) && !game.in_start_screen {
        load_from_slot(cx.resources, game, QUICK_SAVE_SLOT);
    }

    let shift_held = gi.pressed(KeyCode::LShift) || gi.pressed(KeyCode::RShift);
    let pointer = gi.mouse_pos();
    let dragging_mid = gi.mouse_pressed(MouseButton::Middle);
    let right_pressed = gi.mouse_pressed(MouseButton::Right);
    let right_just_pressed = gi.mouse_just_pressed(MouseButton::Right);
    let right_just_released = gi.mouse_just_released(MouseButton::Right);
    let left_just_pressed = gi.mouse_just_pressed(MouseButton::Left);
    let left_pressed = gi.mouse_pressed(MouseButton::Left);
    let left_just_released = gi.mouse_just_released(MouseButton::Left);

    if right_just_pressed {
        game.right_down_pos = pointer.map(|(x, y)| [x, y]);
        game.right_dragged = false;
    }
    let mut dragging_mouse = false;
    if dragging_mid || right_pressed {
        let (dx, dy) = gi.mouse_delta();
        if dx != 0.0 || dy != 0.0 {
            if right_pressed
                && let Some(start) = game.right_down_pos
                && let Some((mx, my)) = pointer
                && ((mx - start[0]).powi(2) + (my - start[1]).powi(2)).sqrt() > RIGHT_CLICK_SLOP_PX
            {
                game.right_dragged = true;
            }
            if dragging_mid || game.right_dragged {
                game.camera.pan_screen_delta([dx, dy]);
                dragging_mouse = true;
            }
        }
    }

    let wheel_y = gi.wheel().1;
    if wheel_y != 0.0 {
        let cursor = pointer.map_or([vp.0 as f32 * 0.5, vp.1 as f32 * 0.5], |(x, y)| [x, y]);
        game.camera.zoom_at(cursor, WHEEL_ZOOM_STEP.powf(wheel_y));
    }

    // Touch controls: one-finger drag, two-finger pinch, tap-to-select or move-target.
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
                if let Some((_, start)) = game.tap_candidate
                    && ((p1[0] - start[0]).powi(2) + (p1[1] - start[1]).powi(2)).sqrt() > TAP_SLOP_PX
                {
                    game.touch_moved = true;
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

    // Advance camera before picking.
    game.camera.step(dt);
    super::apply_camera_entity(cx.world, game.camera_entity, &game.camera);

    // Shift box-select drag lifecycle.
    if shift_held
        && left_just_pressed
        && !game.in_start_screen
        && let Some((mx, my)) = pointer
    {
        game.box_start = Some([mx, my]);
        game.box_current = Some([mx, my]);
    }
    if left_pressed
        && game.box_start.is_some()
        && let Some((mx, my)) = pointer
    {
        game.box_current = Some([mx, my]);
    }
    let mut completed_box: Option<([f32; 2], [f32; 2])> = None;
    if left_just_released
        && let (Some(a), Some(b)) = (game.box_start.take(), game.box_current.take())
        && ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt() > RIGHT_CLICK_SLOP_PX
    {
        completed_box = Some((a, b));
    }
    if let Some((a, b)) = completed_box {
        game.select_box(a, b);
    }

    // Hover & click picking.
    if let Some((mx, my)) = pointer {
        let hit = game.picker.pick(game.camera.screen_to_world([mx, my]));
        game.update_hover(hit);
        if left_just_pressed && completed_box.is_none() {
            game.handle_primary_pick(hit, shift_held);
        }
        if right_just_released
            && !game.right_dragged
            && !game.in_start_screen
            && let Some(target) = hit
        {
            game.snapshot_move_sources();
            game.do_move_from_sources(target);
        }
    } else {
        game.update_hover(None);
    }
    if right_just_released {
        game.right_down_pos = None;
        game.right_dragged = false;
    }
    if let Some(pos) = tap_pos {
        let hit = game.picker.pick(game.camera.screen_to_world(pos));
        game.handle_primary_pick(hit, false);
    }
}

impl MapGame {
    pub(super) fn handle_primary_pick(&mut self, hit: Option<u16>, shift_held: bool) {
        if self.in_start_screen {
            if let Some(p) = hit
                && let Some(owner) = self.sim.world().owner(p)
                && self.sim.set_player(owner).is_ok()
            {
                self.hud_dirty = true;
            }
            return;
        }
        if self.move_mode {
            if let Some(target) = hit {
                self.do_move_from_sources(target);
            }
            self.move_mode = false;
            self.hud_dirty = true;
            return;
        }
        if shift_held
            && let Some(p) = hit
            && self.sim.world().controller(p) == Some(self.sim.player())
        {
            self.toggle_multi_select(p);
            self.update_selection(Some(p));
            return;
        }
        self.clear_multi_selection();
        self.update_selection(hit);
    }

    pub(super) fn do_recruit(&mut self, amount: u32) {
        let Some(p) = self.selected else { return };
        let player = self.sim.player();
        let req = if amount == u32::MAX { self.sim.max_affordable_recruit(player) } else { amount };
        if req == 0 {
            self.action_error = Some(self.lang.sim_error_text(&crate::sim::SimError::InsufficientFunds).to_string());
            self.hud_dirty = true;
            return;
        }
        match self.sim.apply_command(SimCommand::Recruit { country: player, province: p, amount: req }) {
            Ok(_) => {
                self.action_error = None;
                self.sim.refresh_rates();
                self.troops_dirty = true;
                self.hud_dirty = true;
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    pub(super) fn do_move_from_sources(&mut self, target: u16) {
        let player = self.sim.player();
        let sources: Vec<u16> = if !self.move_sources.is_empty() {
            self.move_sources.clone()
        } else if !self.multi_selected.is_empty() {
            self.multi_selected.clone()
        } else if let Some(s) = self.selected {
            vec![s]
        } else {
            return;
        };

        let mut sent_any = false;
        let mut last_err = None;
        for src in sources {
            if src == target || self.sim.world().controller(src) != Some(player) {
                continue;
            }
            let have = self.sim.troops(src);
            if have == 0 {
                continue;
            }
            let amount = if self.move_ratio_pct <= 50 { (have / 2).max(1) } else { have };
            match self.sim.apply_command(SimCommand::Move { country: player, from: src, to: target, amount }) {
                Ok(_) => sent_any = true,
                Err(e) => last_err = Some(e),
            }
        }
        if sent_any {
            self.action_error = None;
            self.troops_dirty = true;
            self.hud_dirty = true;
        } else if let Some(err) = last_err {
            self.action_error = Some(self.lang.sim_error_text(&err).to_string());
            self.hud_dirty = true;
        }
    }

    pub(super) fn foreign_country_of_selected(&self) -> Option<u16> {
        let p = self.selected?;
        let player = self.sim.player();
        let owner = self.sim.world().owner(p)?;
        if owner != player { Some(owner) } else { self.sim.world().occupier(p).filter(|&c| c != player) }
    }

    pub(super) fn do_diplomacy_war(&mut self) {
        let Some(target) = self.foreign_country_of_selected() else { return };
        let player = self.sim.player();
        match self.sim.apply_command(SimCommand::DeclareWar { by: player, target }) {
            Ok(evs) => {
                self.action_error = None;
                let _ = self.handle_sim_events(&evs);
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    pub(super) fn do_recruit_along_border(&mut self) {
        let Some(enemy) = self.foreign_country_of_selected() else { return };
        let player = self.sim.player();
        match self.sim.recruit_along_border(player, enemy) {
            Ok((troops, provs)) => {
                self.action_error = None;
                self.troops_dirty = true;
                self.set_toast(self.lang.msg_border_recruited(troops, provs));
            }
            Err(crate::sim::SimError::NotAdjacent) => {
                self.action_error = Some(self.lang.msg_no_border_provinces().to_string());
                self.hud_dirty = true;
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    pub(super) fn do_attack_along_front(&mut self) {
        let Some(enemy) = self.foreign_country_of_selected() else { return };
        let player = self.sim.player();
        match self.sim.attack_along_front(player, enemy) {
            Ok((troops, attacks)) if attacks > 0 => {
                self.action_error = None;
                self.troops_dirty = true;
                self.set_toast(self.lang.msg_front_attacked(troops, attacks));
            }
            Ok(_) => {
                self.action_error = Some(self.lang.msg_no_front_attacks().to_string());
                self.hud_dirty = true;
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    pub(super) fn do_diplomacy_peace(&mut self, kind: PeaceKind) {
        let Some(target) = self.foreign_country_of_selected() else { return };
        let player = self.sim.player();
        match self.sim.apply_command(SimCommand::OfferPeace { by: player, target, kind }) {
            Ok(evs) => {
                self.action_error = None;
                let _ = self.handle_sim_events(&evs);
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }

    pub(super) fn do_accept_peace_offer(&mut self) {
        let Some(target) = self.foreign_country_of_selected() else { return };
        match self.sim.accept_peace_offer(target) {
            Ok(evs) => {
                self.action_error = None;
                let _ = self.handle_sim_events(&evs);
                self.troops_dirty = true;
            }
            Err(err) => {
                self.action_error = Some(self.lang.sim_error_text(&err).to_string());
                self.hud_dirty = true;
            }
        }
    }
}

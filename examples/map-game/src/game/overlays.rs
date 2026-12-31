//! World-space overlays: country name labels, zoom-gated troop pills (player, enemies, neighbours),
//! moving-army arrows, battle rings, and shift box-selection rectangle.

use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Order2D, Rect2D, Text2D};

use crate::labels::{LABEL_SHADOW_COLOR, compute_country_labels, layout_visible_labels};
use crate::ui;

use super::{LabelCamKey, MapGame};

const ORDER_LABEL_SHADOW: Order2D = Order2D(0);
const ORDER_LABEL: Order2D = Order2D(1);
const ORDER_TROOP_PILL: Order2D = Order2D(2);
const ORDER_TROOP_TEXT: Order2D = Order2D(3);

const LABEL_EDGE_MARGIN_PX: f32 = 6.0;
const LABEL_SHADOW_OFFSET_PX: [f32; 2] = [1.0, 1.0];
/// Minimum logical pixels per world unit before troop pills appear (always shown on demo map).
const TROOP_ZOOM_THRESHOLD: f32 = 0.85;
/// Cap on simultaneous troop pills so crowded views stay at 60 FPS on the web.
const MAX_TROOP_PILLS: usize = 120;
const MAX_ARROWS: usize = 220;

impl MapGame {
    pub(super) fn despawn_troop_entities(&mut self, world: &mut World) {
        for (bg, txt) in self.troop_entities.drain(..) {
            let _ = world.despawn(bg);
            let _ = world.despawn(txt);
        }
        self.shown_troop_rects.clear();
    }

    pub(super) fn sync_labels(&mut self, world: &mut World, scale_factor: f32) {
        let recomputed = self.labels_dirty;
        if self.labels_dirty {
            self.labels = compute_country_labels(self.sim.world().map(), self.sim.world().owners(), self.lang);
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
                ORDER_LABEL_SHADOW,
            ));
            let text_e =
                world.spawn((anchor, Text2D { text: label.name.clone(), size: vis.size, color: label.color, bold: true }, ORDER_LABEL));
            self.label_entities.push((shadow_e, text_e));
            self.visible_countries.push(vis.country);
        }
    }

    /// Computes which countries' troop pills are visible: player, active enemies, and neighbours.
    fn troop_relevant_countries(&self) -> Vec<bool> {
        let map = self.sim.world().map();
        let nc = map.countries.len();
        let mut show = vec![false; nc];
        let player = self.sim.player();
        if (player as usize) >= nc {
            return show;
        }
        show[player as usize] = true;
        for enemy in self.sim.diplomacy().enemies_of(player) {
            if (enemy as usize) < nc {
                show[enemy as usize] = true;
            }
        }
        for nb in self.sim.world().bordering_countries(player) {
            if (nb as usize) < nc {
                show[nb as usize] = true;
            }
        }
        // Include sea neighbours of player-controlled provinces.
        let geo = self.sim.geo();
        let world = self.sim.world();
        for i in 0..map.provinces.len() {
            if world.controller(i as u16) == Some(player) {
                for &(nb, _) in &geo.sea_edges[i] {
                    if let Some(c) = world.controller(nb)
                        && (c as usize) < nc
                    {
                        show[c as usize] = true;
                    }
                }
            }
        }
        show
    }

    /// Spawns/updates troop number pills for zoomed-in views (only player, enemies, and neighbours).
    pub(super) fn sync_troop_pills(&mut self, world: &mut World, scale_factor: f32) {
        if self.in_start_screen {
            if !self.troop_entities.is_empty() {
                self.despawn_troop_entities(world);
                self.last_troop_cam = None;
            }
            return;
        }
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 { scale_factor } else { 1.0 };
        let cam_key: LabelCamKey = (
            [(self.camera.position[0] * 10.0).round() as i32, (self.camera.position[1] * 10.0).round() as i32],
            (self.camera.zoom * 1000.0).round() as i32,
            self.camera.viewport(),
            (scale * 100.0).round() as i32,
        );
        if !self.troops_dirty && self.last_troop_cam == Some(cam_key) {
            return;
        }
        self.troops_dirty = false;
        self.last_troop_cam = Some(cam_key);
        self.despawn_troop_entities(world);

        let logical_zoom = self.camera.logical_zoom(scale);
        if logical_zoom < TROOP_ZOOM_THRESHOLD {
            return;
        }

        let (vp_w, vp_h) = self.camera.viewport();
        let log_w = vp_w as f32 / scale;
        let log_h = vp_h as f32 / scale;
        let top_y = ui::top_bar_reserved_px(log_w);
        let relevant = self.troop_relevant_countries();
        let player = self.sim.player();
        let map = self.sim.world().map();

        let mut cands: Vec<(u8, u32, u16, [f32; 2])> = Vec::new();
        for (i, prov) in map.provinces.iter().enumerate() {
            let p = i as u16;
            let is_sel = self.selected == Some(p) || self.multi_selected.contains(&p);
            let Some(ctrl) = self.sim.world().controller(p) else { continue };
            let rel = relevant.get(ctrl as usize).copied().unwrap_or(false);
            if !rel && !is_sel {
                continue;
            }
            let troops = self.sim.troops(p);
            if troops == 0 && !is_sel && ctrl != player {
                continue;
            }
            let sp = self.camera.world_to_screen(prov.center);
            let lx = sp[0] / scale;
            let ly = sp[1] / scale;
            if lx < -20.0 || lx > log_w + 20.0 || ly < top_y - 10.0 || ly > log_h + 20.0 {
                continue;
            }
            let has_battle = self.sim.battles().iter().any(|b| b.province == p);
            let prio = if is_sel || has_battle {
                0
            } else if ctrl == player {
                1
            } else if self.sim.diplomacy().is_at_war(player, ctrl) {
                2
            } else {
                3
            };
            cands.push((prio, troops, p, [lx, ly]));
        }
        cands.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));

        for (_, troops, p, [lx, ly]) in cands {
            if self.shown_troop_rects.len() >= MAX_TROOP_PILLS {
                break;
            }
            let prov = &map.provinces[p as usize];
            let ctrl = self.sim.world().controller(p).unwrap_or(player);
            let label = troops.to_string();
            let w = (label.len() as f32 * 8.0 + 12.0).max(26.0);
            let h = 20.0;
            // The more important pill came first: one that would cover it waits for a closer view.
            let rect = [lx - w * 0.5, ly - h * 0.5, lx + w * 0.5, ly + h * 0.5];
            if self.shown_troop_rects.iter().any(|&(_, o)| rect[0] < o[2] && rect[2] > o[0] && rect[1] < o[3] && rect[3] > o[1]) {
                continue;
            }
            let bg_color = if ctrl == player {
                [0.10, 0.30, 0.54, 0.92]
            } else if self.sim.diplomacy().is_at_war(player, ctrl) {
                [0.54, 0.14, 0.14, 0.92]
            } else {
                [0.14, 0.17, 0.22, 0.86]
            };
            let border_color = if self.selected == Some(p) || self.multi_selected.contains(&p) {
                [1.0, 0.92, 0.55, 0.98]
            } else {
                [0.85, 0.90, 0.96, 0.55]
            };
            let anchor = Anchor2D::point(vec2(prov.center[0], prov.center[1]));
            let bg = world.spawn((
                anchor,
                Rect2D { size: vec2(w, h), color: bg_color, radius: 6.0, border: 1.0, border_color },
                ORDER_TROOP_PILL,
            ));
            let txt =
                world.spawn((anchor, Text2D { text: label, size: 12.0, color: [0.98, 0.98, 0.95, 1.0], bold: true }, ORDER_TROOP_TEXT));
            self.troop_entities.push((bg, txt));
            self.shown_troop_rects.push((p, [lx - w * 0.5 - 4.0, ly - h * 0.5 - 4.0, lx + w * 0.5 + 4.0, ly + h * 0.5 + 4.0]));
        }
    }

    pub(super) fn hovered_troop_rect(&self) -> Option<[f32; 4]> {
        let p = self.hovered?;
        self.shown_troop_rects.iter().find(|&&(prov, _)| prov == p).map(|&(_, r)| r)
    }

    /// Draws moving-army arrows, active battle rings, and shift box-selection via `DebugDraw2D`.
    pub(super) fn draw_debug_overlays(&self, draw: &mut DebugDraw2D) {
        if self.in_start_screen {
            return;
        }
        let map = self.sim.world().map();
        let player = self.sim.player();
        let relevant = self.troop_relevant_countries();
        let day_frac = (self.day_accum / self.day_interval_seconds().max(0.01)).clamp(0.0, 1.0);

        let mut drawn = 0usize;
        for m in self.sim.moves() {
            if drawn >= MAX_ARROWS {
                break;
            }
            if !relevant.get(m.country as usize).copied().unwrap_or(false) && m.country != player {
                continue;
            }
            let a = map.provinces[m.from as usize].center;
            let b = map.provinces[m.to as usize].center;
            let va = vec2(a[0], a[1]);
            let vb = vec2(b[0], b[1]);
            let dir = vb - va;
            let len = dir.length();
            if len < 1e-3 {
                continue;
            }
            let unit = dir / len;
            let perp = vec2(-unit.y, unit.x);

            let is_attack = self.sim.world().controller(m.to) != Some(m.country);
            let color = if m.is_sea {
                [0.25, 0.85, 1.0, 0.92]
            } else if m.country == player && is_attack {
                [0.98, 0.34, 0.24, 0.94]
            } else if m.country == player {
                [0.34, 0.94, 0.56, 0.90]
            } else {
                [1.0, 0.72, 0.22, 0.88]
            };

            let progress =
                ((f32::from(m.total_days.saturating_sub(m.days_left)) + day_frac) / f32::from(m.total_days.max(1))).clamp(0.1, 0.95);
            let tip = va + dir * progress;
            let head_len = (10.0 / self.camera.zoom.max(0.05)).min(len * 0.35);

            draw.set_width(3.0);
            draw.line(va, vb, [color[0], color[1], color[2], 0.50]);
            draw.set_width(4.0);
            draw.line(va, tip, color);
            draw.line(tip, tip - unit * head_len + perp * (head_len * 0.55), color);
            draw.line(tip, tip - unit * head_len - perp * (head_len * 0.55), color);
            drawn += 1;
        }

        // Active battle rings.
        for b in self.sim.battles() {
            if !relevant.get(b.attacker as usize).copied().unwrap_or(false) && !relevant.get(b.defender as usize).copied().unwrap_or(false)
            {
                continue;
            }
            let c = map.provinces[b.province as usize].center;
            let r = (15.0 / self.camera.zoom.max(0.05)).max(1.0);
            draw.set_width(3.0);
            draw.circle(vec2(c[0], c[1]), r, [1.0, 0.30, 0.22, 0.95]);
        }

        // Shift box-select rectangle.
        if let (Some(start), Some(cur)) = (self.box_start, self.box_current) {
            draw.set_width(2.0);
            draw.screen_rect(vec2(start[0], start[1]), vec2(cur[0], cur[1]), [0.95, 0.90, 0.45, 0.92]);
        }
    }
}

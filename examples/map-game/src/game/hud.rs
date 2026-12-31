//! Builds `HudState` snapshots and manages player-relevant event notifications.

use crate::country_names::country_display_name;
use crate::province_names::province_display_name;
use crate::sim::{GameDate, GameOutcome, PeaceKind, SimEvent};
use crate::ui::{ForeignDiplomacyView, HudState, OutcomeView, SelectedProvinceView, StartScreenView};

use super::MapGame;

const MAX_NOTIFICATIONS: usize = 4;
const NOTIFICATION_SECONDS: f32 = 7.0;

impl MapGame {
    pub(super) fn push_notification(&mut self, msg: String) {
        if self.notifications.iter().any(|(m, _)| m == &msg) {
            return;
        }
        self.notifications.insert(0, (msg, NOTIFICATION_SECONDS));
        self.notifications.truncate(MAX_NOTIFICATIONS);
        self.hud_dirty = true;
    }

    pub(super) fn tick_notifications(&mut self, dt: f32) {
        let prev_len = self.notifications.len();
        for (_, left) in &mut self.notifications {
            *left -= dt;
        }
        self.notifications.retain(|(_, left)| *left > 0.0);
        if self.notifications.len() != prev_len {
            self.hud_dirty = true;
        }
    }

    /// Converts simulation events relevant to the player into concise notifications (no AI spam).
    pub(super) fn handle_sim_events(&mut self, events: &[SimEvent]) -> bool {
        let player = self.sim.player();
        let mut saw_month = false;
        let mut dirty_world = false;
        for &ev in events {
            match ev {
                SimEvent::WarDeclared { attacker, defender, via_alliance } => {
                    if attacker == player || defender == player {
                        let a = self.country_name(attacker).to_string();
                        let b = self.country_name(defender).to_string();
                        self.push_notification(self.lang.msg_war_declared_ev(&a, &b, via_alliance));
                    }
                }
                SimEvent::PeaceSigned { by, target, annexed, .. } => {
                    dirty_world = true;
                    if by == player || target == player {
                        let a = self.country_name(by).to_string();
                        let b = self.country_name(target).to_string();
                        self.push_notification(self.lang.msg_peace_signed_ev(&a, &b, annexed));
                    }
                }
                SimEvent::PeaceOffered { by, target, .. } => {
                    if target == player {
                        let a = self.country_name(by).to_string();
                        self.push_notification(self.lang.msg_peace_offered_ev(&a));
                    }
                }
                SimEvent::ProvinceOccupied { province, attacker, owner } => {
                    dirty_world = true;
                    if attacker == player {
                        let p = self.province_name(province).to_string();
                        self.push_notification(self.lang.msg_prov_won(&p));
                    } else if owner == player {
                        let p = self.province_name(province).to_string();
                        self.push_notification(self.lang.msg_prov_lost(&p));
                    }
                }
                SimEvent::ProvinceLiberated { province, liberator, previous_occupier } => {
                    dirty_world = true;
                    if liberator == player {
                        let p = self.province_name(province).to_string();
                        self.push_notification(self.lang.msg_prov_won(&p));
                    } else if previous_occupier == player {
                        let p = self.province_name(province).to_string();
                        self.push_notification(self.lang.msg_prov_lost(&p));
                    }
                }
                SimEvent::CountryCapitulated { country } => {
                    dirty_world = true;
                    if self.capitulation_concerns_player(country) {
                        let c = self.country_name(country).to_string();
                        self.push_notification(self.lang.msg_capitulated(&c));
                    }
                }
                SimEvent::CoalitionFormed { a, b } => {
                    let diplo = self.sim.diplomacy();
                    if a == player || b == player || diplo.aggressiveness[player as usize] >= 30 {
                        let na = self.country_name(a).to_string();
                        let nb = self.country_name(b).to_string();
                        self.push_notification(self.lang.msg_coalition(&na, &nb));
                    }
                }
                SimEvent::MonthChanged { .. } => {
                    saw_month = true;
                }
                SimEvent::OutcomeChanged(_) => {
                    self.hud_dirty = true;
                }
            }
        }
        if dirty_world || self.sim.world().dirty_count() > 0 {
            self.flush_world(true);
        }
        self.hud_dirty = true;
        saw_month
    }

    /// The end of a country is news when it was a big one or its homeland is or touches the player's
    /// land; the many island and mini states elsewhere are not.
    fn capitulation_concerns_player(&self, country: u16) -> bool {
        const BIG_COUNTRY_PROVINCES: usize = 10;
        let (world, player) = (self.sim.world(), self.sim.player());
        let mut home = world.map().provinces.iter().enumerate().filter(|(_, p)| p.country == country);
        let near = |(i, p): (usize, &crate::map::Province)| {
            world.controller(i as u16) == Some(player) || p.neighbours.iter().any(|&n| world.controller(n) == Some(player))
        };
        home.clone().count() >= BIG_COUNTRY_PROVINCES || home.any(near)
    }

    pub(super) fn build_hud(&self) -> HudState {
        let map = self.sim.world().map();
        let player = self.sim.player();
        let p_country = map.countries.get(player as usize);
        let rates = self.sim.rates(player);
        let armies = self.sim.army_totals();
        let player_army = armies.get(player as usize).copied().unwrap_or(0);
        let share_pct = self.sim.country_value_share_pct(player);

        let selected = if self.in_start_screen { None } else { self.selected.and_then(|p| self.build_selected_view(p, player, &armies)) };

        let start_screen = self.in_start_screen.then(|| StartScreenView {
            map_name: self.map_display_name.clone(),
            country_name: p_country.map_or_else(|| "—".into(), |c| country_display_name(self.lang, &c.code, &c.name).to_string()),
            country_code: p_country.map_or_default(|c| c.code.clone()),
            country_color: p_country.map_or([90, 90, 90], |c| c.color),
            province_count: rates.owned_provinces as usize,
            total_value: rates.owned_value,
            starting_troops: player_army,
            difficulty: self.sim.difficulty(),
            continue_info: self.continue_info.clone(),
            has_multiple_maps: self.has_multiple_maps,
        });

        let outcome = match self.sim.outcome() {
            GameOutcome::Playing => None,
            GameOutcome::Victory => Some(OutcomeView {
                is_victory: true,
                date: self.lang.format_date(self.sim.date()),
                share_pct,
                province_count: rates.owned_provinces as usize,
                can_load_save: self.has_save,
            }),
            GameOutcome::Defeat => Some(OutcomeView {
                is_victory: false,
                date: self.lang.format_date(self.sim.date()),
                share_pct,
                province_count: 0,
                can_load_save: self.has_save,
            }),
        };

        HudState {
            lang: self.lang,
            is_touch: self.is_touch,
            compact: self.compact_ui,
            phone: self.phone_ui,
            has_multiple_maps: self.has_multiple_maps,
            panel_width: self.last_panel_w,
            in_start_screen: self.in_start_screen,
            date: self.lang.format_date(self.sim.date()),
            paused: self.paused,
            speed: self.speed,
            show_paused_hint: !self.in_start_screen && self.paused && !self.has_unpaused && self.sim.outcome() == GameOutcome::Playing,
            player_name: p_country.map_or_else(|| "—".into(), |c| country_display_name(self.lang, &c.code, &c.name).to_string()),
            player_code: p_country.map_or_default(|c| c.code.clone()),
            player_color: p_country.map_or([90, 90, 90], |c| c.color),
            province_count: rates.owned_provinces as usize,
            world_share_pct: share_pct,
            money: self.sim.money_display(player),
            net_money_day: rates.net_money / 100,
            manpower: self.sim.manpower_display(player),
            manpower_day: rates.manpower / 100,
            army_total: player_army,
            move_mode: self.move_mode,
            move_ratio_pct: self.move_ratio_pct,
            selected,
            start_screen,
            outcome,
            notifications: self.notifications.iter().map(|(m, _)| m.clone()).collect(),
            toast: self.toast.as_ref().map(|(m, _)| m.clone()),
            action_error: self.action_error.clone(),
        }
    }

    fn build_selected_view(&self, p: u16, player: u16, armies: &[u32]) -> Option<SelectedProvinceView> {
        let map = self.sim.world().map();
        let prov = map.provinces.get(p as usize)?;
        let owner_idx = self.sim.world().owner(p)?;
        let owner = map.countries.get(owner_idx as usize)?;
        let owner_name = country_display_name(self.lang, &owner.code, &owner.name).to_string();
        let occ_idx = self.sim.world().occupier(p);
        let occupier = occ_idx
            .and_then(|i| map.countries.get(i as usize))
            .map(|c| (country_display_name(self.lang, &c.code, &c.name).to_string(), c.code.clone()));

        let ctrl_idx = occ_idx.unwrap_or(owner_idx);
        let is_player_controlled = ctrl_idx == player;
        let can_recruit = owner_idx == player && occ_idx.is_none();
        let battle = self.sim.battles().iter().find(|b| b.province == p).map(|b| (b.attackers, self.sim.troops(p), b.is_sea_landing));

        // Can this selected province be reached directly from any province in `move_sources`?
        let can_move_target = self
            .move_sources
            .iter()
            .any(|&src| src != p && self.sim.world().controller(src) == Some(player) && self.sim.geo().edge(src, p).is_some())
            && (ctrl_idx == player || self.sim.diplomacy().is_at_war(player, ctrl_idx));

        // Show diplomacy card for the province's owner (or foreign occupier if player owns it).
        let dip_country = if owner_idx != player { Some(owner_idx) } else { occ_idx.filter(|&c| c != player) };
        let diplomacy = dip_country.and_then(|target| {
            let tc = map.countries.get(target as usize)?;
            let diplo = self.sim.diplomacy();
            let at_war = diplo.is_at_war(player, target);
            let allied = diplo.is_allied(player, target);
            let truce = diplo.truce_until(player, target, self.sim.day()).map(|d| self.lang.format_date(GameDate::from_day(d)));
            let mut target_army = armies.get(target as usize).copied().unwrap_or(0);
            for ally in diplo.allies_of(target) {
                if ally != player {
                    target_army = target_army.saturating_add(armies.get(ally as usize).copied().unwrap_or(0));
                }
            }
            let can_declare_war = !at_war && !allied && truce.is_none() && self.sim.rates(target).owned_provinces > 0;
            let incoming_offer_is_annex = self
                .sim
                .pending_peace()
                .iter()
                .find(|&&(c, _, _)| c == target)
                .map(|&(_, kind, _)| matches!(kind, PeaceKind::AnnexOccupied));

            Some(ForeignDiplomacyView {
                country_name: country_display_name(self.lang, &tc.code, &tc.name).to_string(),
                country_code: tc.code.clone(),
                relation: diplo.relation(player, target),
                aggressiveness: diplo.aggressiveness[target as usize],
                at_war,
                allied,
                truce_date: truce,
                player_army: armies.get(player as usize).copied().unwrap_or(0),
                target_army_with_allies: target_army,
                war_score: if at_war { self.sim.war_score(player, target) } else { 0 },
                occupied_by_player: self.sim.world().occupied_of_by(target, player),
                accepts_white_peace: at_war && self.sim.would_accept_peace(player, target, PeaceKind::WhitePeace, armies),
                accepts_annex_peace: at_war && self.sim.would_accept_peace(player, target, PeaceKind::AnnexOccupied, armies),
                can_declare_war,
                incoming_offer_is_annex,
            })
        });

        Some(SelectedProvinceView {
            id: prov.id.clone(),
            name: self.province_name(p).to_string(),
            owner_name,
            owner_code: owner.code.clone(),
            owner_color: owner.color,
            occupier,
            neighbours: prov.neighbours.len(),
            area_km2: prov.area_km2,
            value: self.sim.geo().value[p as usize],
            is_coastal: self.sim.geo().is_coastal[p as usize],
            integration: self.sim.integration(p),
            troops: self.sim.troops(p),
            battle,
            is_player_controlled,
            can_recruit,
            max_recruit: if can_recruit { self.sim.max_affordable_recruit(player) } else { 0 },
            multi_selected_count: self.multi_selected.len(),
            can_move_target,
            diplomacy,
        })
    }

    pub(super) fn tooltip_content(&self) -> Option<(String, String, Option<String>)> {
        if self.is_dragging || self.in_start_screen {
            return None;
        }
        let p = self.hovered?;
        let map = self.sim.world().map();
        let prov = map.provinces.get(p as usize)?;
        let owner = map.countries.get(self.sim.world().owner(p)? as usize)?;
        let owner_name = country_display_name(self.lang, &owner.code, &owner.name);
        let occ = self.sim.world().occupier(p).and_then(|i| map.countries.get(i as usize)).map(|c| {
            let occ_name = country_display_name(self.lang, &c.code, &c.name);
            format!("{}: {} ({})", self.lang.occupier(), occ_name, c.code)
        });
        Some((province_display_name(self.lang, &prov.id, &prov.name).to_string(), format!("{owner_name} ({})", owner.code), occ))
    }
}

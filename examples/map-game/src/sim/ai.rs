//! Non-cheating country AI spread across days.
//!
//! Every AI decision emits standard [`SimCommand`] values checked by the exact same rules as the
//! player. Work is staggered by `(day + country_index) % ai_interval == 0` so ticks stay well under
//! 1 ms even with 240+ countries and ~3,300 provinces.

use std::collections::VecDeque;

use crate::view::NO_COUNTRY;

use super::diplomacy::{COALITION_AE_THRESHOLD, PeaceKind};
use super::economy::{DAILY_MONEY_PER_VALUE, RECRUIT_MANPOWER_COST, RECRUIT_MONEY_COST, UPKEEP_PER_TROOP_DAY, max_affordable_troops};
use super::rng::mix_seed_key;
use super::{Difficulty, SimCommand, SimState};

/// Opening days with no AI war declarations so tiny nations do not collapse immediately.
pub const AI_OPENING_QUIET_DAYS: u32 = 180;
/// Post-war cooldown before an AI country considers declaring a new war (days).
const WAR_COOLDOWN_DAYS: u32 = 180;
/// Minimum peace duration before AI tries to end a completely stalled war (days).
const STALEMATE_DAYS: u32 = 420;
/// Maximum active move orders checked per country per think turn to bound frame spikes.
pub(super) const MAX_ORDERS_PER_COUNTRY: usize = 24;

/// Border/front analysis shared by country AI and player automatic defence.
pub(super) struct BorderAnalysis {
    pub front_provs: Vec<u16>,
    pub border_provs: Vec<(u16, u64)>,
    pub sea_front_provs: Vec<(u16, u16, u16)>,
}

/// Identifies land fronts, threatened border provinces, and overseas war fronts.
pub(super) fn analyze_borders(sim: &SimState, country: u16, controlled: &[u16], at_war: bool, army_totals: &[u32]) -> BorderAnalysis {
    let mut front_provs = Vec::new();
    let mut border_provs: Vec<(u16, u64)> = Vec::new();
    let mut sea_front_provs: Vec<(u16, u16, u16)> = Vec::new();
    let world = sim.world();
    let geo = sim.geo();
    let diplo = sim.diplomacy();
    for &p in controlled {
        let mut is_front = false;
        let mut threat = 0u64;
        for &(nb, _) in &geo.land_edges[p as usize] {
            let Some(nc) = world.controller(nb) else { continue };
            if nc == country {
                continue;
            }
            if at_war && diplo.is_at_war(country, nc) {
                is_front = true;
            }
            let rel = diplo.relation(country, nc);
            let mult = if rel < -20 {
                3
            } else if at_war && diplo.is_at_war(country, nc) {
                5
            } else {
                1
            };
            threat += u64::from(army_totals[nc as usize]).max(1) * mult;
        }
        if is_front {
            front_provs.push(p);
        }
        if threat > 0 {
            border_provs.push((p, threat));
        }
        if at_war {
            for &(nb, days) in &geo.sea_edges[p as usize] {
                if let Some(nc) = world.controller(nb)
                    && nc != country
                    && diplo.is_at_war(country, nc)
                {
                    sea_front_provs.push((p, nb, days));
                }
            }
        }
    }
    BorderAnalysis { front_provs, border_provs, sea_front_provs }
}

/// Collects candidate own unoccupied provinces prioritized for recruitment: weakest front tiles
/// first, then coastal sea-front staging ports, then highest-threat borders, then interior.
pub(super) fn collect_recruit_candidates(sim: &SimState, country: u16, controlled: &[u16], borders: &BorderAnalysis) -> Vec<u16> {
    let world = sim.world();
    let own_ok = |p: u16| world.owner(p) == Some(country) && world.occupier(p).is_none();

    let mut front: Vec<u16> = borders.front_provs.iter().copied().filter(|&p| own_ok(p)).collect();
    if !front.is_empty() {
        front.sort_unstable_by_key(|&p| (sim.troops(p), p));
        return front;
    }
    let mut sea: Vec<u16> = borders.sea_front_provs.iter().map(|&(p, _, _)| p).filter(|&p| own_ok(p)).collect();
    if !sea.is_empty() {
        sea.sort_unstable();
        sea.dedup();
        sea.sort_unstable_by_key(|&p| (sim.troops(p), p));
        return sea;
    }
    let mut bordered: Vec<(u16, u64)> = borders.border_provs.iter().copied().filter(|&(p, _)| own_ok(p)).collect();
    if !bordered.is_empty() {
        bordered.sort_unstable_by_key(|&(p, th)| (std::cmp::Reverse(th / u64::from(sim.troops(p).max(1))), p));
        return bordered.into_iter().map(|(p, _)| p).collect();
    }
    let mut fallback: Vec<u16> = controlled.iter().copied().filter(|&p| own_ok(p)).collect();
    fallback.sort_unstable_by_key(|&p| (sim.troops(p), p));
    fallback
}

/// Spreads `want` recruits across up to the first 8 prioritized `candidates` (deterministic).
pub(super) fn spread_recruits(country: u16, want: u32, candidates: &[u16], _troops: impl Fn(u16) -> u32, out: &mut Vec<SimCommand>) {
    if want == 0 || candidates.is_empty() {
        return;
    }
    let k = candidates.len().min(8).min(want as usize);
    let base = want / k as u32;
    let rem = (want % k as u32) as usize;
    for (i, &p) in candidates.iter().take(k).enumerate() {
        let amt = base + u32::from(i < rem);
        if amt > 0 {
            out.push(SimCommand::Recruit { country, province: p, amount: amt });
        }
    }
}

/// Strategic temperament assigned deterministically per country from `(seed, country_code)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Personality {
    Calm,
    Normal,
    Aggressive,
}

impl Personality {
    /// Derives a country's personality deterministically from the campaign seed and country code.
    pub fn for_country(seed: u64, code: &str) -> Self {
        match mix_seed_key(seed, code) % 10 {
            0..=2 => Self::Calm,
            3..=6 => Self::Normal,
            _ => Self::Aggressive,
        }
    }

    /// Required strength ratio (`my_total * 100 / enemy_plus_allies_total`) to declare war.
    pub fn war_ratio_pct(self) -> u64 {
        match self {
            Self::Calm => 185,
            Self::Normal => 145,
            Self::Aggressive => 122,
        }
    }

    /// Base percent chance of declaring war on a think turn when a good target exists.
    pub fn war_chance_pct(self) -> u32 {
        match self {
            Self::Calm => 7,
            Self::Normal => 14,
            Self::Aggressive => 24,
        }
    }

    /// Maximum percent of gross daily income the AI willingly spends on upkeep during peace.
    pub fn peace_upkeep_cap_pct(self) -> u64 {
        match self {
            Self::Calm => 70,
            Self::Normal => 85,
            Self::Aggressive => 100,
        }
    }
}

/// Runs AI decisions for all countries scheduled on `sim.day()`, returning commands to execute.
pub fn plan_ai_commands(sim: &mut SimState, army_totals: &[u32], rates: &[super::economy::DailyRates], observer: bool) -> Vec<SimCommand> {
    let day = sim.day();
    let difficulty = sim.difficulty();
    let interval = difficulty.ai_interval_days();
    let nc = sim.world().map().countries.len();
    let player = sim.player();

    // Determine which countries think today (spread evenly across days).
    let mut thinkers = Vec::new();
    let mut thinker_slot = vec![u32::MAX; nc];
    for c in 0..nc {
        if !observer && c as u16 == player {
            continue;
        }
        if rates[c].owned_provinces == 0 {
            continue;
        }
        if (day.wrapping_add(c as u32)).is_multiple_of(interval) {
            thinker_slot[c] = thinkers.len() as u32;
            thinkers.push(c as u16);
        }
    }
    if thinkers.is_empty() {
        return Vec::new();
    }

    // Collect controlled provinces for today's thinkers in one pass.
    let mut provs: Vec<Vec<u16>> = vec![Vec::new(); thinkers.len()];
    let owners = sim.world().owners();
    let occupiers = sim.world().occupiers();
    for i in 0..owners.len() {
        let ctrl = if occupiers[i] == NO_COUNTRY { owners[i] } else { occupiers[i] };
        if (ctrl as usize) < nc {
            let slot = thinker_slot[ctrl as usize];
            if slot != u32::MAX {
                provs[slot as usize].push(i as u16);
            }
        }
    }

    let mut commands = Vec::new();
    for (slot, &country) in thinkers.iter().enumerate() {
        plan_country(sim, country, &provs[slot], army_totals, rates, difficulty, observer, &mut commands);
    }
    commands
}

#[allow(clippy::too_many_arguments)]
fn plan_country(
    sim: &mut SimState,
    country: u16,
    controlled: &[u16],
    army_totals: &[u32],
    rates: &[super::economy::DailyRates],
    difficulty: Difficulty,
    observer: bool,
    out: &mut Vec<SimCommand>,
) {
    if controlled.is_empty() {
        return;
    }
    let ci = country as usize;
    let day = sim.day();
    let personality = sim.personalities()[ci];
    let enemies = sim.diplomacy().enemies_of(country);
    let at_war = !enemies.is_empty();
    let my_army = army_totals[ci];

    // 1. Peace evaluation for ongoing wars.
    if at_war {
        let mut offered_peace = false;
        for &enemy in &enemies {
            let score = sim.war_score(country, enemy);
            let war_days = sim.diplomacy().war(country, enemy).map_or(0, |w| day.saturating_sub(w.start_day));
            let occ_count = sim.world().occupied_of_by(enemy, country);
            let enemy_army = army_totals[enemy as usize];

            let want_annex = occ_count > 0
                && (score >= 55
                    || (war_days >= 240 && score >= 28)
                    || (sim.econ()[ci].manpower < RECRUIT_MANPOWER_COST * 3 && score >= 22));
            if want_annex
                && !sim.pending_peace().iter().any(|&(c, _, _)| c == country)
                && sim.would_accept_peace(country, enemy, PeaceKind::AnnexOccupied, army_totals)
            {
                out.push(SimCommand::OfferPeace { by: country, target: enemy, kind: PeaceKind::AnnexOccupied });
                offered_peace = true;
                continue;
            }
            let want_white =
                (score <= -45 && my_army.saturating_mul(2) < enemy_army.max(1)) || (war_days >= STALEMATE_DAYS && score.abs() <= 15);
            if want_white
                && !sim.pending_peace().iter().any(|&(c, _, _)| c == country)
                && sim.would_accept_peace(country, enemy, PeaceKind::WhitePeace, army_totals)
            {
                out.push(SimCommand::OfferPeace { by: country, target: enemy, kind: PeaceKind::WhitePeace });
                offered_peace = true;
            }
        }
        let _ = offered_peace;
    }

    // 2. Identify border/front/threatened provinces.
    let borders = analyze_borders(sim, country, controlled, at_war, army_totals);
    let front_provs = &borders.front_provs;
    let border_provs = &borders.border_provs;
    let sea_front_provs = &borders.sea_front_provs;

    // 3. Recruit troops into frontline or threatened provinces when affordable and sustainable.
    let ce = &sim.econ()[ci];
    let r = rates[ci];
    let upkeep_cap_pct = if at_war { 120 } else { personality.peace_upkeep_cap_pct() };
    let max_sustainable_upkeep = r.gross_money.saturating_mul(upkeep_cap_pct) / 100;
    let can_grow = r.upkeep < max_sustainable_upkeep || at_war;
    let reserve_days = if at_war { 2 } else { 18 };
    let reserve_money = r.gross_money.saturating_mul(reserve_days).min(RECRUIT_MONEY_COST * 50);

    if can_grow && ce.money > reserve_money + RECRUIT_MONEY_COST {
        let spendable = ce.money - reserve_money;
        let max_by_budget = spendable / RECRUIT_MONEY_COST;
        let max_by_upkeep = if at_war {
            u64::from(max_affordable_troops(ce))
        } else {
            max_sustainable_upkeep.saturating_sub(r.upkeep) / UPKEEP_PER_TROOP_DAY
        };
        let affordable = u64::from(max_affordable_troops(ce)).min(max_by_budget).min(max_by_upkeep.max(u64::from(at_war)));
        let want = if at_war { affordable.min(40) } else { affordable.min(12) } as u32;
        if want > 0 {
            let candidates = collect_recruit_candidates(sim, country, controlled, &borders);
            if let Some(&p) = candidates.first() {
                out.push(SimCommand::Recruit { country, province: p, amount: want });
            }
        }
    }

    // 4. Movement & combat orders.
    let mut orders_sent = 0usize;
    if at_war {
        orders_sent += plan_war_moves(sim, country, controlled, front_provs, sea_front_provs, difficulty, out);
    } else if orders_sent < MAX_ORDERS_PER_COUNTRY {
        plan_peace_moves_filtered(sim, country, controlled, border_provs, 6, |nb| sim.world().controller(nb) == Some(country), out);
    }

    // 5. Consider starting a new war if at peace, recovered, and a weak neighbour exists.
    if !at_war
        && orders_sent < MAX_ORDERS_PER_COUNTRY
        && let Some(target) = pick_war_target(sim, country, controlled, army_totals, rates, personality, difficulty, observer)
    {
        out.push(SimCommand::DeclareWar { by: country, target });
    }
}

fn plan_war_moves(
    sim: &SimState,
    country: u16,
    controlled: &[u16],
    front_provs: &[u16],
    sea_front_provs: &[(u16, u16, u16)],
    difficulty: Difficulty,
    out: &mut Vec<SimCommand>,
) -> usize {
    let mut sent = 0usize;
    let world = sim.world();
    let geo = sim.geo();
    let diplo = sim.diplomacy();
    let ratio_pct = difficulty.ai_attack_ratio_pct();

    // Compute a small BFS distance field back from active front provinces (or sea staging ports).
    let mut seeds: Vec<u16> = front_provs.to_vec();
    if seeds.is_empty() {
        for &(p, _, _) in sea_front_provs {
            if !seeds.contains(&p) {
                seeds.push(p);
            }
        }
    }
    let next_hop = if !seeds.is_empty() && controlled.len() > seeds.len() {
        build_front_flow(world, geo, country, &seeds)
    } else {
        std::collections::HashMap::new()
    };

    for &p in controlled {
        if sent >= MAX_ORDERS_PER_COUNTRY {
            break;
        }
        let avail = sim.troops(p);
        if avail == 0 {
            continue;
        }

        // Retreat if hopelessly outnumbered in an active defense battle (Normal & Hard).
        if difficulty.ai_retreats()
            && let Some(b) = sim.battles().iter().find(|b| b.province == p && b.defender == country)
            && u64::from(b.attackers) > u64::from(avail).saturating_mul(2)
            && let Some(&(safe, _)) =
                geo.land_edges[p as usize].iter().find(|&&(nb, _)| world.controller(nb) == Some(country) && !front_provs.contains(&nb))
        {
            out.push(SimCommand::Move { country, from: p, to: safe, amount: avail });
            sent += 1;
            continue;
        }

        // Look for weakest adjacent enemy target we can attack favourably.
        let mut best_target: Option<(u16, u32, bool)> = None;
        for &(nb, _) in &geo.land_edges[p as usize] {
            if let Some(nc) = world.controller(nb)
                && diplo.is_at_war(country, nc)
            {
                let et = sim.troops(nb);
                if best_target.is_none_or(|(_, bt, _)| et < bt) {
                    best_target = Some((nb, et, false));
                }
            }
        }
        if best_target.is_none() {
            for &(nb, _) in &geo.sea_edges[p as usize] {
                if let Some(nc) = world.controller(nb)
                    && diplo.is_at_war(country, nc)
                {
                    let et = sim.troops(nb);
                    if best_target.is_none_or(|(_, bt, _)| et < bt) {
                        best_target = Some((nb, et, true));
                    }
                }
            }
        }

        if let Some((target, enemy_troops, is_sea)) = best_target {
            let need_ratio = if is_sea { ratio_pct + 40 } else { ratio_pct };
            let threshold = (u64::from(enemy_troops) * need_ratio).div_ceil(100);
            let can_attack = if enemy_troops == 0 { avail >= 1 } else { u64::from(avail) >= threshold.max(2) };
            if can_attack {
                // Leave a small screen only if multiple enemies border us and we have plenty.
                let send = if avail >= 4 && enemy_troops == 0 { avail / 2 } else { avail };
                out.push(SimCommand::Move { country, from: p, to: target, amount: send });
                sent += 1;
            }
            continue;
        }

        // Interior province: march excess troops toward the front.
        if avail >= 2
            && let Some(&hop) = next_hop.get(&p)
        {
            out.push(SimCommand::Move { country, from: p, to: hop, amount: avail });
            sent += 1;
        }
    }
    sent
}

fn build_front_flow(
    world: &crate::world::WorldState,
    geo: &super::geo::MapGeo,
    country: u16,
    fronts: &[u16],
) -> std::collections::HashMap<u16, u16> {
    build_front_flow_filtered(geo, fronts, |nb| world.controller(nb) == Some(country))
}

/// Builds a BFS next-hop flow field back from `fronts` over provinces accepted by `passable`.
pub(super) fn build_front_flow_filtered(
    geo: &super::geo::MapGeo,
    fronts: &[u16],
    passable: impl Fn(u16) -> bool,
) -> std::collections::HashMap<u16, u16> {
    let mut next_hop = std::collections::HashMap::new();
    let mut visited = std::collections::HashSet::new();
    let mut queue = VecDeque::new();
    for &f in fronts {
        if visited.insert(f) {
            queue.push_back(f);
        }
    }
    let mut steps = 0usize;
    while let Some(u) = queue.pop_front() {
        steps += 1;
        if steps > 512 {
            break;
        }
        for &(nb, _) in &geo.land_edges[u as usize] {
            if passable(nb) && visited.insert(nb) {
                next_hop.insert(nb, u);
                queue.push_back(nb);
            }
        }
    }
    next_hop
}

/// Gently pulls excess interior garrisons one step toward borders through `passable` tiles.
pub(super) fn plan_peace_moves_filtered(
    sim: &SimState,
    country: u16,
    sources: &[u16],
    border_provs: &[(u16, u64)],
    max_orders: usize,
    passable: impl Fn(u16) -> bool,
    out: &mut Vec<SimCommand>,
) {
    if border_provs.is_empty() {
        return;
    }
    let geo = sim.geo();
    let mut sent = 0usize;
    let borders: Vec<u16> = border_provs.iter().map(|&(p, _)| p).collect();
    let flow = build_front_flow_filtered(geo, &borders, &passable);
    for &p in sources {
        if sent >= max_orders {
            break;
        }
        let avail = sim.troops(p);
        if avail < 5 || border_provs.iter().any(|&(bp, _)| bp == p) {
            continue;
        }
        if let Some(&hop) = flow.get(&p)
            && passable(hop)
        {
            let move_amt = avail - 2;
            if move_amt > 0 {
                out.push(SimCommand::Move { country, from: p, to: hop, amount: move_amt });
                sent += 1;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_war_target(
    sim: &mut SimState,
    country: u16,
    controlled: &[u16],
    army_totals: &[u32],
    rates: &[super::economy::DailyRates],
    personality: Personality,
    difficulty: Difficulty,
    observer: bool,
) -> Option<u16> {
    let ci = country as usize;
    let day = sim.day();
    // Quiet opening period so tiny countries can build reserves before AI wars begin.
    if day < AI_OPENING_QUIET_DAYS {
        return None;
    }
    let diplo = sim.diplomacy();
    // Respect recovery cooldown and avoid declaring war while exhausted or already too aggressive.
    if let Some(last) = diplo.last_war_end_day[ci]
        && day.saturating_sub(last) < WAR_COOLDOWN_DAYS
    {
        return None;
    }
    if diplo.aggressiveness[ci] >= COALITION_AE_THRESHOLD + 20 {
        return None;
    }
    let my_army = u64::from(army_totals[ci]);
    if my_army < 3 {
        return None;
    }
    // Ensure basic manpower/treasury readiness before starting a war.
    let r = rates[ci];
    if r.manpower_cap > 0 && sim.econ()[ci].manpower * 100 < r.manpower_cap * 30 {
        return None;
    }
    if sim.econ()[ci].money < u64::from(r.owned_provinces).max(1) * DAILY_MONEY_PER_VALUE * 3 {
        return None;
    }

    let chance = (personality.war_chance_pct() * difficulty.ai_war_chance_mult_pct()) / 100;
    if !sim.rng_mut().chance_pct(chance) {
        return None;
    }

    // Collect candidate foreign neighbours (land first, sea if island/no land candidates).
    let world = sim.world();
    let geo = sim.geo();
    let diplo = sim.diplomacy();
    let mut land_cands = Vec::new();
    let mut sea_cands = Vec::new();
    for &p in controlled {
        for &(nb, _) in &geo.land_edges[p as usize] {
            if let Some(nc) = world.owner(nb)
                && nc != country
                && !land_cands.contains(&nc)
            {
                land_cands.push(nc);
            }
        }
        for &(nb, _) in &geo.sea_edges[p as usize] {
            if let Some(nc) = world.owner(nb)
                && nc != country
                && !sea_cands.contains(&nc)
            {
                sea_cands.push(nc);
            }
        }
    }
    land_cands.sort_unstable();
    sea_cands.sort_unstable();
    let candidates: Vec<u16> = if !land_cands.is_empty() { land_cands } else { sea_cands };

    let need_ratio = personality.war_ratio_pct();
    let player = sim.player();
    let player_extra_ratio = difficulty.ai_player_war_extra_ratio();
    let player_chance_pct = difficulty.ai_player_war_chance_pct();
    let mut eligible: Vec<(u16, u64, bool)> = Vec::new();
    for target in candidates {
        if rates[target as usize].owned_provinces == 0 {
            continue;
        }
        if diplo.is_at_war(country, target) || diplo.is_allied(country, target) || diplo.truce_until(country, target, day).is_some() {
            continue;
        }
        let is_human_player = !observer && target == player;
        // Account for defensive allies so AI never suicides into a coalition or superpower.
        let mut enemy_strength = u64::from(army_totals[target as usize]);
        for ally in diplo.allies_of(target) {
            if ally != country && rates[ally as usize].owned_provinces > 0 {
                enemy_strength = enemy_strength.saturating_add(u64::from(army_totals[ally as usize]));
            }
        }
        let eff_ratio = if is_human_player { need_ratio + player_extra_ratio } else { need_ratio };
        // Also avoid piling onto a giant superpower with huge income unless genuinely stronger.
        let enemy_value = rates[target as usize].owned_value;
        if enemy_value > rates[ci].owned_value.saturating_mul(2) && my_army * 100 < enemy_strength.max(1) * (eff_ratio + 40) {
            continue;
        }
        let ratio_ok = if enemy_strength == 0 { my_army >= 3 } else { my_army * 100 >= enemy_strength * eff_ratio };
        if ratio_ok {
            eligible.push((target, enemy_strength, is_human_player));
        }
    }
    let mut best: Option<(u16, u64)> = None;
    for (target, enemy_strength, is_human_player) in eligible {
        if is_human_player && player_chance_pct < 100 && !sim.rng_mut().chance_pct(player_chance_pct) {
            continue;
        }
        if best.is_none_or(|(_, bs)| enemy_strength < bs) {
            best = Some((target, enemy_strength));
        }
    }
    best.map(|(t, _)| t)
}

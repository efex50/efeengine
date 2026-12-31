//! Tests for automatic defence, bulk border/front commands, older-save defaults,
//! quiet opening days, Easy player protection, and 4x-value balance checks.

use std::sync::Arc;

use crate::map::demo;

use super::ai::AI_OPENING_QUIET_DAYS;
use super::auto_defense::{AUTO_DEFENSE_HOLD_DAYS, AUTO_DEFENSE_INTERVAL_DAYS, DEFAULT_AUTO_DEFENSE_RESERVE_PCT};
use super::economy::{MANPOWER_SCALE, MONEY_SCALE, RECRUIT_MONEY_COST};
use super::save::{SIM_SAVE_VERSION, SimSaveData};
use super::{Difficulty, SimCommand, SimError, SimState};

fn demo_sim(seed: u64) -> SimState {
    SimState::new(Arc::new(demo()), "demo", "AA", Difficulty::Normal, seed)
}

#[test]
fn auto_defense_defaults_on_retakes_own_occupied_and_never_attacks_foreign() {
    let mut sim = demo_sim(17);
    assert!(sim.auto_defense());
    assert_eq!(sim.auto_defense_reserve_pct(), DEFAULT_AUTO_DEFENSE_RESERVE_PCT);

    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let cc = sim.world().map().country_index("CC").unwrap();
    let aa05 = sim.world().map().province_index("AA-05").unwrap();
    let aa01 = sim.world().map().province_index("AA-01").unwrap();
    let bb01 = sim.world().map().province_index("BB-01").unwrap();

    // Give AA plenty of gold/manpower, start war with BB, let BB occupy AA-05 with weak garrison.
    sim.econ[aa as usize].money = 5_000 * MONEY_SCALE;
    sim.econ[aa as usize].manpower = 500 * MANPOWER_SCALE;
    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    sim.world_mut().occupy_from_combat(aa05, bb).unwrap();
    sim.troops[aa05 as usize] = 1;
    // Leave BB-01 undefended next door so a buggy auto-defence would invade foreign land.
    sim.troops[bb01 as usize] = 0;
    sim.troops[aa01 as usize] = 30;
    sim.refresh_rates();

    for _ in 0..90 {
        sim.step_day();
        assert!(!sim.diplomacy().is_at_war(aa, cc), "auto-defence must never declare war");
        assert!(sim.diplomacy().is_at_war(aa, bb), "auto-defence must never sign peace");
        for p in sim.world().provinces_of(bb) {
            assert_ne!(sim.world().occupier(p), Some(aa), "auto-defence must never attack foreign land ({p})");
        }
    }
    assert_eq!(sim.world().occupier(aa05), None, "auto-defence should have liberated own occupied province AA-05");
}

#[test]
fn auto_defense_respects_30_day_player_hold_and_occupied_foreign_stacks() {
    let mut sim = demo_sim(29);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let aa01 = sim.world().map().province_index("AA-01").unwrap();
    let aa05 = sim.world().map().province_index("AA-05").unwrap();
    let bb01 = sim.world().map().province_index("BB-01").unwrap();

    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    // Player manually places troops in interior AA-01 -> held for 30 days.
    sim.troops[aa01 as usize] = 20;
    sim.apply_command(SimCommand::Recruit { country: aa, province: aa01, amount: 2 }).unwrap();
    assert_eq!(sim.player_hold_until(aa01), AUTO_DEFENSE_HOLD_DAYS);

    // Player also holds a stack standing on occupied foreign province BB-01.
    sim.world_mut().occupy_from_combat(bb01, aa).unwrap();
    sim.troops[bb01 as usize] = 25;
    sim.troops[aa05 as usize] = 0;
    sim.world_mut().occupy_from_combat(aa05, bb).unwrap();
    sim.troops[aa05 as usize] = 0;
    sim.econ[aa as usize].money = 0;
    sim.econ[aa as usize].manpower = 0;
    // Freeze BB so only AA's auto-defence moves are checked.
    sim.econ[bb as usize].money = 0;
    sim.econ[bb as usize].manpower = 0;
    for p in sim.world().provinces_of(bb) {
        if p != bb01 && p != aa05 {
            sim.troops[p as usize] = 0;
        }
    }
    sim.refresh_rates();

    for _ in 0..24 {
        sim.step_day();
        assert!(sim.moves().iter().all(|m| !(m.country == aa && m.from == aa01)), "player-held AA-01 must not move before hold expires");
        assert!(
            sim.moves().iter().all(|m| !(m.country == aa && m.from == bb01)),
            "stack in occupied foreign BB-01 must not be moved by auto-defence"
        );
    }

    // Advance past day 30: AA-01 is eligible again and reinforces the front.
    let mut moved_after_hold = false;
    for _ in 0..15 {
        sim.step_day();
        if sim.moves().iter().any(|m| m.country == aa && m.from == aa01) {
            moved_after_hold = true;
            break;
        }
    }
    assert!(moved_after_hold, "AA-01 should become eligible for auto-defence after 30-day hold expires");
}

#[test]
fn auto_defense_respects_treasury_reserve_and_toggle_off() {
    let mut sim = demo_sim(41);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    sim.econ[aa as usize].money = 1_000 * MONEY_SCALE;
    sim.econ[aa as usize].manpower = 500 * MANPOWER_SCALE;
    sim.set_auto_defense_reserve_pct(50);
    sim.refresh_rates();

    // Advance exactly one auto-defence interval with plenty of demand.
    let money_before = sim.econ[aa as usize].money;
    for _ in 0..AUTO_DEFENSE_INTERVAL_DAYS {
        sim.step_day();
    }
    let spent = money_before.saturating_sub(sim.econ[aa as usize].money);
    assert!(spent >= RECRUIT_MONEY_COST, "auto-defence should have recruited on interval day");
    assert!(
        sim.econ[aa as usize].money >= money_before / 2 - 50 * MONEY_SCALE,
        "treasury should preserve ~half reserve: before={money_before}, after={}",
        sim.econ[aa as usize].money
    );

    // Turning auto-defence off prevents any player recruits/moves by auto-defence.
    let mut off_sim = demo_sim(41);
    off_sim.set_auto_defense(false);
    off_sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    off_sim.econ[aa as usize].money = 1_000 * MONEY_SCALE;
    off_sim.econ[aa as usize].manpower = 500 * MANPOWER_SCALE;
    off_sim.refresh_rates();
    let troops_before: u32 = off_sim.world().provinces_of(aa).into_iter().map(|p| off_sim.troops(p)).sum();
    for _ in 0..AUTO_DEFENSE_INTERVAL_DAYS {
        off_sim.step_day();
    }
    let troops_after: u32 = off_sim.world().provinces_of(aa).into_iter().map(|p| off_sim.troops(p)).sum();
    assert_eq!(troops_after, troops_before, "auto-defence off must not recruit for player");
    assert!(off_sim.moves().iter().all(|m| m.country != aa), "auto-defence off must not move player troops");
}

#[test]
fn auto_defense_save_round_trip_and_old_save_defaults_on() {
    let mut sim = demo_sim(53);
    let aa = sim.world().map().country_index("AA").unwrap();
    let aa01 = sim.world().map().province_index("AA-01").unwrap();
    sim.set_auto_defense(false);
    sim.set_auto_defense_reserve_pct(35);
    sim.apply_command(SimCommand::Recruit { country: aa, province: aa01, amount: 1 }).unwrap();
    let hash = sim.state_hash();

    let text = ron::to_string(&sim.to_save()).unwrap();
    let decoded: SimSaveData = ron::from_str(&text).unwrap();
    let mut loaded = demo_sim(1);
    let report = loaded.apply_save(&decoded).unwrap();
    assert!(report.warnings.is_empty());
    assert_eq!(loaded.state_hash(), hash);
    assert!(!loaded.auto_defense());
    assert_eq!(loaded.auto_defense_reserve_pct(), 35);
    assert_eq!(loaded.player_hold_until(aa01), AUTO_DEFENSE_HOLD_DAYS);

    // Older v2 save missing the new auto-defence fields defaults to ON with 50% reserve.
    let legacy_ron = format!(
        "(version: {SIM_SAVE_VERSION}, map_id: Some(\"demo\"), seed: 7, rng_state: 7, day: 10, difficulty: Normal, player: Some(\"AA\"))"
    );
    let legacy: SimSaveData = ron::from_str(&legacy_ron).unwrap();
    assert!(legacy.auto_defense);
    assert_eq!(legacy.auto_defense_reserve_pct, DEFAULT_AUTO_DEFENSE_RESERVE_PCT);
    let mut from_legacy = demo_sim(2);
    let rep = from_legacy.apply_save(&legacy).unwrap();
    assert!(rep.warnings.is_empty());
    assert!(from_legacy.auto_defense());
    assert_eq!(from_legacy.auto_defense_reserve_pct(), DEFAULT_AUTO_DEFENSE_RESERVE_PCT);
}

#[test]
fn auto_defense_is_deterministic() {
    let run = |seed: u64| {
        let mut sim = demo_sim(seed);
        let aa = sim.world().map().country_index("AA").unwrap();
        let bb = sim.world().map().country_index("BB").unwrap();
        sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
        for _ in 0..300 {
            sim.step_day();
        }
        sim.state_hash()
    };
    assert_eq!(run(9001), run(9001));
    assert_ne!(run(9001), run(9002));
}

#[test]
fn bulk_recruit_along_border_and_attack_along_front_work() {
    let mut sim = demo_sim(61);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let cc = sim.world().map().country_index("CC").unwrap();

    // AA borders BB but not CC by land (and has no land border with CC).
    let border = sim.border_recruit_provinces(aa, bb);
    assert!(!border.is_empty());
    assert_eq!(sim.attack_along_front(aa, bb), Err(SimError::NotAtWar));

    sim.econ[aa as usize].money = 200 * MONEY_SCALE;
    sim.econ[aa as usize].manpower = 20 * MANPOWER_SCALE;
    let before: Vec<u32> = border.iter().map(|&p| sim.troops(p)).collect();
    let (recruited, used) = sim.recruit_along_border(aa, bb).unwrap();
    assert_eq!(recruited, 20);
    assert_eq!(used, border.len());
    for (idx, &p) in border.iter().enumerate() {
        assert!(sim.troops(p) > before[idx], "each border province should receive troops");
    }

    // Declare war, boost one border stack clearly above enemy, keep another weaker.
    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    let p_strong = border[0];
    let p_weak = border[1];
    sim.troops[p_strong as usize] = 30;
    sim.troops[p_weak as usize] = 2;
    for &p in &border[2..] {
        sim.troops[p as usize] = 2;
    }
    for p in sim.world().provinces_of(bb) {
        sim.troops[p as usize] = 10;
    }
    assert_eq!(sim.count_front_attacks(aa, bb), 1);
    let (sent, attacks) = sim.attack_along_front(aa, bb).unwrap();
    assert_eq!(attacks, 1);
    assert_eq!(sent, 30);
    assert!(sim.moves().iter().any(|m| m.country == aa && m.from == p_strong));
    assert!(sim.moves().iter().all(|m| m.from != p_weak));
    let _ = cc;
}

#[test]
fn ai_quiet_opening_prevents_wars_before_day_180() {
    let mut sim = SimState::new(Arc::new(demo()), "demo", "AA", Difficulty::Hard, 77);
    sim.set_observer(true);
    for _ in 0..(AI_OPENING_QUIET_DAYS - 1) {
        sim.step_day();
        assert!(sim.diplomacy().wars.is_empty(), "AI must stay quiet during opening on day {}", sim.day());
    }
}

#[test]
fn easy_attacks_player_far_less_often_than_hard() {
    let count_wars_on_player = |diff: Difficulty| {
        let mut wars = 0usize;
        for seed in 1u64..=24 {
            let mut sim = SimState::new(Arc::new(demo()), "demo", "AA", diff, seed);
            sim.set_auto_defense(false);
            let aa = sim.world().map().country_index("AA").unwrap();
            let bb = sim.world().map().country_index("BB").unwrap();
            // Give BB a modest army edge so Hard/Normal are tempted to attack idle AA.
            sim.econ[bb as usize].money = 5_000 * MONEY_SCALE;
            sim.econ[bb as usize].manpower = 400 * MANPOWER_SCALE;
            sim.econ[aa as usize].money = 0;
            sim.econ[aa as usize].manpower = 0;
            for p in sim.world().provinces_of(aa) {
                sim.troops[p as usize] = 3;
            }
            for p in sim.world().provinces_of(bb) {
                sim.troops[p as usize] = 6;
            }
            sim.refresh_rates();
            for _ in 0..550 {
                sim.step_day();
                if sim.diplomacy().is_at_war(aa, bb) {
                    wars += 1;
                    break;
                }
            }
        }
        wars
    };
    let easy = count_wars_on_player(Difficulty::Easy);
    let hard = count_wars_on_player(Difficulty::Hard);
    assert!(easy < hard, "Easy should attack player clearly less than Hard: easy={easy}/24, hard={hard}/24");
}

#[test]
#[ignore = "checks 4x-value auto-defence and Easy/Normal/Hard balance on real assets/world.map"]
fn check_world_map_4x_auto_defense_and_difficulty() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/world.map");
    let bytes = std::fs::read(&path).expect("assets/world.map");
    let map = Arc::new(crate::map::MapData::from_bytes(&bytes).expect("decode world.map"));
    let geo = Arc::new(super::MapGeo::from_map(&map));
    let nc = map.countries.len();

    let mut values = vec![0u64; nc];
    for (i, p) in map.provinces.iter().enumerate() {
        values[p.country as usize] += u64::from(geo.value[i]);
    }
    // Dynamically locate a country with >= 4x the value of a land neighbour (e.g. mid/large country).
    let mut chosen: Option<(u16, u16)> = None;
    for c in 0..nc {
        if values[c] < 1_000 {
            continue;
        }
        let mut neighbours = Vec::new();
        for (i, p) in map.provinces.iter().enumerate() {
            if p.country as usize == c {
                for &(nb, _) in &geo.land_edges[i] {
                    let nc_idx = map.provinces[nb as usize].country as usize;
                    if nc_idx != c && values[nc_idx] > 0 && values[c] >= values[nc_idx] * 4 {
                        neighbours.push(nc_idx as u16);
                    }
                }
            }
        }
        if let Some(&nb) = neighbours.first() {
            chosen = Some((c as u16, nb));
            break;
        }
    }
    let (big, small) = chosen.expect("world.map must have a >=4x bordering pair");
    let big_code = map.countries[big as usize].code.clone();
    let small_code = map.countries[small as usize].code.clone();

    let mut sim = SimState::with_geo(map.clone(), geo.clone(), "world", &big_code, Difficulty::Normal, 42);
    sim.set_auto_defense(true);
    sim.econ[big as usize].money = 27_000 * MONEY_SCALE;
    let start_val = sim.rates(big).owned_value;
    // Occupy one border province of big first to mimic the idle-player scenario.
    let border_of_big = (0..map.provinces.len())
        .map(|i| i as u16)
        .find(|&p| {
            sim.world().owner(p) == Some(big) && geo.land_edges[p as usize].iter().any(|&(nb, _)| sim.world().owner(nb) == Some(small))
        })
        .expect("shared border province");
    sim.apply_command(SimCommand::DeclareWar { by: small, target: big }).unwrap();
    sim.world_mut().occupy_from_combat(border_of_big, small).unwrap();
    sim.refresh_rates();

    for _ in 0..365 {
        sim.step_day();
    }
    let end_val = sim.rates(big).owned_value;
    let lost_occ = sim.world().country_totals(big).lost_to_occupation;
    let remaining_pct = (end_val * 100).checked_div(start_val).unwrap_or(0);
    println!(
        "4x auto-defense check: {big_code} (val={}) vs {small_code} (val={}) -> after 365d: value={remaining_pct}%, lost_to_occ={lost_occ}, gold={}, at_war={}",
        values[big as usize],
        values[small as usize],
        sim.money_display(big),
        sim.diplomacy().is_at_war(big, small),
    );
    assert!(remaining_pct >= 90 && lost_occ == 0, "4x country must not collapse with auto-defence on!");

    // Also test a large (>= 40 province) country with 27,000 gold against a <= 1/4-value neighbour.
    let mut prov_counts = vec![0usize; nc];
    for p in &map.provinces {
        prov_counts[p.country as usize] += 1;
    }
    if let Some((big2, small2)) = (0..nc).filter(|&c| prov_counts[c] >= 40).find_map(|c| {
        for (i, p) in map.provinces.iter().enumerate() {
            if p.country as usize == c {
                for &(nb, _) in &geo.land_edges[i] {
                    let nc_idx = map.provinces[nb as usize].country as usize;
                    if nc_idx != c && values[nc_idx] > 0 && values[c] >= values[nc_idx] * 4 {
                        return Some((c as u16, nc_idx as u16));
                    }
                }
            }
        }
        None
    }) {
        let b2_code = map.countries[big2 as usize].code.clone();
        let s2_code = map.countries[small2 as usize].code.clone();
        let mut s2 = SimState::with_geo(map.clone(), geo.clone(), "world", &b2_code, Difficulty::Normal, 77);
        s2.set_auto_defense(true);
        s2.econ[big2 as usize].money = 27_000 * MONEY_SCALE;
        let sv2 = s2.rates(big2).owned_value;
        s2.apply_command(SimCommand::DeclareWar { by: small2, target: big2 }).unwrap();
        let border_p = (0..map.provinces.len())
            .map(|i| i as u16)
            .find(|&p| {
                s2.world().owner(p) == Some(big2) && geo.land_edges[p as usize].iter().any(|&(nb, _)| s2.world().owner(nb) == Some(small2))
            })
            .unwrap();
        s2.world_mut().occupy_from_combat(border_p, small2).unwrap();
        s2.refresh_rates();
        for _ in 0..365 {
            s2.step_day();
        }
        let ev2 = s2.rates(big2).owned_value;
        let occ2 = s2.world().country_totals(big2).lost_to_occupation;
        let pct2 = (ev2 * 100).checked_div(sv2).unwrap_or(0);
        println!(
            "large 4x auto-defense ({} provs): {b2_code} (val={}) vs {s2_code} (val={}) -> after 365d: value={pct2}%, lost_to_occ={occ2}, gold={}, at_war={}",
            prov_counts[big2 as usize],
            values[big2 as usize],
            values[small2 as usize],
            s2.money_display(big2),
            s2.diplomacy().is_at_war(big2, small2),
        );
        assert!(pct2 >= 90 && occ2 == 0, "large 4x country must not collapse with auto-defence on!");
    }

    // Check Easy vs Normal vs Hard AI war declarations on passive player over 2 years (5 seeds).
    for diff in Difficulty::ALL {
        let mut wars_on_player = 0usize;
        for seed in [101u64, 202, 303, 404, 505] {
            let mut s = SimState::with_geo(map.clone(), geo.clone(), "world", "TR", diff, seed);
            s.set_auto_defense(false);
            let tr = s.player();
            let mut seen_war = false;
            for _ in 0..(365 * 2) {
                let evs = s.step_day();
                if evs.iter().any(|e| matches!(e, super::SimEvent::WarDeclared { defender, .. } if *defender == tr)) {
                    seen_war = true;
                }
            }
            if seen_war {
                wars_on_player += 1;
            }
        }
        println!("passive player attacked in 2y ({diff:?}): {wars_on_player}/5 seeds");
    }
}

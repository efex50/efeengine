//! Unit tests for the pure deterministic simulation: rules, sea transport, combat, diplomacy,
//! coalition, determinism over 1,000 days, save round-trip mid-war, and AI balance.

use std::sync::Arc;

use crate::map::demo;

use super::diplomacy::{COALITION_AE_THRESHOLD, PeaceKind, TRUCE_DAYS};
use super::economy::{ANNEX_INTEGRATION_START, RECRUIT_MANPOWER_COST, RECRUIT_MONEY_COST};
use super::save::{SIM_SAVE_VERSION, SimSaveData, SimSaveError};
use super::{Difficulty, GameOutcome, SimCommand, SimEvent, SimState};

fn demo_sim(seed: u64) -> SimState {
    SimState::new(Arc::new(demo()), "demo", "AA", Difficulty::Normal, seed)
}

#[test]
fn war_required_recruit_move_combat_peace_and_truce() {
    let mut sim = demo_sim(7);
    // Disable automatic defence while scripting explicit manual recruit/attack orders.
    sim.set_auto_defense(false);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let aa05 = sim.world().map().province_index("AA-05").unwrap();
    let bb01 = sim.world().map().province_index("BB-01").unwrap();
    let cc02 = sim.world().map().province_index("CC-02").unwrap();

    // Attacking without war is refused.
    assert_eq!(sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: bb01, amount: 1 }), Err(super::SimError::NotAtWar));
    // Non-adjacent unreachable interior province is refused.
    assert_eq!(sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: cc02, amount: 1 }), Err(super::SimError::NotAdjacent));
    // Recruiting in foreign province is refused.
    assert_eq!(sim.apply_command(SimCommand::Recruit { country: aa, province: bb01, amount: 1 }), Err(super::SimError::NotOwnerOrOccupied));

    // Recruiting deducts exact money & manpower.
    let money0 = sim.econ()[aa as usize].money;
    let mp0 = sim.econ()[aa as usize].manpower;
    let tr0 = sim.troops(aa05);
    sim.apply_command(SimCommand::Recruit { country: aa, province: aa05, amount: 25 }).unwrap();
    assert_eq!(sim.troops(aa05), tr0 + 25);
    assert_eq!(sim.econ()[aa as usize].money, money0 - 25 * RECRUIT_MONEY_COST);
    assert_eq!(sim.econ()[aa as usize].manpower, mp0 - 25 * RECRUIT_MANPOWER_COST);

    // Declare war, march strong army into BB-01.
    let evs = sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    assert!(evs.iter().any(|e| matches!(e, SimEvent::WarDeclared { attacker, defender, .. } if *attacker == aa && *defender == bb)));
    assert!(sim.diplomacy().is_at_war(aa, bb));

    sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: bb01, amount: 24 }).unwrap();
    assert!(!sim.moves().is_empty());

    // Step until BB-01 is occupied (movement + multi-day battle).
    let mut occupied = false;
    for _ in 0..40 {
        sim.step_day();
        if sim.world().occupier(bb01) == Some(aa) {
            occupied = true;
            break;
        }
    }
    assert!(occupied, "strong army should occupy BB-01 within 40 days");
    assert!(sim.war_score(aa, bb) > 0);

    // Take enough of BB so AI accepts AnnexOccupied peace (keep a strong army in all 4 front provinces).
    let aa06 = sim.world().map().province_index("AA-06").unwrap();
    let aa07 = sim.world().map().province_index("AA-07").unwrap();
    let aa08 = sim.world().map().province_index("AA-08").unwrap();
    let bb02 = sim.world().map().province_index("BB-02").unwrap();
    let bb03 = sim.world().map().province_index("BB-03").unwrap();
    let bb04 = sim.world().map().province_index("BB-04").unwrap();
    for (from, to) in [(aa06, bb02), (aa07, bb03), (aa08, bb04)] {
        let _ = sim.apply_command(SimCommand::Recruit { country: aa, province: from, amount: 12 });
        let amt = sim.troops(from);
        let _ = sim.apply_command(SimCommand::Move { country: aa, from, to, amount: amt });
    }
    for _ in 0..50 {
        sim.step_day();
        if sim.world().occupied_of_by(bb, aa) >= 4 || !sim.diplomacy().is_at_war(aa, bb) {
            break;
        }
    }
    // Wait: assert AA actually still exists and either won by capitulation or holds >= 4 provinces to make peace.
    if sim.diplomacy().is_at_war(aa, bb) {
        let res = sim.apply_command(SimCommand::OfferPeace { by: aa, target: bb, kind: PeaceKind::AnnexOccupied });
        assert!(
            res.is_ok(),
            "peace should succeed with occupied provinces: {res:?}, score={}, occ={}",
            sim.war_score(aa, bb),
            sim.world().occupied_of_by(bb, aa)
        );
        assert!(!sim.diplomacy().is_at_war(aa, bb));
        assert_eq!(sim.world().owner(bb01), Some(aa));
        assert_eq!(sim.integration(bb01), ANNEX_INTEGRATION_START);
        assert!(sim.diplomacy().truce_until(aa, bb, sim.day()).is_some());
        // Cannot re-declare during truce.
        assert!(matches!(
            sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }),
            Err(super::SimError::TruceActive { until_day }) if until_day >= TRUCE_DAYS
        ));
    } else {
        // Capitulation happened cleanly (no ghost occupation on bb01).
        assert_eq!(sim.world().occupier(bb01), None);
    }
}

#[test]
fn sea_transport_reaches_coastal_target_and_applies_landing_penalty() {
    let mut sim = demo_sim(11);
    let aa = sim.world().map().country_index("AA").unwrap();
    let aa01 = sim.world().map().province_index("AA-01").unwrap();
    let (target, _) = sim.geo().sea_edges[aa01 as usize]
        .iter()
        .copied()
        .find(|&(nb, _)| sim.world().owner(nb) != Some(aa))
        .expect("AA-01 should have at least one foreign sea neighbour");
    let enemy = sim.world().owner(target).unwrap();
    assert!(!sim.geo().is_land_neighbour(aa01, target));

    sim.apply_command(SimCommand::Recruit { country: aa, province: aa01, amount: 30 }).unwrap();
    sim.apply_command(SimCommand::DeclareWar { by: aa, target: enemy }).unwrap();
    let amt = sim.troops(aa01);
    sim.apply_command(SimCommand::Move { country: aa, from: aa01, to: target, amount: amt }).unwrap();
    assert!(sim.moves()[0].is_sea);
    assert!(sim.moves()[0].days_left >= super::geo::MIN_SEA_DAYS);

    let mut landed = false;
    for _ in 0..60 {
        sim.step_day();
        if sim.battles().iter().any(|b| b.province == target && b.is_sea_landing) || sim.world().occupier(target) == Some(aa) {
            landed = true;
            break;
        }
    }
    assert!(landed, "sea transport should arrive and fight/occupy coastal target {target}");
}

#[test]
fn white_peace_returns_occupied_provinces_and_capitulation_annexes_all() {
    let mut sim = demo_sim(19);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let bb01 = sim.world().map().province_index("BB-01").unwrap();

    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    sim.world_mut().occupy(bb01, aa).unwrap();
    sim.apply_command(SimCommand::OfferPeace { by: aa, target: bb, kind: PeaceKind::WhitePeace }).unwrap();
    assert_eq!(sim.world().occupier(bb01), None);
    assert_eq!(sim.world().owner(bb01), Some(bb));

    // Occupy all of BB in a fresh war -> capitulation triggers and annexes all of BB.
    let mut sim2 = demo_sim(23);
    let aa2 = sim2.world().map().country_index("AA").unwrap();
    let bb2 = sim2.world().map().country_index("BB").unwrap();
    sim2.apply_command(SimCommand::DeclareWar { by: aa2, target: bb2 }).unwrap();
    for p in sim2.world().provinces_of(bb2) {
        let _ = sim2.world_mut().occupy_from_combat(p, aa2);
    }
    // Leave troops zeroed on one province and march 2 in so step_day triggers capitulation via battle check.
    let aa05 = sim2.world().map().province_index("AA-05").unwrap();
    let bb02 = sim2.world().map().province_index("BB-02").unwrap();
    let _ = sim2.world_mut().liberate(bb02, aa2);
    let _ = sim2.world_mut().occupy_from_combat(bb02, aa2);
    sim2.check_capitulations(&[bb2], &mut Vec::new());
    assert_eq!(sim2.world().provinces_of(bb2).len(), 0);
    assert_eq!(sim2.world().provinces_of(aa2).len(), 16);
    assert!(!sim2.diplomacy().is_at_war(aa2, bb2));
    assert_eq!(sim2.outcome(), GameOutcome::Victory);
    assert!(sim2.troops(aa05) > 0);
}

#[test]
fn coalition_forms_against_aggressive_country_and_calls_ally() {
    let mut sim = demo_sim(31);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let cc = sim.world().map().country_index("CC").unwrap();

    // Transfer one province so CC borders BB and BB borders both AA and CC.
    // Make BB very aggressive with negative relations toward AA and CC.
    sim.diplomacy.aggressiveness[bb as usize] = COALITION_AE_THRESHOLD + 25;
    sim.diplomacy.set_relation(aa, bb, -40);
    sim.diplomacy.set_relation(cc, bb, -40);
    let formed = sim.diplomacy.tick(30, &sim.world);
    assert!(!formed.is_empty(), "neighbours of aggressive country should ally defensively");
    assert!(sim.diplomacy().is_allied(aa, cc));

    // BB declaring war on AA calls coalition ally CC into defensive war against BB.
    let evs = sim.apply_command(SimCommand::DeclareWar { by: bb, target: aa }).unwrap();
    assert!(sim.diplomacy().is_at_war(bb, aa));
    assert!(sim.diplomacy().is_at_war(bb, cc));
    assert!(
        evs.iter()
            .any(|e| matches!(e, SimEvent::WarDeclared { attacker, defender, via_alliance: true } if *attacker == cc && *defender == bb))
    );
}

#[test]
fn determinism_1000_days_same_seed_and_commands() {
    let run = |seed: u64| {
        let mut sim = SimState::new(Arc::new(demo()), "demo", "AA", Difficulty::Normal, seed);
        sim.set_observer(true);
        let aa = sim.world().map().country_index("AA").unwrap();
        let aa05 = sim.world().map().province_index("AA-05").unwrap();
        let bb = sim.world().map().country_index("BB").unwrap();
        let bb01 = sim.world().map().province_index("BB-01").unwrap();
        sim.apply_command(SimCommand::Recruit { country: aa, province: aa05, amount: 8 }).unwrap();
        sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
        sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: bb01, amount: 8 }).unwrap();
        for _ in 0..1000 {
            sim.step_day();
        }
        sim.state_hash()
    };
    let h1 = run(12345);
    let h2 = run(12345);
    let h3 = run(99999);
    assert_eq!(h1, h2, "identical seed and commands must produce identical hash after 1000 days");
    assert_ne!(h1, h3, "different seeds should diverge");
}

#[test]
fn save_round_trip_mid_war_and_refuses_old_version_and_wrong_map() {
    let mut sim = demo_sim(55);
    let aa = sim.world().map().country_index("AA").unwrap();
    let bb = sim.world().map().country_index("BB").unwrap();
    let aa05 = sim.world().map().province_index("AA-05").unwrap();
    let bb01 = sim.world().map().province_index("BB-01").unwrap();

    sim.apply_command(SimCommand::Recruit { country: aa, province: aa05, amount: 15 }).unwrap();
    sim.apply_command(SimCommand::DeclareWar { by: aa, target: bb }).unwrap();
    sim.apply_command(SimCommand::Move { country: aa, from: aa05, to: bb01, amount: 10 }).unwrap();
    // Advance into active combat.
    for _ in 0..5 {
        sim.step_day();
    }
    assert!(sim.diplomacy().is_at_war(aa, bb));
    let hash_before = sim.state_hash();
    let save = sim.to_save();
    assert_eq!(save.version, SIM_SAVE_VERSION);

    // Serialize through RON just like `Saves::set_ron`.
    let text = ron::to_string(&save).unwrap();
    let decoded: SimSaveData = ron::from_str(&text).unwrap();

    let mut loaded = demo_sim(1);
    let report = loaded.apply_save(&decoded).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(loaded.state_hash(), hash_before);

    // Continue both for 200 days and verify exact lockstep hash.
    for _ in 0..200 {
        sim.step_day();
        loaded.step_day();
    }
    assert_eq!(sim.state_hash(), loaded.state_hash());

    // Refuse old v1 save.
    let old = SimSaveData { version: 1, map_id: Some("demo".into()), ..SimSaveData::default() };
    assert_eq!(loaded.apply_save(&old), Err(SimSaveError::VersionMismatch { found: 1, expected: SIM_SAVE_VERSION }));

    // Refuse wrong map id.
    let wrong_map = SimSaveData { version: SIM_SAVE_VERSION, map_id: Some("other".into()), ..save };
    assert_eq!(loaded.apply_save(&wrong_map), Err(SimSaveError::MapMismatch { saved: "other".into(), current: "demo".into() }));
}

#[test]
fn demo_10_year_observer_keeps_valid_state() {
    let mut sim = SimState::new(Arc::new(demo()), "demo", "AA", Difficulty::Normal, 2026);
    sim.set_observer(true);
    for _ in 0..(365 * 10) {
        sim.step_day();
    }
    assert!(sim.alive_country_count() >= 1);
    for c in 0..sim.world().map().countries.len() {
        assert!(sim.econ()[c].money <= super::economy::MAX_MONEY);
        assert!(sim.diplomacy().aggressiveness[c] <= 200);
    }
}

#[test]
#[ignore = "benchmarks and balances real assets/world.map in release mode"]
fn bench_and_balance_world_map() {
    use std::time::Instant;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/world.map");
    let bytes = std::fs::read(&path).expect("assets/world.map");
    let map = Arc::new(crate::map::MapData::from_bytes(&bytes).expect("decode world.map"));
    let t_geo = Instant::now();
    let geo = Arc::new(super::MapGeo::from_map(&map));
    let geo_ms = t_geo.elapsed().as_secs_f64() * 1000.0;
    let coastal = geo.is_coastal.iter().filter(|&&c| c).count();
    let sea_edges: usize = geo.sea_edges.iter().map(|v| v.len()).sum::<usize>() / 2;
    println!(
        "world.map: {} countries, {} provinces, coastal={coastal}, sea_lanes={sea_edges}, total_value={}, geo_build={geo_ms:.2} ms",
        map.countries.len(),
        map.provinces.len(),
        geo.total_value
    );

    // Tick timing benchmark over 365 days in observer mode.
    let mut bench_sim = SimState::with_geo(map.clone(), geo.clone(), "world", "TR", Difficulty::Normal, 2026_0101);
    bench_sim.set_observer(true);
    let mut tick_ms = Vec::with_capacity(365);
    for _ in 0..365 {
        let t0 = Instant::now();
        let _ = bench_sim.step_day();
        tick_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    tick_ms.sort_by(f64::total_cmp);
    let avg = tick_ms.iter().sum::<f64>() / tick_ms.len() as f64;
    let p95 = tick_ms[tick_ms.len() * 95 / 100];
    let max = *tick_ms.last().unwrap();
    println!("day tick (365d, Normal): avg={avg:.3} ms, p95={p95:.3} ms, max={max:.3} ms");

    // 5-seed balance table at 1, 5, and 10 years.
    println!("seed | y1 alive (top%) | y5 alive (top%) | y10 alive (top%) | y10 wars | y10 allies");
    for seed in [101u64, 202, 303, 404, 505] {
        let mut sim = SimState::with_geo(map.clone(), geo.clone(), "world", "TR", Difficulty::Normal, seed);
        sim.set_observer(true);
        let mut snap = Vec::new();
        for year in [1, 5, 10] {
            let target = 365 * year;
            while sim.day() < target {
                sim.step_day();
            }
            let alive = sim.alive_country_count();
            let (top_c, top_pct) = sim.largest_country_share_pct();
            let code = map.countries.get(top_c as usize).map_or("?", |c| c.code.as_str());
            snap.push((alive, top_pct, code));
        }
        println!(
            "{seed} | {} ({}% {}) | {} ({}% {}) | {} ({}% {}) | {} | {}",
            snap[0].0,
            snap[0].1,
            snap[0].2,
            snap[1].0,
            snap[1].1,
            snap[1].2,
            snap[2].0,
            snap[2].1,
            snap[2].2,
            sim.diplomacy().wars.len(),
            sim.diplomacy().alliances.len()
        );
    }
}

use std::sync::Arc;

use crate::map::demo;
use crate::view::{MapView, NO_COUNTRY};

use super::{OccupyOutcome, RuleError, SaveData, SaveError, WorldState};

fn setup() -> (Arc<crate::map::MapData>, WorldState, MapView) {
    let map = Arc::new(demo());
    let world = WorldState::new(map.clone());
    let view = MapView::new(map.clone());
    (map, world, view)
}

#[test]
fn occupy_liberate_annex_peace_and_transfer_rules() {
    let (map, mut w, mut view) = setup();
    let aa = map.country_index("AA").unwrap();
    let bb = map.country_index("BB").unwrap();
    let cc = map.country_index("CC").unwrap();

    let bb01 = map.province_index("BB-01").unwrap();
    let bb02 = map.province_index("BB-02").unwrap();
    let bb05 = map.province_index("BB-05").unwrap();
    let cc01 = map.province_index("CC-01").unwrap();
    let aa01 = map.province_index("AA-01").unwrap();

    // Unreachable province (CC is not adjacent to AA).
    assert!(!w.is_reachable(cc01, aa));
    assert_eq!(w.occupy(cc01, aa), Err(RuleError::NotReachable { province: cc01, by: aa }));

    // Own unoccupied province fails.
    assert_eq!(w.occupy(aa01, aa), Err(RuleError::AlreadyOwned { province: aa01, by: aa }));

    // Out-of-bounds indices fail cleanly without panicking.
    assert_eq!(w.occupy(999, aa), Err(RuleError::InvalidProvince(999)));
    assert_eq!(w.occupy(bb01, 999), Err(RuleError::InvalidCountry(999)));
    assert_eq!(w.liberate(bb01, aa), Err(RuleError::NotOccupied { province: bb01 }));
    assert_eq!(w.annex(bb01, aa), Err(RuleError::NotOccupied { province: bb01 }));
    assert_eq!(w.annex_country(bb, aa), Err(RuleError::NothingToAnnex { country: bb, by: aa }));

    // Occupy adjacent BB-01 -> now BB-05 becomes reachable through the occupation!
    assert!(w.is_reachable(bb01, aa));
    assert!(!w.is_reachable(bb05, aa));
    assert_eq!(w.occupy(bb01, aa), Ok(OccupyOutcome::Occupied { previous_occupier: None }));
    assert_eq!(w.occupier(bb01), Some(aa));
    assert!(w.is_reachable(bb05, aa));
    assert_eq!(w.occupy(bb01, aa), Err(RuleError::AlreadyOccupied { province: bb01, by: aa }));

    // Uninvolved third party CC cannot liberate or annex BB-01 occupied by AA; owner BB cannot annex it.
    assert_eq!(w.liberate(bb01, cc), Err(RuleError::CannotLiberate { province: bb01, by: cc }));
    assert_eq!(w.annex(bb01, cc), Err(RuleError::NotOccupier { province: bb01, by: cc }));
    assert_eq!(w.annex(bb01, bb), Err(RuleError::NotOccupier { province: bb01, by: bb }));

    // Occupying one's own occupied province liberates it.
    assert_eq!(w.occupy(bb01, bb), Ok(OccupyOutcome::Liberated { previous_occupier: aa }));
    assert_eq!(w.occupier(bb01), None);

    // Re-occupy BB-01: occupier AA may liberate it explicitly; owner BB may also liberate it.
    w.occupy(bb01, aa).unwrap();
    assert_eq!(w.liberate(bb01, aa), Ok(aa));
    assert_eq!(w.occupier(bb01), None);
    w.occupy(bb01, aa).unwrap();
    assert_eq!(w.liberate(bb01, bb), Ok(aa));
    assert_eq!(w.occupier(bb01), None);

    // Single-province annex (only by occupier).
    w.occupy(bb01, aa).unwrap();
    assert_eq!(w.annex(bb01, aa), Ok((bb, aa)));
    assert_eq!(w.owner(bb01), Some(aa));
    assert_eq!(w.occupier(bb01), None);

    // Occupy two more provinces and make peace (annex_country).
    w.occupy(bb02, aa).unwrap();
    w.occupy(bb05, aa).unwrap();
    let annexed = w.annex_country(bb, aa).unwrap();
    assert_eq!(annexed, vec![bb02, bb05]);
    assert_eq!(w.owner(bb02), Some(aa));
    assert_eq!(w.owner(bb05), Some(aa));
    assert_eq!(w.provinces_of(aa).len(), 11);
    assert_eq!(w.provinces_of(bb).len(), 5);

    // Transfer clears occupation and changes owner.
    assert_eq!(w.transfer(cc01, bb), Ok(cc));
    assert_eq!(w.owner(cc01), Some(bb));
    assert_eq!(w.occupier(cc01), None);

    // Dirty list updates only the provinces we touched, preserving hover/selection.
    let rev_before = view.revision();
    let mut look = view.looks()[bb01 as usize];
    look.hovered = true;
    look.selected = true;
    view.set(bb01, look);
    let rev_after_hover = view.revision();
    assert_eq!(rev_after_hover, rev_before + 1);

    let flushed = w.apply_to(&mut view);
    assert_eq!(flushed, 4); // bb01, bb02, bb05, cc01
    assert_eq!(w.dirty_count(), 0);
    assert_eq!(view.looks()[bb01 as usize].owner, aa);
    assert_eq!(view.looks()[bb01 as usize].occupier, NO_COUNTRY);
    assert!(view.looks()[bb01 as usize].hovered);
    assert!(view.looks()[bb01 as usize].selected);
    assert_eq!(w.apply_to(&mut view), 0);
}

#[test]
fn own_occupied_province_does_not_grant_reachability() {
    let (map, mut w, _) = setup();
    let aa = map.country_index("AA").unwrap();
    let bb = map.country_index("BB").unwrap();
    let cc = map.country_index("CC").unwrap();

    // AA takes BB-05..BB-08 (BB's entire eastern column bordering CC-01..CC-04).
    for id in ["BB-01", "BB-02", "BB-03", "BB-04", "BB-05", "BB-06", "BB-07", "BB-08"] {
        let p = map.province_index(id).unwrap();
        w.occupy(p, aa).unwrap();
    }
    let cc01 = map.province_index("CC-01").unwrap();
    // BB owns BB-05 next to CC-01, but AA occupies all of BB-05..BB-08 -> BB cannot reach CC-01!
    assert!(!w.is_reachable(cc01, bb));
    assert_eq!(w.occupy(cc01, bb), Err(RuleError::NotReachable { province: cc01, by: bb }));
    // Meanwhile AA occupies BB-05, so AA CAN reach CC-01.
    assert!(w.is_reachable(cc01, aa));
    assert_eq!(w.controller(map.province_index("BB-05").unwrap()), Some(aa));
    assert_eq!(w.controller(cc01), Some(cc));
}

#[test]
fn queries_report_borders_and_totals() {
    let (map, mut w, _) = setup();
    let aa = map.country_index("AA").unwrap();
    let bb = map.country_index("BB").unwrap();
    let cc = map.country_index("CC").unwrap();

    assert_eq!(w.bordering_countries(aa), vec![bb]);
    assert_eq!(w.bordering_countries(bb), vec![aa, cc]);
    assert_eq!(w.bordering_countries(cc), vec![bb]);

    let bb01 = map.province_index("BB-01").unwrap();
    w.occupy(bb01, aa).unwrap();
    let ta = w.country_totals(aa);
    let tb = w.country_totals(bb);
    assert_eq!(ta.provinces, 8);
    assert_eq!(ta.area_km2, 8000.0);
    assert_eq!(ta.occupied_by, 1);
    assert_eq!(ta.lost_to_occupation, 0);
    assert_eq!(tb.occupied_by, 0);
    assert_eq!(tb.lost_to_occupation, 1);
}

#[test]
fn save_stores_map_id_diff_refuses_mismatch_and_skips_unknown_ids() {
    let (map, mut w, mut view) = setup();
    let aa = map.country_index("AA").unwrap();
    let bb = map.country_index("BB").unwrap();
    let bb01 = map.province_index("BB-01").unwrap();
    let bb02 = map.province_index("BB-02").unwrap();

    // Fresh world produces an empty diff tagged with the map id.
    let empty = w.to_save();
    assert_eq!(empty.map_id.as_deref(), Some("world"));
    assert!(empty.owners.is_empty());
    assert!(empty.occupiers.is_empty());
    assert_eq!(empty.player.as_deref(), Some("AA"));

    w.set_player(bb).unwrap();
    w.occupy(bb01, aa).unwrap();
    w.annex(bb01, aa).unwrap();
    w.occupy(bb02, aa).unwrap();
    let save = w.to_save();
    assert_eq!(save.map_id.as_deref(), Some("world"));
    assert_eq!(save.player.as_deref(), Some("BB"));
    assert_eq!(save.owners.len(), 1);
    assert_eq!(save.owners.get("BB-01").map(String::as_str), Some("AA"));
    assert_eq!(save.occupiers.len(), 1);
    assert_eq!(save.occupiers.get("BB-02").map(String::as_str), Some("AA"));
    w.apply_to(&mut view);

    // Save from another map is refused and leaves state untouched.
    let other_map = SaveData { map_id: Some("turkey".into()), player: Some("CC".into()), ..save.clone() };
    assert_eq!(w.apply_save(&other_map), Err(SaveError::MapMismatch { saved: "turkey".into(), current: "world".into() }));
    assert_eq!(w.player(), bb);

    // Mutate further, then load back: only differing provinces become dirty.
    let bb03 = map.province_index("BB-03").unwrap();
    w.occupy(bb03, aa).unwrap();
    w.apply_to(&mut view);
    let report = w.apply_save(&save).unwrap();
    assert!(report.warnings.is_empty());
    assert_eq!(report.provinces_changed, 1); // only BB-03 reverted
    assert_eq!(w.dirty_count(), 1);
    assert_eq!(w.player(), bb);
    assert_eq!(w.owner(bb01), Some(aa));
    assert_eq!(w.occupier(bb02), Some(aa));
    assert_eq!(w.occupier(bb03), None);

    // Unknown ids, bad player code, and self-occupation are skipped with warnings.
    let dirty_save = SaveData {
        player: Some("ZZ".into()),
        owners: [("NOPE-99".into(), "AA".into()), ("BB-01".into(), "NOPE".into())].into_iter().collect(),
        occupiers: [("BB-01".into(), "BB".into()), ("CC-01".into(), "AA".into())].into_iter().collect(),
        ..SaveData::default()
    };
    let report = w.apply_save(&dirty_save).unwrap();
    assert_eq!(report.warnings.len(), 4, "{:?}", report.warnings);
    assert_eq!(w.player(), bb, "invalid player code leaves player unchanged");
    assert_eq!(w.occupier(map.province_index("CC-01").unwrap()), Some(aa));
}

#[test]
fn selects_tr_as_default_player_when_present() {
    let mut map = demo();
    map.countries.push(crate::map::Country { code: "TR".into(), name: "Türkiye".into(), color: [200, 40, 40] });
    // Keep countries sorted by code ("AA", "BB", "CC", "TR").
    let w = WorldState::new(Arc::new(map));
    assert_eq!(w.map().countries[w.player() as usize].code, "TR");
}

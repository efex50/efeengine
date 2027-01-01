use super::*;

struct A;
struct B;
struct R;

fn par(s: &mut Schedule, a: Access) {
    s.add_par(Stage::Update, a, Box::new(|_| {}), "p");
}
fn excl(s: &mut Schedule) {
    s.add(Stage::Update, Box::new(|_| {}), "x");
}
fn shape(s: &mut Schedule) -> Vec<(usize, usize, bool)> {
    s.batches(Stage::Update).iter().map(|b| (b.start, b.end, b.exclusive)).collect()
}

#[test]
fn disjoint_par_systems_share_a_batch() {
    let mut s = Schedule::new();
    par(&mut s, Access::new().write::<A>());
    par(&mut s, Access::new().write::<B>());
    par(&mut s, Access::new().res_mut::<R>());
    assert_eq!(shape(&mut s), vec![(0, 3, false)]);
}

#[test]
fn read_read_does_not_conflict() {
    let mut s = Schedule::new();
    par(&mut s, Access::new().read::<A>());
    par(&mut s, Access::new().read::<A>());
    assert_eq!(shape(&mut s), vec![(0, 2, false)]);
}

#[test]
fn conflicting_systems_keep_order_in_separate_batches() {
    let mut s = Schedule::new();
    par(&mut s, Access::new().write::<A>()); // 0
    par(&mut s, Access::new().read::<A>()); // 1 conflicts with 0
    par(&mut s, Access::new().write::<B>()); // 2 joins 1 (no look-ahead)
    par(&mut s, Access::new().read::<B>()); // 3 conflicts with 2
    assert_eq!(shape(&mut s), vec![(0, 1, false), (1, 3, false), (3, 4, false)]);
}

#[test]
fn exclusive_system_closes_a_batch() {
    let mut s = Schedule::new();
    par(&mut s, Access::new().read::<A>());
    excl(&mut s);
    par(&mut s, Access::new().read::<B>());
    par(&mut s, Access::new().read::<A>());
    excl(&mut s);
    assert_eq!(shape(&mut s), vec![(0, 1, false), (1, 2, true), (2, 4, false), (4, 5, true)]);
    assert_eq!(s.len(Stage::Update), 5);
}

#[test]
fn stages_are_independent() {
    let mut s = Schedule::new();
    par(&mut s, Access::new().write::<A>());
    s.add_par(Stage::PostUpdate, Access::new().write::<A>(), Box::new(|_| {}), "p");
    assert_eq!(s.batches(Stage::PostUpdate).len(), 1);
    assert_eq!(s.batches(Stage::Update).len(), 1);
}

#[test]
fn add_par_accepts_matching_access_name() {
    let mut s = Schedule::new();
    s.add_par(Stage::Update, Access::new().named("mover").write::<A>(), Box::new(|_| {}), "mover");
    assert_eq!(s.system_names(Stage::Update), vec!["mover"]);
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "differs from registration name")]
fn add_par_rejects_mismatched_access_name_in_debug() {
    let mut s = Schedule::new();
    s.add_par(Stage::Update, Access::new().named("velocity").write::<A>(), Box::new(|_| {}), "velocity_system");
}

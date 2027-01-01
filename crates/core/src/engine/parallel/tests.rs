use super::*;
use efeengine_platform::thread;
use efeengine_platform::time::Instant;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Copy)]
struct A(#[allow(dead_code)] u32);
#[derive(Clone, Copy)]
struct B(#[allow(dead_code)] u32);
struct R1;
struct R2;

/// A burst far larger than the pool (the case that filled the channel on a long frame): the
/// caller must finish it itself without waiting on a channel, and every task runs once.
#[test]
fn large_burst_completes_without_blocking() {
    let ex = Executor::new(2);
    let hits = AtomicUsize::new(0);
    let (n, rounds) = if cfg!(miri) { (100, 2) } else { (20_000, 20) };
    let mut closures: Vec<_> = (0..n)
        .map(|_| {
            || {
                hits.fetch_add(1, Ordering::Relaxed);
            }
        })
        .collect();
    let mut tasks: Vec<&mut (dyn FnMut() + Send)> = closures.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
    let t = Instant::now();
    for _ in 0..rounds {
        ex.run(&mut tasks);
    }
    assert_eq!(hits.load(Ordering::Relaxed), n * rounds);
    assert!(cfg!(miri) || t.elapsed() < Duration::from_secs(20));
}

/// The panic slot lock is taken by the main thread while a helper may hold it: `lock_nb`
/// spins instead of waiting in the OS, and recovers a poisoned lock.
#[test]
fn lock_nb_spins_and_recovers_poison() {
    let m = Arc::new(Mutex::new(0u32));
    let m2 = m.clone();
    let locked = Arc::new(AtomicBool::new(false));
    let locked2 = locked.clone();
    let h = std::thread::spawn(move || {
        let mut g = m2.lock().unwrap();
        locked2.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(50));
        *g = 7;
    });
    // Under load the holder may start late: lock only once it has the lock.
    while !locked.load(Ordering::Acquire) {
        thread::yield_now();
    }
    assert_eq!(*crate::thread_pool::lock_nb(&m), 7);
    h.join().unwrap();
    let m3 = m.clone();
    let _ = std::thread::spawn(move || {
        let _g = m3.lock().unwrap();
        panic!("poison");
    })
    .join();
    assert_eq!(*crate::thread_pool::lock_nb(&m), 7);
}

#[test]
fn access_conflicts() {
    let ra = Access::new().read::<A>();
    let ra2 = Access::new().read::<A>();
    let wa = Access::new().write::<A>();
    let wb = Access::new().write::<B>();
    assert!(!ra.conflicts(&ra2), "read/read is fine");
    assert!(ra.conflicts(&wa) && wa.conflicts(&ra), "read/write conflicts both ways");
    assert!(wa.conflicts(&wa.clone()), "write/write conflicts");
    assert!(!wa.conflicts(&wb), "disjoint components");
    let r = Access::new().res::<R1>();
    let w = Access::new().res_mut::<R1>();
    assert!(!r.conflicts(&r.clone()));
    assert!(r.conflicts(&w) && w.conflicts(&r) && w.conflicts(&w.clone()));
    assert!(!w.conflicts(&Access::new().res_mut::<R2>()));
    assert!(!w.conflicts(&wa), "a resource never conflicts with a component");
    assert!(!Access::new().conflicts(&wa));
}

fn run_counts(threads: usize, n: usize) {
    let exec = Executor::new(threads);
    let counts: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
    let mut closures: Vec<_> = counts
        .iter()
        .map(|c| {
            move || {
                c.fetch_add(1, Ordering::SeqCst);
            }
        })
        .collect();
    let mut tasks: Vec<&mut (dyn FnMut() + Send)> = closures.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
    exec.run(&mut tasks);
    assert!(counts.iter().all(|c| c.load(Ordering::SeqCst) == 1), "threads={threads}");
}

#[test]
fn executor_runs_every_task_once() {
    for threads in [1, 2, 8] {
        for n in [0, 1, 2, 7, 100] {
            run_counts(threads, n);
        }
    }
}

#[test]
fn executor_runs_in_order_when_single() {
    let exec = Executor::new(1);
    let log = Mutex::new(Vec::new());
    let mut cs: Vec<_> = (0..5)
        .map(|i| {
            let log = &log;
            move || log.lock().unwrap().push(i)
        })
        .collect();
    let mut tasks: Vec<&mut (dyn FnMut() + Send)> = cs.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
    exec.run(&mut tasks);
    assert_eq!(*log.lock().unwrap(), vec![0, 1, 2, 3, 4]);
}

#[test]
fn executor_reraises_panic_after_all_tasks() {
    let exec = Executor::new(4);
    let ran = AtomicUsize::new(0);
    let r = catch_unwind(AssertUnwindSafe(|| {
        let mut cs: Vec<_> = (0..8)
            .map(|i| {
                let ran = &ran;
                move || {
                    ran.fetch_add(1, Ordering::SeqCst);
                    assert!(i != 3, "boom");
                }
            })
            .collect();
        let mut tasks: Vec<&mut (dyn FnMut() + Send)> = cs.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
        exec.run(&mut tasks);
    }));
    let err = r.expect_err("panic is re-raised");
    assert_eq!(*err.downcast_ref::<&str>().unwrap(), "boom");
    assert_eq!(ran.load(Ordering::SeqCst), 8, "the other tasks still ran");
}

#[test]
fn executor_nested_run() {
    let exec = Executor::new(4);
    let total = AtomicUsize::new(0);
    let exec_ref = &exec;
    let total_ref = &total;
    let mut outer: Vec<_> = (0..4)
        .map(|_| {
            move || {
                let mut inner: Vec<_> = (0..4)
                    .map(|_| {
                        move || {
                            total_ref.fetch_add(1, Ordering::SeqCst);
                        }
                    })
                    .collect();
                let mut tasks: Vec<&mut (dyn FnMut() + Send)> = inner.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
                exec_ref.run(&mut tasks);
            }
        })
        .collect();
    let mut tasks: Vec<&mut (dyn FnMut() + Send)> = outer.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
    exec.run(&mut tasks);
    assert_eq!(total.load(Ordering::SeqCst), 16);
}

fn panic_order(threads: usize) {
    let exec = Executor::new(threads);
    let ran = AtomicUsize::new(0);
    let r = catch_unwind(AssertUnwindSafe(|| {
        let mut cs: Vec<_> = (0..8usize)
            .map(|i| {
                let ran = &ran;
                move || {
                    // make the higher index panic first in time on the parallel path
                    if i == 2 {
                        thread::sleep(Duration::from_millis(20));
                    }
                    ran.fetch_add(1, Ordering::SeqCst);
                    assert!(i != 2, "task two");
                    assert!(i != 5, "task five");
                }
            })
            .collect();
        let mut tasks: Vec<&mut (dyn FnMut() + Send)> = cs.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
        exec.run(&mut tasks);
    }));
    let err = r.expect_err("panic is re-raised");
    assert_eq!(*err.downcast_ref::<&str>().unwrap(), "task two", "threads={threads}");
    assert_eq!(ran.load(Ordering::SeqCst), 8, "every task ran, threads={threads}");
}

#[test]
fn panic_of_lowest_index_wins_inline() {
    panic_order(1);
}

#[test]
fn panic_of_lowest_index_wins_parallel() {
    for _ in 0..5 {
        panic_order(4);
    }
}

#[test]
fn nested_runs_never_exceed_thread_bound() {
    for threads in [2usize, 3] {
        for _ in 0..5 {
            let exec = Executor::new(threads);
            let cur = AtomicUsize::new(0);
            let max = AtomicUsize::new(0);
            let (exec_ref, cur_ref, max_ref) = (&exec, &cur, &max);
            let mut outer: Vec<_> = (0..4)
                .map(|_| {
                    move || {
                        let mut inner: Vec<_> = (0..4)
                            .map(|_| {
                                move || {
                                    let now = cur_ref.fetch_add(1, Ordering::SeqCst) + 1;
                                    max_ref.fetch_max(now, Ordering::SeqCst);
                                    thread::sleep(Duration::from_millis(2));
                                    cur_ref.fetch_sub(1, Ordering::SeqCst);
                                }
                            })
                            .collect();
                        let mut tasks: Vec<&mut (dyn FnMut() + Send)> = inner.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
                        exec_ref.run(&mut tasks);
                    }
                })
                .collect();
            let mut tasks: Vec<&mut (dyn FnMut() + Send)> = outer.iter_mut().map(|c| c as &mut (dyn FnMut() + Send)).collect();
            exec.run(&mut tasks);
            let m = max.load(Ordering::SeqCst);
            assert!(m <= threads, "max concurrent {m} > threads {threads}");
            // A helper releases its slot after its last task counted as done, so `run` may
            // return first. A slot that is never released still fails.
            let deadline = Instant::now() + Duration::from_secs(10);
            while exec.helpers.load(Ordering::SeqCst) != 0 {
                assert!(Instant::now() < deadline, "all helper slots released");
                thread::yield_now();
            }
        }
    }
}

#[test]
fn for_chunks_covers_range_once() {
    for threads in [1, 4] {
        let exec = Executor::new(threads);
        let hits: Vec<AtomicUsize> = (0..1000).map(|_| AtomicUsize::new(0)).collect();
        exec.for_chunks(1000, 64, &|r| {
            for i in r {
                hits[i].fetch_add(1, Ordering::SeqCst);
            }
        });
        assert!(hits.iter().all(|h| h.load(Ordering::SeqCst) == 1));
    }
}

#[test]
fn slow_task_does_not_deadlock_caller() {
    // a task that finishes late must still be waited for
    let exec = Executor::new(2);
    let flag = AtomicBool::new(false);
    let mut a = || {
        thread::sleep(Duration::from_millis(30));
        flag.store(true, Ordering::SeqCst);
    };
    let mut b = || {};
    exec.run(&mut [&mut a, &mut b]);
    assert!(flag.load(Ordering::SeqCst));
}

// ---- engine-level tests (headless engine, par systems) ----

use crate::engine::components::{Transform, Velocity};
use crate::engine::{
    Engine,
    config::{EngineConfig, Threads},
    schedule::Stage,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct M0(u32);
#[derive(Clone, Copy, Debug, PartialEq)]
struct M1(u32);
#[derive(Clone, Copy, Debug, PartialEq)]
struct M2(u32);
#[derive(Clone, Copy, Debug, PartialEq)]
struct M3(u32);
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tag(u32);
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ev(u32);

fn engine(threads: Threads) -> Engine {
    let mut cfg = EngineConfig::headless();
    cfg.threads = threads;
    Engine::with_config(cfg).expect("headless engine")
}

#[test]
fn engine_threads_follow_config() {
    assert_eq!(engine(Threads::Auto).threads(), 1, "headless Auto is Single");
    assert_eq!(engine(Threads::Single).threads(), 1);
    assert_eq!(engine(Threads::Fixed(1)).threads(), 1);
    let mut e = engine(Threads::Fixed(3));
    assert_eq!(e.threads(), 3);
    e.set_threads(Threads::Single);
    assert_eq!(e.threads(), 1);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "par system `badquery` accesses")]
fn undeclared_query_panics_with_system_name() {
    let mut e = engine(Threads::Single);
    e.world_mut().spawn((M0(1),));
    e.add_par_system(Stage::Update, Access::new().named("badquery").read::<M0>(), |cx| {
        for m in &mut cx.query::<&mut M0>() {
            m.0 += 1;
        }
    });
    e.run_frames(1, 0.016);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "par system `badquery2` accesses")]
fn undeclared_component_read_panics() {
    let mut e = engine(Threads::Single);
    e.add_par_system(Stage::Update, Access::new().named("badquery2").read::<M0>(), |cx| {
        let _ = cx.query::<&M1>().iter().count();
    });
    e.run_frames(1, 0.016);
}

#[test]
#[should_panic(expected = "par system `badres` accesses resource")]
fn undeclared_resource_panics_with_system_name() {
    let mut e = engine(Threads::Single);
    e.insert_resource(5u32);
    e.add_par_system(Stage::Update, Access::new().named("badres"), |cx| {
        let _ = cx.res::<u32>();
    });
    e.run_frames(1, 0.016);
}

#[test]
#[should_panic(expected = "par system `badresmut` accesses resource")]
fn read_declared_resource_cannot_be_written() {
    let mut e = engine(Threads::Single);
    e.insert_resource(5u32);
    e.add_par_system(Stage::Update, Access::new().named("badresmut").res::<u32>(), |cx| {
        *cx.res_mut::<u32>() += 1;
    });
    e.run_frames(1, 0.016);
}

#[test]
fn declared_resource_access_works() {
    let mut e = engine(Threads::Fixed(2));
    e.insert_resource(5u32);
    e.add_par_system(Stage::Update, Access::new().res_mut::<u32>(), |cx| {
        *cx.res_mut::<u32>() += 1;
    });
    e.run_frames(3, 0.016);
    assert_eq!(e.resources().get::<u32>().as_deref(), Some(&8));
}

/// Four non-conflicting par systems finish in the reverse of registration order (sleeps);
/// their commands and events must still merge in registration order.
#[test]
fn merge_order_is_registration_order() {
    for threads in [Threads::Single, Threads::Fixed(4)] {
        let mut e = engine(threads);
        macro_rules! sys {
            ($m:ident, $i:expr) => {
                e.add_par_system(Stage::Update, Access::new().write::<$m>(), move |cx| {
                    thread::sleep(Duration::from_millis(60 - 15 * $i as u64));
                    cx.commands().spawn((Tag($i), $m($i)));
                    cx.send(Ev($i));
                });
            };
        }
        sys!(M0, 0);
        sys!(M1, 1);
        sys!(M2, 2);
        sys!(M3, 3);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        e.add_system(Stage::Update, move |cx| {
            let evs: Vec<u32> = cx.events::<Ev>().iter().map(|e| e.0).collect();
            if !evs.is_empty() {
                *seen2.lock().unwrap() = evs;
            }
        });
        e.run_frames(2, 0.016);
        assert_eq!(*seen.lock().unwrap(), vec![0, 1, 2, 3], "event order, {threads:?}");
        let mut tags: Vec<(u32, u32)> = e.state.world.query::<(hecs::Entity, &Tag)>().iter().map(|(en, t)| (en.id(), t.0)).collect();
        tags.sort_unstable();
        let tags: Vec<u32> = tags.into_iter().map(|(_, t)| t).collect();
        assert_eq!(tags.len(), 8, "two frames of four spawns");
        assert_eq!(tags[..4], [0, 1, 2, 3], "spawn order, {threads:?}");
    }
}

#[test]
fn velocity_is_the_same_for_every_thread_count() {
    let run = |threads: Threads| -> Vec<(f32, f32, f32)> {
        let mut e = engine(threads);
        for i in 0..if cfg!(miri) { 40u32 } else { 5000 } {
            let f = i as f32;
            e.world_mut().spawn((
                Transform { position: glam::Vec2::new(f, -f), ..Default::default() },
                Velocity { linear: glam::Vec2::new(1.0 + f * 0.001, 2.0), angular: 0.1 },
            ));
        }
        e.run_frames(if cfg!(miri) { 3 } else { 30 }, 1.0 / 60.0);
        let mut out: Vec<(u32, (f32, f32, f32))> = e
            .state
            .world
            .query::<(hecs::Entity, &Transform)>()
            .iter()
            .map(|(en, t)| (en.id(), (t.position.x, t.position.y, t.rotation)))
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out.into_iter().map(|(_, v)| v).collect()
    };
    let single = run(Threads::Single);
    assert!(single.iter().any(|(x, _, _)| *x != 0.0));
    assert_eq!(single, run(Threads::Fixed(4)));
    assert_eq!(single, run(Threads::Fixed(2)));
}

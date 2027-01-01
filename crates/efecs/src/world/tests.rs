use core::{mem, panic::AssertUnwindSafe};

use super::*;
use crate::alloc::vec::Vec;
use crate::Entity;

#[test]
fn reuse_empty() {
    let mut world = World::new();
    let a = world.spawn(());
    world.despawn(a).unwrap();
    let b = world.spawn(());
    assert_eq!(a.id, b.id);
    assert_ne!(a.generation, b.generation);
}

#[test]
fn clear_repeats_entity_id() {
    let mut world = World::new();
    let a = world.spawn(());
    world.clear();
    let b = world.spawn(());
    assert_eq!(a.id, b.id);
    assert_eq!(a.generation, b.generation);
}

#[test]
fn spawn_at() {
    let mut world = World::new();
    let a = world.spawn(());
    world.despawn(a).unwrap();
    let b = world.spawn(());
    assert!(world.contains(b));
    assert_eq!(a.id, b.id);
    assert_ne!(a.generation, b.generation);
    world.spawn_at(a, ());
    assert!(!world.contains(b));
    assert_eq!(b.id, a.id);
    assert_ne!(b.generation, a.generation);
}

#[test]
fn reuse_populated() {
    let mut world = World::new();
    let a = world.spawn((42,));
    assert_eq!(*world.get::<&i32>(a).unwrap(), 42);
    world.despawn(a).unwrap();
    let b = world.spawn((true,));
    assert_eq!(a.id, b.id);
    assert_ne!(a.generation, b.generation);
    assert!(world.get::<&i32>(b).is_err());
    assert!(*world.get::<&bool>(b).unwrap());
}

#[test]
fn remove_nothing() {
    let mut world = World::new();
    let a = world.spawn(("abc", 123));
    world.remove::<()>(a).unwrap();
}

#[test]
fn bad_insert() {
    let mut world = World::new();
    assert!(world.insert_one(Entity::DANGLING, ()).is_err());
}

#[test]
fn deterministic_ids() {
    let mut world = World::new();
    let entities = world.spawn_batch([(); 10]).collect::<Vec<_>>();
    const DESPAWNS: [usize; 3] = [4, 0, 7];
    for index in DESPAWNS {
        world.despawn(entities[index]).unwrap();
    }

    let mut world2 = World::new();
    for (i, entity) in entities.iter().copied().enumerate() {
        if DESPAWNS.contains(&i) {
            continue;
        }
        world2.spawn_at(entity, ());
    }
    world2.set_freelist(&world.freelist().collect::<Vec<_>>());

    assert_eq!(
        world.spawn_batch([(); DESPAWNS.len() + 2]).collect::<Vec<_>>(),
        world2.spawn_batch([(); DESPAWNS.len() + 2]).collect::<Vec<_>>()
    );
}

// Covers off-by-one errors in freelist handling
#[test]
fn single_element_freelist() {
    let mut world = World::new();
    let a = world.spawn(());
    world.despawn(a).unwrap();
    let freelist = world.freelist().collect::<Vec<_>>();

    let mut world2 = World::new();
    world2.set_freelist(&freelist);
}

#[test]
fn spawn_column_batch_at_redundant() {
    use alloc::string::String;

    let mut world = World::new();
    // A column batch of two entities in the unit (no-component) archetype.
    let mut batch = crate::ColumnBatchType::new();
    batch.add::<String>();
    let batch = batch.into_batch(3);
    {
        let mut writer = batch.writer::<String>().unwrap();
        writer.push("a".into()).unwrap();
        writer.push("b".into()).unwrap();
        writer.push("c".into()).unwrap();
    }
    let batch = batch.build().unwrap();

    let e0 = Entity::from_bits(1 << 32).unwrap(); // id 0, generation 1
    let e1 = Entity::from_bits(1 << 32 | 1).unwrap(); // id 1, generation 1
    world.spawn_column_batch_at(&[e1, e0, e1], batch); // the same handle twice
    assert_eq!(world.len(), 2);
    assert_eq!(world.iter().count(), 2);
    assert_eq!(&*world.get::<&String>(e0).unwrap(), "b");
    assert_eq!(&*world.get::<&String>(e1).unwrap(), "c");
}

/// Verify that insert has the expected effect even if a component panics on drop
#[test]
#[cfg(feature = "std")]
fn panic_on_insert_drop() {
    use std::panic::catch_unwind;

    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!();
        }
    }

    let mut world = World::new();
    let e = world.spawn((Bomb,));

    // Overwrite e's Bomb with a new Bomb, causing the old one to be dropped and panic
    assert!(catch_unwind(AssertUnwindSafe(|| world.insert(e, (Bomb, true)))).is_err());
    // Confirm the bool still got inserted
    assert!(*world.get::<&bool>(e).unwrap());
    // Confirm the old entity location got cleaned up
    assert_eq!(world.iter().count(), 1);

    // Disarm remaining bomb so World drop doesn't panic
    mem::forget(world.remove_one::<Bomb>(e));
}

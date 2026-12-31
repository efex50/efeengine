//! Which side a game process is, and the descriptors the system macros emit.

use efeengine_core::engine::Engine;
use efeengine_core::engine::parallel::{Access, ParCtx};
use efeengine_core::engine::schedule::{Ctx, Stage, SystemEntry};

pub use efeengine_core::efemod::systems::{Role, Side};

/// The tagged systems added to an engine.
#[derive(Debug, Clone, Default)]
pub struct SideSystems(pub Vec<(&'static str, Side)>);

fn record(engine: &mut Engine, name: &'static str, side: Side) -> bool {
    let role = engine.resources().get::<Role>().map(|r| *r);
    if !side.runs_on(role) {
        return false;
    }
    let mut list = engine.resources().get::<SideSystems>().map(|s| s.clone()).unwrap_or_default();
    list.0.push((name, side));
    engine.insert_resource(list);
    true
}

fn finish(entry: SystemEntry<'_>, name: &'static str, order: i32) {
    entry.order(order).name(name);
}

/// Used by the macros: add a `fn(&mut Ctx)` system.
#[doc(hidden)]
pub fn add_system(engine: &mut Engine, name: &'static str, side: Side, stage: Stage, order: i32, f: fn(&mut Ctx<'_>)) {
    if record(engine, name, side) {
        finish(engine.add_system(stage, f), name, order);
    }
}

/// Used by the macros: add a system with declared access.
#[doc(hidden)]
pub fn add_par_system(engine: &mut Engine, name: &'static str, side: Side, stage: Stage, order: i32, access: Access, f: fn(&ParCtx<'_>)) {
    if record(engine, name, side) {
        finish(engine.add_par_system(stage, access, f), name, order);
    }
}

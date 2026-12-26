//! Optional semantic trace recorded by the checker for [`crate::analysis`].
//!
//! Normal compilation passes `None` so it incurs no extra allocations or metadata work.

use super::{ClosureId, Type};
use crate::diag::Span;
use crate::metadata::ClassId;
use std::collections::BTreeMap;

/// Key identifying a callable or initializer node in the effect graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TraceEffectKey {
    TopLevel,
    Func(u32),
    Closure(ClosureId),
    ClassField(ClassId, u32),
    ClassCtor(ClassId),
    ClassInit(ClassId),
    ClassMethod(ClassId, u32),
}

/// Summary of `await` and `spawn_task` effects computed by `check::effects`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent direct and transitive effect flags")]
pub struct TraceEffectInfo {
    pub direct_suspend: bool,
    pub direct_spawn: bool,
    pub may_suspend: bool,
    pub may_spawn: bool,
    pub suspend_chain: Option<String>,
    pub spawn_chain: Option<String>,
}

/// Lexical activation that owns a local slot for flow-sensitive narrowing records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TraceOwner {
    TopLevel,
    Func(u32),
    Closure(ClosureId),
    ClassInit(ClassId),
    ClassMethod(ClassId, u32),
}

/// One branch-local type narrowing applied by the checker (`if x is T` / `else`).
#[derive(Clone, Debug, PartialEq)]
pub struct TraceNarrowing {
    pub owner: TraceOwner,
    pub span: Span,
    pub slot: u32,
    pub ty: Type,
}

/// Extra checker facts discarded by normal compilation but exported by [`crate::analysis`].
#[derive(Clone, Debug, Default)]
pub struct CheckTrace {
    pub effects: BTreeMap<TraceEffectKey, TraceEffectInfo>,
    pub narrowings: Vec<TraceNarrowing>,
}

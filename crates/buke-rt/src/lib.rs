//! Shared engine-independent runtime for the Buke language.
//!
//! Contains [`BukeHeap`] (the per-module object heap behind the NaN-boxed `Any` values, with
//! quotas, generational handles and a precise tracing collector), the `buke.*` host function
//! registrations generic over [`BukeHost`], and the yield-triggered GC resume loop ([`drive_gc`]).
//!
//! The crate depends only on `buke` and `efevm`, contains no `unsafe` code, and builds for
//! `wasm32-unknown-unknown`. Both `efeengine-core` and standalone tools (`efescript`) reuse it.
//!
//! # Handles
//!
//! A strong handle is `0xFFFF` plus `(slot << 28) | generation`. Generations start at 1; freeing
//! a slot bumps its generation, so every outstanding handle to it turns stale (a trap, never an
//! alias). A slot whose generation would pass `MAX_GEN` is *retired*: it is never reused.
//!
//! # Collection
//!
//! `buke.*` functions never collect on their own (the guest's registers are not visible to a host
//! function). An allocating function that finds the heap over its soft threshold sets
//! `pending_gc` and returns `HostOk::Yield`; [`drive_gc`] then sees the yield, reads every frame
//! of the suspended fiber ([`gc_at_yield`]), and traces precisely through the root maps. If any
//! frame has no root map entry the collection is skipped (precise or nothing).
#![forbid(unsafe_code)]
// Guest values, handles and format specs are untrusted: no panics or blind indexing.
// `arithmetic_side_effects`, `as_conversions` and `wildcard_enum_match_arm` stay allowed while
// the moved B2 runtime keeps its original numeric and match code unchanged.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing), warn(clippy::pedantic))]
// Pedantic lints that do not help here (aligned with `crates/buke`).
#![allow(
    clippy::many_single_char_names,
    clippy::wildcard_imports,
    clippy::too_many_lines,
    clippy::single_match_else,
    clippy::must_use_candidate,
    clippy::missing_errors_doc,
    clippy::return_self_not_must_use,
    clippy::match_same_arms,
    clippy::unused_self,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::float_cmp,
    clippy::doc_markdown,
    clippy::unreadable_literal,
    clippy::similar_names,
    clippy::default_trait_access,
    clippy::items_after_statements,
    clippy::unnecessary_wraps,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::format_push_string
)]

pub mod api;
pub mod drive;
pub mod gc;
pub mod heap;
pub mod host;
pub mod inspect;
pub mod task;

#[cfg(test)]
mod tests;

pub use api::{DEFAULT_OWNER, NS, NS_VERSION, register, register_with_owner};
pub use buke::abi::*;
pub use drive::{DriveOutcome, drive_gc, resume_buke};
pub use gc::{gather_all_roots, gather_roots, gc_at_yield};
pub use heap::{BukeHeap, BukeQuota, BukeStats, ClassEntry, ClassTables, DictEntry, DictKey, DictObj, HeapObj, InspectTarget, OUTPUT_CAP};
pub use host::BukeHost;
pub use inspect::{
    InspectedChild, InspectedValue, MAX_INSPECT_BYTES, MAX_INSPECT_CHILDREN, MAX_INSPECT_DEPTH, inspect_global, inspect_global_with_debug,
    inspect_local, inspect_local_with_debug, inspect_location, inspect_location_with_debug, inspect_unavailable, inspect_value,
};
pub use task::{
    ActiveTask, DEFAULT_MAX_MODULE_TASK_REGS, DEFAULT_MAX_RESUMES_PER_FRAME, DEFAULT_MAX_TASK_FRAMES, DEFAULT_MAX_TASK_REGS,
    DEFAULT_MAX_TASKS, ExecPerm, ExecutionContext, ORIGIN_SIDE_CLIENT, ORIGIN_SIDE_HYBRID, ORIGIN_SIDE_SERVER, QueuedSpawn, ReadyItem,
    Suspend, TaskLimits, TaskOrigin, TaskOwner, TaskState, WaitingFiber, Wake, compute_sleep_wake,
};

//! efevm: register-based bytecode VM (see SPEC.md).
// Strict lints for code that reads untrusted bytes (roadmap E9.1). Tests are exempt.
#![cfg_attr(
    not(test),
    deny(
        // A reachable panic, overflow or lossy cast is a bug in this crate.
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm,
        // The part of `clippy::pedantic` worth keeping. Hidden copies and allocations:
        clippy::cloned_instead_of_copied,
        clippy::implicit_clone,
        clippy::inefficient_to_string,
        clippy::large_stack_arrays,
        clippy::large_types_passed_by_value,
        clippy::needless_pass_by_value,
        // Control flow that reads as something else than it does:
        clippy::manual_let_else,
        clippy::map_unwrap_or,
        clippy::semicolon_if_nothing_returned,
        clippy::used_underscore_binding,
        clippy::maybe_infinite_iter,
        clippy::unnested_or_patterns,
        // Iteration and closures:
        clippy::explicit_iter_loop,
        clippy::flat_map_option,
        clippy::redundant_closure_for_method_calls,
        // Left out: `must_use_candidate`, `missing_errors_doc`, `doc_markdown`, `too_many_lines`
        // (style, not safety) and the `cast_*` group (`as_conversions` already forbids `as`).
    )
)]
#![forbid(unsafe_code)]

pub mod api;
pub mod backend;
pub mod binary;
pub mod builder;
pub mod error;
pub mod module;
pub mod op;
pub mod trap;
pub mod types;

pub mod imports;
pub mod instance;
mod interp;
pub mod memory;
mod num;
mod verify;

pub use api::{
    ApiError, ApiIndex, ApiType, Args, EventDesc, FieldDesc, GuestSlice, HostFn, HostRegistry, NamespaceInfo, Param, Prim, RegistryError,
    Results, StructDesc,
};
pub use binary::DecodeError;
pub use builder::{FunctionBuilder, Label, ModuleBuilder};
pub use error::{BuildError, CallError, LinkError, LoadError, SpawnError};
pub use imports::{Caller, HostFunc, HostOk, Imports};
pub use instance::{FiberId, FiberStatus, FrameView, Instance};
pub use memory::Memory;
pub use module::{
    ApiRef, BrTable, DataSegment, EventRef, Export, ExportKind, FuncLines, Function, Global, Import, Inst, Interface, LineEntry, Lines,
    MemoryType, Module, ModuleData, Names, Provide, ProvidedEvent,
};
pub use op::{Op, Shape};
pub use trap::{Exit, Trap};
pub use types::{FuncType, Limits, PAGE_SIZE, ValType};
pub use verify::VerifyError;

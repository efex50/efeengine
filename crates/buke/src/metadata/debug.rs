//! Source-local debugging metadata and lookup helpers for the debugger (P14).
//!
//! Kept in memory for `run` and `debug` sessions (never encoded into `.efvm` or `BKRM`).

use super::{ClassId, LayoutId, ValueLayout};

/// Source-local debugging metadata kept in memory for `run` and `debug`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugInfo {
    pub functions: Vec<DebugFunction>,
    pub globals: Vec<DebugGlobal>,
    /// Value layouts referenced by `DebugLocation::Struct` and `DebugType::Struct`/`OptStruct`.
    /// Kept separate from `RuntimeMeta::layouts` so raw-local programs never gain runtime metadata.
    pub layouts: Vec<ValueLayout>,
}

/// Debugging metadata for one compiled function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugFunction {
    /// Function index in the module's whole index space (imports first, then defined functions).
    pub func: u32,
    /// Source name for user functions, or the generated name (e.g. `$init`, `$frame`) for wrappers.
    pub name: String,
    /// True for compiler-generated wrappers (`$init`, `$frame`, `$repl_eval`, `@script`, `@provide`).
    pub synthetic: bool,
    /// Line-table file id owning `stmts` (0 for single-file modules, input index for REPL).
    pub file_id: u32,
    /// Number of instructions in this function body (including deferred trap blocks).
    pub code_len: u32,
    /// Disjoint lexical live-range entries for locals and parameters.
    pub locals: Vec<DebugLocal>,
    /// Executable statement starts in ascending `pc` order.
    pub stmts: Vec<DebugStmt>,
}

/// One executable statement start inside a [`DebugFunction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugStmt {
    pub pc: u32,
    pub line: u32,
    pub col: u32,
}

/// One executable statement start returned by line lookups across functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugStmtHit {
    pub func: u32,
    pub pc: u32,
    pub line: u32,
    pub col: u32,
    pub synthetic: bool,
}

/// Debugging metadata for one module global.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugGlobal {
    pub index: u32,
    pub name: String,
    pub ty: DebugType,
}

/// Lexical live range and storage location of one local variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugLocal {
    pub name: String,
    pub ty: DebugType,
    pub start_pc: u32,
    pub end_pc: u32,
    pub location: DebugLocation,
}

/// Static type tag recorded for debugger formatting of raw and boxed values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugType {
    Any,
    Null,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    List,
    Dict,
    Entity,
    Callable,
    Vec(u8),
    Struct(LayoutId),
    OptStruct(LayoutId),
    Class(ClassId),
}

/// Register, capture or global location of a [`DebugLocal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugLocation {
    Any(u16),
    Raw(u16),
    Vector { first: u16, count: u8 },
    Struct { first: u16, layout: LayoutId, flag: Option<u16> },
    Cell(u16),
    Capture { env: u16, index: u16, by_cell: bool },
    Global(u32),
}

impl DebugInfo {
    /// Returns the debug metadata for whole-index-space function `func`, if recorded.
    pub fn function(&self, func: u32) -> Option<&DebugFunction> {
        self.functions.iter().find(|f| f.func == func)
    }

    /// Returns the debug metadata for `(func, pc)` when `pc` falls inside the function body.
    pub fn function_at(&self, func: u32, pc: u32) -> Option<&DebugFunction> {
        self.function(func).filter(|f| f.contains_pc(pc))
    }

    /// Returns every executable statement start on `line` across all files, sorted by `(func, pc)`.
    pub fn stmts_for_line(&self, line: u32) -> Vec<DebugStmtHit> {
        self.collect_stmts(None, line)
    }

    /// Returns every executable statement start on `line` in `file_id`, sorted by `(func, pc)`.
    pub fn stmts_for_file_line(&self, file_id: u32, line: u32) -> Vec<DebugStmtHit> {
        self.collect_stmts(Some(file_id), line)
    }

    fn collect_stmts(&self, file_id: Option<u32>, line: u32) -> Vec<DebugStmtHit> {
        let mut hits = Vec::new();
        for f in &self.functions {
            if file_id.is_some_and(|id| f.file_id != id) {
                continue;
            }
            for s in &f.stmts {
                if s.line == line {
                    hits.push(DebugStmtHit { func: f.func, pc: s.pc, line: s.line, col: s.col, synthetic: f.synthetic });
                }
            }
        }
        hits.sort_by_key(|h| (h.func, h.pc));
        hits
    }

    /// Returns all locals visible at `(func, pc)` (half-open range `[start_pc, end_pc)`).
    pub fn locals_at(&self, func: u32, pc: u32) -> Vec<&DebugLocal> {
        self.function(func).map_or_else(Vec::new, |f| f.locals_at(pc))
    }

    /// Returns the local named `name` visible at `(func, pc)`, if any.
    pub fn local_at(&self, func: u32, pc: u32, name: &str) -> Option<&DebugLocal> {
        self.function(func).and_then(|f| f.local_at(pc, name))
    }

    /// Returns the global descriptor at `index`, if recorded.
    pub fn global(&self, index: u32) -> Option<&DebugGlobal> {
        self.globals.iter().find(|g| g.index == index)
    }

    /// Returns the global descriptor named `name`, if recorded.
    pub fn global_by_name(&self, name: &str) -> Option<&DebugGlobal> {
        self.globals.iter().find(|g| g.name == name)
    }

    /// Returns the debug value layout for `id`, if recorded.
    pub fn layout(&self, id: LayoutId) -> Option<&ValueLayout> {
        self.layouts.get(crate::num::usize_of(id.0))
    }
}

impl DebugFunction {
    /// Returns true when `pc` addresses an instruction inside this function body.
    pub fn contains_pc(&self, pc: u32) -> bool {
        pc < self.code_len
    }

    /// Returns all locals whose lexical live range covers `pc` (`start_pc <= pc < end_pc`).
    pub fn locals_at(&self, pc: u32) -> Vec<&DebugLocal> {
        self.locals.iter().filter(|l| l.start_pc <= pc && pc < l.end_pc).collect()
    }

    /// Returns the visible local named `name` at `pc`, preferring the last entry if overlapped.
    pub fn local_at(&self, pc: u32, name: &str) -> Option<&DebugLocal> {
        self.locals.iter().rev().find(|l| l.name == name && l.start_pc <= pc && pc < l.end_pc)
    }

    /// Returns all executable statement starts on `line` within this function.
    pub fn stmts_for_line(&self, line: u32) -> Vec<DebugStmt> {
        self.stmts.iter().copied().filter(|s| s.line == line).collect()
    }
}

//! Compiled per-module scheduling plan for conventional and explicit mod systems.
//!
//! This module is a leaf inside `scripting`: it depends only on `efemod` and `efevm`, so `host`,
//! `system`, `mods`, `packages` and `buke_tasks` can share [`CallTarget`] and [`SystemPlan`]
//! without introducing module cycles.

use std::collections::BTreeMap;

use efemod::{PackageError, Side, SystemDecl, SystemKind, validate_systems};
use efevm::{Module, ValType};

/// Expected EFVM signature of a frame system export: `(dt: f32) -> ()`.
pub(crate) const FRAME_PARAMS: &[ValType] = &[ValType::F32];
pub(crate) const FRAME_RESULTS: &[ValType] = &[];

/// Expected EFVM signature of an entity script entry export: `(entity: i64, dt: f32, state: i64) -> i64`.
pub(crate) const ENTRY_PARAMS: &[ValType] = &[ValType::I64, ValType::F32, ValType::I64];
pub(crate) const ENTRY_RESULTS: &[ValType] = &[ValType::I64];

/// Resolved export target cached on [`super::host::ModuleSlot`] or [`SystemPlan`] so
/// steady-state dispatch skips export scans and `FuncType` allocations.
pub(crate) enum CallTarget {
    Missing,
    Mismatch(String),
    Func(u32),
}

/// Checks export `name` of `module` against slice signatures without allocating a `FuncType`.
pub(crate) fn resolve_target(module: &Module, name: &str, params: &[ValType], results: &[ValType]) -> CallTarget {
    let Some(idx) = module.export_func(name) else { return CallTarget::Missing };
    match module.func_type(idx) {
        Some(t) if t.params.as_slice() == params && t.results.as_slice() == results => CallTarget::Func(idx),
        Some(t) => CallTarget::Mismatch(format!(
            "`{name}` is {t}, expected {}",
            efevm::FuncType::new(params.iter().copied(), results.iter().copied())
        )),
        None => CallTarget::Missing,
    }
}

/// One validated explicit frame system in manifest/declaration order.
pub(crate) struct FrameSystem {
    pub export: String,
    pub target: CallTarget,
    pub side: Side,
    /// Stable 1-based declaration index (`0` is reserved for untagged / shared `init`).
    pub system_id: u16,
}

/// One validated explicit entity script entry.
pub(crate) struct EntitySystem {
    pub func: u32,
    pub side: Side,
    /// Stable 1-based declaration index (`0` is reserved for untagged / shared `init`).
    pub system_id: u16,
}

/// Compiled scheduling plan built once per validated module instance.
pub(crate) struct SystemPlan {
    /// Original explicit declarations, kept so raw watched `.efvm` reloads retain and re-validate
    /// them against the replacement bytecode.
    pub decls: Box<[SystemDecl]>,
    /// Conventional `frame(dt: f32) -> ()` export when `"frame"` is not explicitly declared.
    pub legacy_frame: CallTarget,
    /// Explicit frame systems in declaration order.
    pub frames: Box<[FrameSystem]>,
    /// Explicit entity script entries keyed by export name.
    pub entities: BTreeMap<String, EntitySystem>,
}

impl SystemPlan {
    /// Empty plan used after unloading a module.
    pub(crate) fn empty() -> Self {
        SystemPlan { decls: Box::from([]), legacy_frame: CallTarget::Missing, frames: Box::from([]), entities: BTreeMap::new() }
    }

    /// Legacy plan for a module with no explicit system declarations (REPL and game modules).
    pub(crate) fn legacy(module: &Module) -> Self {
        SystemPlan {
            decls: Box::from([]),
            legacy_frame: resolve_target(module, "frame", FRAME_PARAMS, FRAME_RESULTS),
            frames: Box::from([]),
            entities: BTreeMap::new(),
        }
    }

    /// Validates `decls` against `module` and resolves every scheduled target once.
    pub(crate) fn build(module: &Module, decls: &[SystemDecl]) -> Result<Self, PackageError> {
        if decls.is_empty() {
            return Ok(Self::legacy(module));
        }
        validate_systems(module, decls)?;
        // Also skip conventional `frame` when `"frame"` is explicitly declared as an entity
        // system so an entity-typed `frame` never emits a bogus frame-mismatch warning.
        let has_explicit_frame = decls.iter().any(|d| d.export == "frame");
        let legacy_frame =
            if has_explicit_frame { CallTarget::Missing } else { resolve_target(module, "frame", FRAME_PARAMS, FRAME_RESULTS) };
        let mut frames = Vec::new();
        let mut entities = BTreeMap::new();
        for (i, decl) in decls.iter().enumerate() {
            let system_id = u16::try_from(i + 1).map_err(|_| PackageError::Manifest(format!("systems[{i}]: system id overflow")))?;
            match decl.kind {
                SystemKind::Frame => {
                    let target = resolve_target(module, &decl.export, FRAME_PARAMS, FRAME_RESULTS);
                    if !matches!(target, CallTarget::Func(_)) {
                        return Err(PackageError::Manifest(format!(
                            "systems[{i}].export: `{}` failed to resolve as a frame system",
                            decl.export
                        )));
                    }
                    frames.push(FrameSystem { export: decl.export.clone(), target, side: decl.side, system_id });
                }
                SystemKind::Entity => match resolve_target(module, &decl.export, ENTRY_PARAMS, ENTRY_RESULTS) {
                    CallTarget::Func(func) => {
                        entities.insert(decl.export.clone(), EntitySystem { func, side: decl.side, system_id });
                    }
                    _ => {
                        return Err(PackageError::Manifest(format!(
                            "systems[{i}].export: `{}` failed to resolve as an entity system",
                            decl.export
                        )));
                    }
                },
            }
        }
        Ok(SystemPlan { decls: decls.to_vec().into_boxed_slice(), legacy_frame, frames: frames.into_boxed_slice(), entities })
    }

    /// Re-validates and resolves this plan's original declarations against a replacement `module`.
    pub(crate) fn rebuild_for(&self, module: &Module) -> Result<Self, PackageError> {
        Self::build(module, &self.decls)
    }

    /// Returns the declared side for entity script `entry`, or [`Side::Hybrid`] when untagged.
    pub(crate) fn entity_side(&self, entry: &str) -> Side {
        if self.entities.is_empty() {
            return Side::Hybrid;
        }
        self.entities.get(entry).map_or(Side::Hybrid, |e| e.side)
    }
}

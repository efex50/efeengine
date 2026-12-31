//! Shared system-side types and validation for explicit mod system exports.
//!
//! This module is the single source of truth for [`Role`] and [`Side`], re-exported by
//! `efeengine-multiplayer` so the scripting scheduler and the multiplayer plugin share one
//! `Role` resource type without adding dependencies to `efemod` or `efeengine-core`.

use std::collections::HashMap;

use efevm::api::is_ident;
use efevm::{ExportKind, ValType};

use crate::error::PackageError;

/// Maximum number of explicit system declarations allowed in one package manifest.
pub const MAX_SYSTEMS: usize = 256;

/// Maximum length in bytes of a declared system export name.
pub const MAX_SYSTEM_EXPORT_LEN: usize = 128;

/// The runtime side of an engine instance.
///
/// Compile-time features decide which Rust systems exist; this resource decides which
/// side is authoritative and which sided systems run automatically.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Role {
    /// Authoritative server engine.
    Server,
    /// Client engine.
    Client,
}

/// Where a tagged Rust system or declared mod system runs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Side {
    /// Runs on server engines and on engines without a role.
    Server,
    /// Runs on client engines and on engines without a role.
    Client,
    /// Runs on every engine regardless of role.
    #[default]
    Hybrid,
}

impl Side {
    /// Whether a system of this side runs in an engine with this role.
    ///
    /// Without a role (standalone or non-multiplayer), every side runs.
    pub const fn runs_on(self, role: Option<Role>) -> bool {
        match (self, role) {
            (Side::Server, Some(Role::Client)) | (Side::Client, Some(Role::Server)) => false,
            (Side::Server, Some(Role::Server) | None)
            | (Side::Client, Some(Role::Client) | None)
            | (Side::Hybrid, Some(Role::Server | Role::Client) | None) => true,
        }
    }

    /// Canonical manifest spelling (`"Server"`, `"Client"`, `"Hybrid"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Side::Server => "Server",
            Side::Client => "Client",
            Side::Hybrid => "Hybrid",
        }
    }

    /// Parses the canonical manifest spelling (`"Server"`, `"Client"`, `"Hybrid"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "Server" => Some(Side::Server),
            "Client" => Some(Side::Client),
            "Hybrid" => Some(Side::Hybrid),
            _ => None,
        }
    }
}

/// The scheduling kind and EFVM ABI of a declared system export.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SystemKind {
    /// Called once per eligible frame with signature `(f32) -> ()`.
    Frame,
    /// Called once per eligible attached entity with signature `(i64, f32, i64) -> i64`.
    Entity,
}

impl SystemKind {
    /// Canonical manifest spelling (`"frame"`, `"entity"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            SystemKind::Frame => "frame",
            SystemKind::Entity => "entity",
        }
    }

    /// Parses the canonical manifest spelling (`"frame"`, `"entity"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "frame" => Some(SystemKind::Frame),
            "entity" => Some(SystemKind::Entity),
            _ => None,
        }
    }

    /// Expected EFVM parameter types for this kind.
    pub const fn params(self) -> &'static [ValType] {
        match self {
            SystemKind::Frame => &[ValType::F32],
            SystemKind::Entity => &[ValType::I64, ValType::F32, ValType::I64],
        }
    }

    /// Expected EFVM result types for this kind.
    pub const fn results(self) -> &'static [ValType] {
        match self {
            SystemKind::Frame => &[],
            SystemKind::Entity => &[ValType::I64],
        }
    }

    /// Human-readable signature text for diagnostics.
    pub const fn signature_str(self) -> &'static str {
        match self {
            SystemKind::Frame => "(f32) -> ()",
            SystemKind::Entity => "(i64, f32, i64) -> i64",
        }
    }
}

/// One explicit system export declared in a package manifest.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SystemDecl {
    /// Name of the exported function in `module.efvm`.
    pub export: String,
    /// Whether this export is a frame system or an entity script entry.
    pub kind: SystemKind,
    /// Which side runs this system automatically.
    pub side: Side,
}

fn manifest_err<T>(msg: impl Into<String>) -> Result<T, PackageError> {
    Err(PackageError::Manifest(msg.into()))
}

fn val_name(v: ValType) -> &'static str {
    match v {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
    }
}

fn format_sig(params: &[ValType], results: &[ValType]) -> String {
    let p: Vec<&str> = params.iter().copied().map(val_name).collect();
    match results {
        [] => format!("({}) -> ()", p.join(", ")),
        [one] => format!("({}) -> {}", p.join(", "), val_name(*one)),
        many => {
            let r: Vec<&str> = many.iter().copied().map(val_name).collect();
            format!("({}) -> ({})", p.join(", "), r.join(", "))
        }
    }
}

fn show_name(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= 40 {
            out.push_str("...");
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    format!("`{out}`")
}

/// Checks manifest-level rules on `systems` that do not require the decoded module.
pub(crate) fn validate_systems_decl(systems: &[SystemDecl]) -> Result<(), PackageError> {
    if systems.is_empty() {
        return Ok(());
    }
    if systems.len() > MAX_SYSTEMS {
        return manifest_err(format!("systems: {} declarations (at most {MAX_SYSTEMS})", systems.len()));
    }
    let mut seen: HashMap<&str, SystemKind> = HashMap::with_capacity(systems.len());
    for (i, decl) in systems.iter().enumerate() {
        let path = format!("systems[{i}].export");
        if decl.export.len() > MAX_SYSTEM_EXPORT_LEN {
            return manifest_err(format!(
                "{path}: {} is {} bytes (at most {MAX_SYSTEM_EXPORT_LEN})",
                show_name(&decl.export),
                decl.export.len()
            ));
        }
        if !is_ident(&decl.export) {
            return manifest_err(format!("{path}: {} is not a valid identifier", show_name(&decl.export)));
        }
        if decl.export == "init" {
            return manifest_err(format!("{path}: `init` is a reserved bootstrap name"));
        }
        if let Some(&prev_kind) = seen.get(decl.export.as_str()) {
            if prev_kind != decl.kind {
                return manifest_err(format!(
                    "{path}: `{}` cannot be declared as both `{}` and `{}`",
                    decl.export,
                    prev_kind.as_str(),
                    decl.kind.as_str()
                ));
            }
            return manifest_err(format!("{path}: `{}` is declared more than once", decl.export));
        }
        seen.insert(decl.export.as_str(), decl.kind);
    }
    Ok(())
}

/// Validates explicit system declarations against a decoded EFVM module.
///
/// Rejects count/name limit violations, reserved bootstrap names (`init`), duplicate
/// declarations, missing or non-function exports, imported functions, wrong signatures,
/// aliases to another system or to `init`/`frame`, and conflicts with section-13 provides.
/// An empty slice succeeds without inspecting `module`.
pub fn validate_systems(module: &efevm::Module, systems: &[SystemDecl]) -> Result<(), PackageError> {
    if systems.is_empty() {
        return Ok(());
    }
    validate_systems_decl(systems)?;
    let data = module.data();
    let nimports = u64::try_from(data.imports.len()).unwrap_or(u64::MAX);
    let mut exports: HashMap<&str, ExportKind> = HashMap::with_capacity(data.exports.len());
    for exp in &data.exports {
        exports.insert(exp.name.as_str(), exp.kind);
    }
    let init_func = match exports.get("init").copied() {
        Some(ExportKind::Func(f)) => Some(f),
        Some(ExportKind::Global(_)) | None => None,
    };
    let frame_func = match exports.get("frame").copied() {
        Some(ExportKind::Func(f)) => Some(f),
        Some(ExportKind::Global(_)) | None => None,
    };
    let mut provides_by_func: HashMap<u32, &str> = HashMap::new();
    if let Some(iface) = &data.interface {
        provides_by_func.reserve(iface.provides.len());
        for p in &iface.provides {
            provides_by_func.insert(p.func, p.name.as_str());
        }
    }
    let mut seen_funcs: HashMap<u32, (&str, SystemKind)> = HashMap::with_capacity(systems.len());
    for (i, decl) in systems.iter().enumerate() {
        let path = format!("systems[{i}].export");
        let name = decl.export.as_str();
        let Some(kind) = exports.get(name).copied() else {
            return manifest_err(format!("{path}: `{name}` is not exported by the module"));
        };
        let func_idx = match kind {
            ExportKind::Func(f) => f,
            ExportKind::Global(_) => {
                return manifest_err(format!("{path}: `{name}` is a global export, not a function"));
            }
        };
        if u64::from(func_idx) < nimports {
            return manifest_err(format!("{path}: `{name}` refers to imported function {func_idx}, not a local function"));
        }
        if init_func == Some(func_idx) {
            return manifest_err(format!("{path}: `{name}` aliases reserved bootstrap function `init` (function {func_idx})"));
        }
        if frame_func == Some(func_idx) && name != "frame" {
            return manifest_err(format!(
                "{path}: `{name}` aliases conventional `frame` export (function {func_idx}); declare `frame` explicitly instead"
            ));
        }
        if let Some(&(prev_name, prev_kind)) = seen_funcs.get(&func_idx) {
            if prev_kind != decl.kind {
                return manifest_err(format!(
                    "{path}: `{name}` aliases function {func_idx}, already declared as `{}` system `{prev_name}`",
                    prev_kind.as_str()
                ));
            }
            return manifest_err(format!("{path}: `{name}` aliases function {func_idx}, already declared as system `{prev_name}`"));
        }
        if let Some(&provide_name) = provides_by_func.get(&func_idx) {
            return manifest_err(format!("{path}: `{name}` conflicts with provide `{provide_name}` (both use function {func_idx})"));
        }
        let Some(ft) = data.func_type(func_idx) else {
            return manifest_err(format!("{path}: `{name}` refers to function {func_idx} with no valid type"));
        };
        let want_params = decl.kind.params();
        let want_results = decl.kind.results();
        if ft.params.as_slice() != want_params || ft.results.as_slice() != want_results {
            return manifest_err(format!(
                "{path}: `{name}` ({}) has signature {}, expected {}",
                decl.kind.as_str(),
                format_sig(&ft.params, &ft.results),
                decl.kind.signature_str()
            ));
        }
        seen_funcs.insert(func_idx, (name, decl.kind));
    }
    Ok(())
}

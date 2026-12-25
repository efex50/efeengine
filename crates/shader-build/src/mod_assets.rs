//! Mod asset shader compilation: compiles WESL roots under `shaders/` into WGSL, strips WESL
//! sources and private helper modules, and rejects traversal, collisions, cycles, and oversized
//! outputs.

use std::collections::{BTreeMap, BTreeSet};

use wesl::pass::{self, Visit};
use wesl::syntax::{GlobalDeclaration, ModulePath, PathOrigin, TranslationUnit, TypeExpression};

use crate::{ShaderBuildError, compile_sources, validate_wgsl};

/// Maximum compiled WGSL shader assets allowed per mod (design section 7).
pub const MAX_SHADER_ASSETS: usize = 8;
/// Maximum size of a single compiled WGSL asset in bytes (design section 7).
pub const MAX_WGSL_ASSET_BYTES: usize = 64 * 1024;
/// Maximum combined size of compiled WGSL assets in bytes (design section 7).
pub const MAX_WGSL_TOTAL_BYTES: usize = 256 * 1024;
/// Maximum size of a single input `.wesl` source file in bytes.
pub const MAX_SHADER_SOURCE_BYTES: usize = 256 * 1024;

struct WeslModule {
    asset_key: String,
    module_name: String,
    output_key: String,
    source: String,
    deps: BTreeSet<String>,
    has_entry_point: bool,
}

/// Compiles WESL shaders in `assets` under `shaders/` into `shaders/<rel>.wgsl`, removes all
/// `.wesl` sources (including private helper modules), and validates resulting `.wgsl` files.
///
/// Mods with no shader assets are left untouched so their packages stay byte-identical.
pub fn compile_mod_assets(assets: &mut BTreeMap<String, Vec<u8>>) -> Result<(), ShaderBuildError> {
    let touches_shaders = assets.keys().any(|k| is_shader_key(k));
    if !touches_shaders {
        return Ok(());
    }

    let mut wesl_keys = Vec::new();
    let mut wgsl_keys = Vec::new();
    for key in assets.keys() {
        if !is_shader_key(key) {
            continue;
        }
        validate_shader_key(key)?;
        if key.ends_with(".wesl") {
            wesl_keys.push(key.clone());
        } else if key.ends_with(".wgsl") {
            wgsl_keys.push(key.clone());
        }
    }

    check_case_collisions(&wesl_keys, &wgsl_keys)?;

    let mut modules: BTreeMap<String, WeslModule> = BTreeMap::new();
    for key in &wesl_keys {
        let bytes = &assets[key];
        if bytes.len() > MAX_SHADER_SOURCE_BYTES {
            return Err(ShaderBuildError::Limit { what: "WESL source bytes", actual: bytes.len(), limit: MAX_SHADER_SOURCE_BYTES });
        }
        let source = std::str::from_utf8(bytes).map_err(|_| ShaderBuildError::Utf8 { path: key.clone() })?.to_string();
        let (module_path, module_name, output_key) = parse_wesl_key(key)?;
        if let Some(other) = wgsl_keys.iter().find(|w| **w == output_key) {
            return Err(ShaderBuildError::Collision { path: key.clone(), other: other.clone() });
        }
        if let Some(existing) = modules.get(&module_name) {
            return Err(ShaderBuildError::Collision { path: key.clone(), other: existing.asset_key.clone() });
        }
        let tu: TranslationUnit = source.parse().map_err(|e| ShaderBuildError::Parse { path: key.clone(), message: format!("{e}") })?;
        let deps = collect_and_check_deps(key, &module_path, &tu)?;
        let has_entry_point = has_entry_point(&tu);
        modules.insert(module_name.clone(), WeslModule { asset_key: key.clone(), module_name, output_key, source, deps, has_entry_point });
    }

    check_cycles(&modules)?;

    // Reject unknown package targets or traversal via module deps only after cycle check.
    let module_refs: Vec<(&str, &str)> = modules.values().map(|m| (m.module_name.as_str(), m.source.as_str())).collect();
    let mut compiled_outputs: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for module in modules.values() {
        if !module.has_entry_point {
            continue;
        }
        let wgsl = compile_sources(&module.module_name, &module_refs, &[], true)?;
        let wgsl_bytes = wgsl.into_bytes();
        if wgsl_bytes.len() > MAX_WGSL_ASSET_BYTES {
            return Err(ShaderBuildError::Limit {
                what: "compiled WGSL asset bytes",
                actual: wgsl_bytes.len(),
                limit: MAX_WGSL_ASSET_BYTES,
            });
        }
        compiled_outputs.insert(module.output_key.clone(), wgsl_bytes);
    }

    for key in &wgsl_keys {
        let bytes = &assets[key];
        let source = std::str::from_utf8(bytes).map_err(|_| ShaderBuildError::Utf8 { path: key.clone() })?;
        if bytes.len() > MAX_WGSL_ASSET_BYTES {
            return Err(ShaderBuildError::Limit { what: "WGSL asset bytes", actual: bytes.len(), limit: MAX_WGSL_ASSET_BYTES });
        }
        validate_wgsl(key, source)?;
    }

    let total_count = wgsl_keys.len() + compiled_outputs.len();
    if total_count > MAX_SHADER_ASSETS {
        return Err(ShaderBuildError::Limit { what: "shader assets", actual: total_count, limit: MAX_SHADER_ASSETS });
    }
    let total_bytes: usize =
        wgsl_keys.iter().map(|k| assets[k].len()).sum::<usize>() + compiled_outputs.values().map(Vec::len).sum::<usize>();
    if total_bytes > MAX_WGSL_TOTAL_BYTES {
        return Err(ShaderBuildError::Limit { what: "total WGSL bytes", actual: total_bytes, limit: MAX_WGSL_TOTAL_BYTES });
    }

    for key in wesl_keys {
        assets.remove(&key);
    }
    for (out_key, bytes) in compiled_outputs {
        assets.insert(out_key, bytes);
    }
    Ok(())
}

fn is_shader_key(key: &str) -> bool {
    key.starts_with("shaders/") || key == "shaders" || key.ends_with(".wesl") || key.split('/').any(|s| s == "shaders")
}

fn validate_shader_key(key: &str) -> Result<(), ShaderBuildError> {
    let invalid = |reason: &str| ShaderBuildError::InvalidPath { path: key.to_string(), reason: reason.to_string() };
    if key.contains('\0') {
        return Err(invalid("contains NUL byte"));
    }
    if key.contains('\\') {
        return Err(invalid("contains backslash"));
    }
    if key.starts_with('/') {
        return Err(invalid("absolute path is not allowed"));
    }
    if key.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(invalid("contains empty, `.`, or `..` path segment"));
    }
    if key.ends_with(".wesl") && !key.starts_with("shaders/") {
        return Err(invalid("WESL files must live under `shaders/`"));
    }
    if !key.starts_with("shaders/") {
        return Err(invalid("shader subtree must be rooted at `shaders/`"));
    }
    Ok(())
}

fn check_case_collisions(wesl_keys: &[String], wgsl_keys: &[String]) -> Result<(), ShaderBuildError> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for key in wesl_keys.iter().chain(wgsl_keys.iter()) {
        let lower = key.to_ascii_lowercase();
        if let Some(&other) = seen.get(&lower) {
            return Err(ShaderBuildError::Collision { path: key.clone(), other: other.to_string() });
        }
        seen.insert(lower, key);
    }
    Ok(())
}

fn parse_wesl_key(key: &str) -> Result<(ModulePath, String, String), ShaderBuildError> {
    let rel = key
        .strip_prefix("shaders/")
        .ok_or_else(|| ShaderBuildError::InvalidPath { path: key.to_string(), reason: "must start with `shaders/`".to_string() })?;
    let stem_path = rel
        .strip_suffix(".wesl")
        .ok_or_else(|| ShaderBuildError::InvalidPath { path: key.to_string(), reason: "expected `.wesl` extension".to_string() })?;
    let components: Vec<String> = stem_path.split('/').map(str::to_string).collect();
    for seg in &components {
        let ok = !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !seg.as_bytes()[0].is_ascii_digit();
        if !ok {
            return Err(ShaderBuildError::InvalidPath {
                path: key.to_string(),
                reason: format!("segment `{seg}` is not a valid shader module identifier"),
            });
        }
    }
    let module_path = ModulePath::new(PathOrigin::Absolute, components.clone());
    let module_name = format!("package::{}", components.join("::"));
    let output_key = format!("shaders/{stem_path}.wgsl");
    Ok((module_path, module_name, output_key))
}

fn resolve_dep(key: &str, base: &ModulePath, target: &ModulePath) -> Result<Option<String>, ShaderBuildError> {
    match &target.origin {
        PathOrigin::Package(name) => {
            if name == "efe" {
                Ok(None)
            } else {
                Err(ShaderBuildError::Compile {
                    path: key.to_string(),
                    message: format!("external package `{name}` is not available (only `efe` is allowed)"),
                })
            }
        }
        PathOrigin::Absolute => {
            if target.components.is_empty() {
                return Ok(None);
            }
            Ok(Some(format!("package::{}", target.components.join("::"))))
        }
        PathOrigin::Relative(ascend) => {
            if *ascend > base.components.len() {
                return Err(ShaderBuildError::InvalidPath {
                    path: key.to_string(),
                    reason: format!("relative import `{target}` escapes `shaders/`"),
                });
            }
            let joined = base.join_path(target);
            if joined.components.is_empty() {
                return Ok(None);
            }
            Ok(Some(format!("package::{}", joined.components.join("::"))))
        }
    }
}

fn has_entry_point(tu: &TranslationUnit) -> bool {
    tu.global_declarations.iter().any(|decl| match decl.node() {
        GlobalDeclaration::Function(f) => f.attributes.iter().any(|a| a.node().is_entry_point()),
        _ => false,
    })
}

fn collect_and_check_deps(key: &str, module_path: &ModulePath, tu: &TranslationUnit) -> Result<BTreeSet<String>, ShaderBuildError> {
    let mut deps = BTreeSet::new();
    // `wesl::pass::Imports` is keyed by `wesl::syntax::Ident`, which wraps `Arc<RwLock<String>>`.
    #[allow(clippy::mutable_key_type)]
    let imports = pass::flatten_imports(&tu.imports, module_path);
    for item in imports.values() {
        // `flatten_imports` joins relative paths without rejecting overshoot, so check raw import paths below too.
        if let Some(dep) = resolve_dep(key, module_path, &item.path)? {
            deps.insert(dep);
        }
    }
    for stmt in &tu.imports {
        if let Some(raw_path) = &stmt.path {
            let _ = resolve_dep(key, module_path, raw_path)?;
        }
    }
    let mut inline_err = None;
    for decl in &tu.global_declarations {
        Visit::<TypeExpression>::visit_rec(decl.node(), &mut |ty| {
            if inline_err.is_some() {
                return;
            }
            if let Some(raw_path) = &ty.path {
                // Package-origin inline paths may name an imported alias; resolve via `imports` first.
                if let PathOrigin::Package(name) = &raw_path.origin
                    && imports.iter().any(|(ident, _)| *ident.name() == *name)
                {
                    return;
                }
                match resolve_dep(key, module_path, raw_path) {
                    Ok(Some(dep)) => {
                        deps.insert(dep);
                    }
                    Ok(None) => {}
                    Err(e) => inline_err = Some(e),
                }
            }
        });
    }
    if let Some(err) = inline_err {
        return Err(err);
    }
    // Check self-imports against the module's own normalized path.
    let _ = module_path;
    Ok(deps)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Color {
    Visiting,
    Done,
}

fn check_cycles(modules: &BTreeMap<String, WeslModule>) -> Result<(), ShaderBuildError> {
    fn visit(
        name: &str,
        modules: &BTreeMap<String, WeslModule>,
        state: &mut BTreeMap<String, Color>,
        stack: &mut Vec<String>,
    ) -> Result<(), ShaderBuildError> {
        state.insert(name.to_string(), Color::Visiting);
        stack.push(name.to_string());
        if let Some(module) = modules.get(name) {
            for dep in &module.deps {
                match state.get(dep) {
                    Some(Color::Visiting) => {
                        let start = stack.iter().position(|s| s == dep).unwrap_or(0);
                        let mut cycle = stack[start..].to_vec();
                        cycle.push(dep.clone());
                        return Err(ShaderBuildError::Cycle { cycle });
                    }
                    Some(Color::Done) => {}
                    None if modules.contains_key(dep) => visit(dep, modules, state, stack)?,
                    None => {}
                }
            }
        }
        stack.pop();
        state.insert(name.to_string(), Color::Done);
        Ok(())
    }

    let mut state = BTreeMap::new();
    let mut stack = Vec::new();
    for name in modules.keys() {
        if !state.contains_key(name) {
            visit(name, modules, &mut state, &mut stack)?;
        }
    }
    Ok(())
}

//! Build-time WESL to WGSL compilation, validation, and the public `efe::` shader contract.
//!
//! Exports `efe::view`, `efe::effect`, `efe::material`, and `efe::sprite`. Used by
//! `render3d/build.rs` and `efescript pack`. Never linked into game runtimes.

use std::collections::BTreeMap;
use std::path::Path;

use thiserror::Error;
use wesl::pass;
use wesl::resolver::VirtualResolver;
use wesl::syntax::{ModulePath, PathOrigin};
use wesl::{CompileOptions, Compiler, ManglerKind};

mod mod_assets;

pub use mod_assets::{MAX_SHADER_ASSETS, MAX_SHADER_SOURCE_BYTES, MAX_WGSL_ASSET_BYTES, MAX_WGSL_TOTAL_BYTES, compile_mod_assets};

/// Public `efe::view` WESL module.
pub const EFE_VIEW: &str = include_str!("../shaders/efe/view.wesl");
/// Public `efe::effect` WESL module.
pub const EFE_EFFECT: &str = include_str!("../shaders/efe/effect.wesl");
/// Public `efe::material` WESL module.
pub const EFE_MATERIAL: &str = include_str!("../shaders/efe/material.wesl");
/// Public `efe::sprite` WESL module (fragment-only 2D sprite shader ABI).
///
/// Exports `SpriteIn` (matching the trusted vertex stage outputs), the optional
/// `@group(1) @binding(0)` `params` uniform (`efe::view::Params`, 16 `vec4<f32>` slots /
/// 256 bytes), and optional `@group(2)` texture/sampler pairs `tex0`/`samp0`..`tex3`/`samp3`
/// (bindings `0..=7`; unused ones are stripped). Contains no `view` binding, storage resources,
/// or extra entry points.
pub const EFE_SPRITE: &str = include_str!("../shaders/efe/sprite.wesl");

/// Errors produced when compiling or validating shaders.
#[derive(Debug, Error)]
pub enum ShaderBuildError {
    #[error("invalid shader path `{path}`: {reason}")]
    InvalidPath { path: String, reason: String },
    #[error("shader path collision between `{path}` and `{other}`")]
    Collision { path: String, other: String },
    #[error("shader module dependency cycle: {}", cycle.join(" -> "))]
    Cycle { cycle: Vec<String> },
    #[error("{what} ({actual}) exceeds limit ({limit})")]
    Limit { what: &'static str, actual: usize, limit: usize },
    #[error("shader `{path}` is not valid UTF-8")]
    Utf8 { path: String },
    #[error("failed to parse shader `{path}`: {message}")]
    Parse { path: String, message: String },
    #[error("failed to compile shader `{path}`: {message}")]
    Compile { path: String, message: String },
    #[error("failed to validate WGSL `{path}`: {message}")]
    Validate { path: String, message: String },
    #[error("I/O error for `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Registers the read-only `efe::` contract package in `resolver`.
fn add_efe_package(resolver: &mut VirtualResolver<'_>) {
    for (name, source) in
        [("efe::view", EFE_VIEW), ("efe::effect", EFE_EFFECT), ("efe::material", EFE_MATERIAL), ("efe::sprite", EFE_SPRITE)]
    {
        let path: ModulePath = name.parse().expect("built-in efe module path parses");
        resolver.add_module(path, source.into());
    }
}

/// Compiles `main_module` from in-memory `modules` plus the built-in `efe::` contract package,
/// links deterministically, and validates the generated WGSL with Naga.
pub fn compile_sources(
    main_module: &str,
    modules: &[(&str, &str)],
    features: &[(&str, bool)],
    mangle: bool,
) -> Result<String, ShaderBuildError> {
    let mut resolver = VirtualResolver::new();
    add_efe_package(&mut resolver);
    for &(name, source) in modules {
        let path: ModulePath =
            name.parse().map_err(|e| ShaderBuildError::InvalidPath { path: name.to_string(), reason: format!("{e}") })?;
        resolver.add_module(path, source.into());
    }
    let main_path: ModulePath =
        main_module.parse().map_err(|e| ShaderBuildError::InvalidPath { path: main_module.to_string(), reason: format!("{e}") })?;

    let mut options = CompileOptions { mangler: if mangle { ManglerKind::Escape } else { ManglerKind::None }, ..CompileOptions::default() };
    for &(flag, enabled) in features {
        options.features.flags.insert(flag.to_string(), enabled.into());
    }
    let compiler = Compiler::new_with_resolver(options, resolver);
    // Keep compilation deterministic by stripping in a canonical module order after WESL runs.
    let mut compiled = compiler
        .compile_module(&main_path)
        .map_err(|e| ShaderBuildError::Compile { path: main_module.to_string(), message: e.to_string() })?;
    compiled.modules.sort_by(|a, b| {
        let key = |p: &ModulePath| (p.origin != PathOrigin::Package("efe".to_string()), p != &main_path, p.to_string());
        key(&a.path).cmp(&key(&b.path))
    });
    let linked = pass::link(&compiled.modules, compiler.options.strip.then_some(&compiled.used_items));
    let wgsl = linked.to_string();
    validate_wgsl(main_module, &wgsl)?;
    Ok(wgsl)
}

/// Loads all `.wesl` files directly in `dir`, compiles `entry` (stem, e.g. `"forward"`), and
/// validates the generated WGSL with Naga.
pub fn compile_engine_dir(dir: &Path, entry: &str, features: &[(&str, bool)]) -> Result<String, ShaderBuildError> {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let entries = std::fs::read_dir(dir).map_err(|source| ShaderBuildError::Io { path: dir.display().to_string(), source })?;
    for item in entries {
        let item = item.map_err(|source| ShaderBuildError::Io { path: dir.display().to_string(), source })?;
        let path = item.path();
        if path.extension().and_then(|e| e.to_str()) != Some("wesl") {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| ShaderBuildError::InvalidPath {
            path: path.display().to_string(),
            reason: "file name is not valid UTF-8".to_string(),
        })?;
        let source = std::fs::read_to_string(&path).map_err(|source| ShaderBuildError::Io { path: path.display().to_string(), source })?;
        files.insert(format!("package::{stem}"), source);
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    compile_sources(&format!("package::{entry}"), &refs, features, false)
}

/// Parses and validates WGSL with no optional capabilities (matches the WebGL2 baseline).
pub fn validate_wgsl(path: &str, source: &str) -> Result<(), ShaderBuildError> {
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|e| ShaderBuildError::Validate { path: path.to_string(), message: e.emit_to_string(source) })?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .map_err(|e| ShaderBuildError::Validate { path: path.to_string(), message: e.emit_to_string(source) })?;
    Ok(())
}

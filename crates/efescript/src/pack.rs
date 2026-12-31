//! `efescript pack`: a mod folder (`mod.toml`, sources, assets) to a `.efmod` package
//! (`MOD_PACKAGE.md` section 4, e8-design.md sections 8 and 10).
//!
//! The functions here are the library side of the `pack`, `inspect` and `api-export`
//! commands, so tests and build tools can pack without spawning the binary.

use std::fmt::Write as _;
use std::path::Path;

use efa::asm::FsSource;
use efa::mod_folder::{build_mod, list_assets, BuildLimits};
use efemod::native::{LibraryLocation, NativeManifest, NativePackage};
use efemod::{Manifest, Package, ReadLimits};
pub use efevm::api::ApiIndex;

pub use efa::mod_folder::{
    mod_index, read_mod_toml, to_fallback, BuildToml, BuiltNative, ModToml, NativeLibraryToml, NativeToml, ProvideEventToml, ProvideToml,
};

/// The result of [`pack_dir`].
#[derive(Debug)]
pub struct Packed {
    pub manifest: Manifest,
    pub module: efevm::Module,
    /// The `.efmod` file.
    pub bytes: Vec<u8>,
    /// `<id>-<version>.efmod`.
    pub file_name: String,
    /// The mod's own API index fragment (`<id>.efapi`): its namespace, provides, events, structs
    /// and `[[meta.component]]` components, built from the declaration (see [`efemod::api_fragment`]).
    pub api: ApiIndex,
}

/// Packs the mod folder `dir`: reads `dir/mod.toml`, assembles (`.efa`), translates (`.wasm`)
/// or compiles (`.buke`, emitting `module.roots` as a `BKRM` v2 envelope with the blake3 module
/// digest) `[build] entry` against the
/// merge of `extra_apis` and the `[build] api` files, checks the manifest against the module,
/// collects the assets and writes the canonical package.
pub fn pack_dir(dir: &Path, extra_apis: &[&ApiIndex]) -> Result<Packed, String> {
    let toml_path = dir.join("mod.toml");
    let text = crate::read::text(&toml_path).map_err(|e| format!("{}: {e}", toml_path.display()))?;
    let mt = read_mod_toml(&text)?;
    // Before `build_mod` resolves `[native]` into `manifest.native`, `permissions.native` is
    // paired with `mt.native` instead of `manifest.native` (still `None`).
    let mut check_manifest = mt.manifest.clone();
    if mt.native.is_some() {
        check_manifest.permissions.native = false;
    }
    check_manifest.validate().map_err(|e| format!("mod.toml: {e}"))?;

    // Inputs: the given indices, then [build] api (relative to mod.toml).
    let mut owned: Vec<ApiIndex> = Vec::new();
    for a in &mt.build.api {
        efa::mod_folder::inside(a, "api")?;
        owned.push(read_api_input(&dir.join(a))?);
    }
    let mut refs: Vec<&ApiIndex> = extra_apis.to_vec();
    refs.extend(owned.iter());
    let merged = if refs.is_empty() { None } else { Some(ApiIndex::merge(&refs).map_err(|e| e.to_string())?) };

    let assets = list_assets(dir)?;
    let src = FsSource::with_prefix(dir, "");
    let limits = if mt.native.is_some() {
        BuildLimits { max_total_bytes: ReadLimits::HARD.total_size, ..BuildLimits::default() }
    } else {
        BuildLimits::default()
    };
    let mut built = build_mod(&src, merged.as_ref(), &assets, &limits)?;
    efeengine_shader_build::compile_mod_assets(&mut built.assets).map_err(|e| e.to_string())?;

    let module_bytes = built.module.encode();
    let native_payload = built.native.as_ref().map(|n| (n.descriptor_bytes.as_slice(), &n.embedded));
    let bytes = Package::write_with_native(&built.manifest, &module_bytes, built.roots.as_deref(), &built.assets, native_payload)
        .map_err(|e| e.to_string())?;
    let file_name = format!("{}-{}.efmod", built.manifest.id, built.manifest.version);
    let api = efemod::api_fragment(&built.manifest, &built.module)
        .map_err(|e| format!("mod `{}`: component `{}`: {}", built.manifest.id, e.component, e.reason))?;
    Ok(Packed { manifest: built.manifest, module: built.module, bytes, file_name, api })
}

/// Appends the formatted `native:` section for `efescript inspect` on a format 3 package.
pub fn write_native_inspect(o: &mut String, manifest: &NativeManifest, native: &NativePackage, sanitize: impl Fn(&str) -> String) {
    let _ = writeln!(o, "\nnative:");
    let _ = writeln!(o, "  abi: {}", manifest.abi);
    let _ = writeln!(o, "  required: {}", manifest.required);
    let _ = writeln!(o, "  has_fallback: {}", manifest.has_fallback);
    let _ = writeln!(o, "  descriptor_hash: blake3:{}", sanitize(&manifest.descriptor_hash));
    if !native.descriptor.layouts.is_empty() {
        let _ = writeln!(o, "  layouts:");
        for lay in &native.descriptor.layouts {
            let _ = writeln!(
                o,
                "    {} (size {}, align {}, layout:{})",
                sanitize(&lay.name),
                lay.size,
                lay.align,
                efe_native_abi::format_hex_u64(lay.layout_hash)
            );
        }
    }
    let _ = writeln!(o, "  platforms:");
    for p in &manifest.platforms {
        let (kind, loc) = match &p.library {
            LibraryLocation::Embedded { path } => ("embedded", path.as_str()),
            LibraryLocation::External { file } => ("external", file.as_str()),
        };
        let _ = writeln!(
            o,
            "    {}  {kind}  {}  {} bytes  {}:{}",
            sanitize(&p.target),
            sanitize(loc),
            p.size,
            p.hash_algorithm.as_str(),
            sanitize(&p.hash)
        );
        if let Some(dp) = native.platform(&p.target) {
            let _ = writeln!(o, "      exports:");
            for exp in &dp.exports {
                let sig = native.descriptor.functions.iter().find(|f| f.id == exp.id).map_or_else(String::new, |f| {
                    let params: Vec<String> =
                        f.params.iter().map(|pa| format!("{}: {}", sanitize(&pa.name), sanitize(&pa.ty.to_string()))).collect();
                    let ret = match f.results.as_slice() {
                        [] => String::new(),
                        [one] => format!(" -> {}", sanitize(&one.ty.to_string())),
                        many => {
                            let rs: Vec<String> = many.iter().map(|r| sanitize(&r.ty.to_string())).collect();
                            format!(" -> ({})", rs.join(", "))
                        }
                    };
                    format!("({}){ret}", params.join(", "))
                });
                let _ = writeln!(
                    o,
                    "        [{}] {}{sig}  sig:{}",
                    exp.id,
                    sanitize(&exp.name),
                    efe_native_abi::format_hex_u64(exp.signature_hash)
                );
            }
        }
    }
}

/// Reads an API input: `.efapi` (JSON index) or `.efmod` (the package's API fragment: its own
/// index plus its `[[meta.component]]` components, see [`efemod::api_fragment`]). Other
/// extensions are told apart by content (the 7z signature, or JSON).
pub fn read_api_input(path: &Path) -> Result<ApiIndex, String> {
    let bytes = crate::read::bytes(path, crate::read::MAX_BINARY).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_pkg = match ext {
        "efmod" => true,
        "efapi" => false,
        _ if bytes.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]) => true,
        _ if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') => false,
        _ => return Err(format!("{}: not an .efapi or .efmod file", path.display())),
    };
    if is_pkg {
        let pkg = Package::read(&bytes, &ReadLimits::default()).map_err(|e| format!("{}: {e}", path.display()))?;
        efemod::api_fragment(&pkg.manifest, &pkg.module)
            .map_err(|e| format!("{}: component `{}`: {}", path.display(), e.component, e.reason))
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|_| format!("{}: not valid UTF-8", path.display()))?;
        ApiIndex::from_json(text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

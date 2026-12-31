//! Parsing `[native]` in `mod.toml`, validating native descriptors and library bytes against a
//! [`FileSource`], and generating verified trapping EFVM provider stubs when no fallback is given.
//!
//! Nothing here loads or executes a dynamic library. External libraries are never embedded inside
//! the resulting `.efmod`; when present in the mod folder (or named via `[[native.library]]`),
//! their size and content hash are verified before packing.

use std::collections::{BTreeMap, HashSet};

use efemod::native::efe_native_abi;
use efemod::native::{
    blake3_hex, validate_embedded_library_path, validate_library_filename, validate_native_descriptor, validate_native_manifest,
    verify_external_library, HashAlgorithm, LibraryLocation, NativeDescriptor, NativeManifest, NativePlatform, ABI_VERSION,
    MAX_NATIVE_DESCRIPTOR_BYTES, MAX_NATIVE_LIB_BYTES, NATIVE_DESCRIPTOR_ENTRY,
};
use efemod::ReadLimits;
use efevm::api::{ApiType as VmApiType, FieldDesc as VmFieldDesc, Param as VmParam, Prim as VmPrim, StructDesc};
use efevm::{FunctionBuilder, Interface, Module, ModuleBuilder, Provide};

use super::toml_parse::{get_bool, get_int, get_str, no_unknown, to_u32};
use super::{inside_label, BuildLimits};
use crate::asm::FileSource;

/// Optional per-platform source path override (`[[native.library]]`) in `mod.toml`.
///
/// The declarative symbol table (`*.efnative.json`) remains the single source of truth for
/// `mode` (`embedded`/`external`), package path or plain filename, hash algorithm, and hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeLibraryToml {
    /// Target triple matching an entry in the descriptor.
    pub target: String,
    /// Relative path inside the mod folder where the library bytes are read for verification or embedding.
    pub file: String,
}

/// The `[native]` table of `mod.toml` (produces format version 3 packages).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeToml {
    /// Relative path inside the mod folder to the `*.efnative.json` descriptor sidecar.
    pub descriptor: String,
    /// Optional ABI assertion (defaults to the descriptor's ABI; must be `1`).
    pub abi: Option<u32>,
    /// Whether the native library is required (`true`) or optional (`false`).
    pub required: bool,
    /// Optional fallback source file (`.wasm`, `.efa`, or `.buke`) compiled into `module.efvm`.
    pub fallback: Option<String>,
    /// Optional per-platform library source overrides inside the mod folder.
    pub libraries: Vec<NativeLibraryToml>,
}

impl NativeToml {
    /// Looks up a source override path by target triple (ignoring ASCII case).
    fn override_for(&self, target: &str) -> Option<&str> {
        self.libraries.iter().find(|l| l.target.eq_ignore_ascii_case(target)).map(|l| l.file.as_str())
    }
}

/// Validated native payload produced by [`super::build_mod`] for a format 3 mod folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltNative {
    /// Exact bytes of `native/descriptor.json`.
    pub descriptor_bytes: Vec<u8>,
    /// Embedded libraries keyed by canonical archive path (`native/<target>/<file>`).
    /// External libraries are never placed here.
    pub embedded: BTreeMap<String, Vec<u8>>,
}

/// Parses the optional `[native]` table from a `mod.toml` root table.
pub(super) fn parse_native(root: &toml::Table) -> Result<Option<NativeToml>, String> {
    let Some(val) = root.get("native") else {
        return Ok(None);
    };
    let toml::Value::Table(t) = val else {
        return Err("mod.toml: `native` must be a table".to_string());
    };
    no_unknown(t, &["descriptor", "abi", "required", "fallback", "library"], "native")?;
    let descriptor = get_str(t, "descriptor", "native")?.ok_or_else(|| "mod.toml: [native] needs `descriptor`".to_string())?;
    if descriptor.is_empty() {
        return Err("mod.toml: [native] `descriptor` cannot be empty".to_string());
    }
    let abi = match get_int(t, "abi", "native")? {
        Some(n) => Some(to_u32(n, "abi", "native")?),
        None => None,
    };
    let required = get_bool(t, "required", "native")?.unwrap_or(false);
    let fallback = match get_str(t, "fallback", "native")? {
        Some(s) if s.is_empty() => return Err("mod.toml: [native] `fallback` cannot be empty".to_string()),
        other => other,
    };
    let mut libraries = Vec::new();
    if let Some(lib_val) = t.get("library") {
        let toml::Value::Array(arr) = lib_val else {
            return Err("mod.toml: `library` in [native] must be an array of tables (`[[native.library]]`)".to_string());
        };
        let mut seen = HashSet::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let table_name = format!("native.library[{i}]");
            let toml::Value::Table(lt) = item else {
                return Err(format!("mod.toml: [[{table_name}]] must be a table"));
            };
            no_unknown(lt, &["target", "file"], &table_name)?;
            let target = get_str(lt, "target", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `target`"))?;
            if target.is_empty() {
                return Err(format!("mod.toml: [{table_name}] `target` cannot be empty"));
            }
            if !seen.insert(target.to_ascii_lowercase()) {
                return Err(format!("mod.toml: [{table_name}] duplicate target `{target}`"));
            }
            let file = get_str(lt, "file", &table_name)?.ok_or_else(|| format!("mod.toml: [{table_name}] needs `file`"))?;
            if file.is_empty() {
                return Err(format!("mod.toml: [{table_name}] `file` cannot be empty"));
            }
            libraries.push(NativeLibraryToml { target, file });
        }
    }
    Ok(Some(NativeToml { descriptor, abi, required, fallback, libraries }))
}

/// Checks that all `[native]` paths stay inside the mod folder and that `abi` (when set) is valid.
pub(super) fn validate_paths(native: &NativeToml) -> Result<(), String> {
    if let Some(abi) = native.abi {
        if abi != ABI_VERSION {
            return Err(format!("mod.toml: [native] abi {abi} is not supported (expected {ABI_VERSION})"));
        }
    }
    inside_label(&native.descriptor, "native", "descriptor")?;
    if let Some(fb) = &native.fallback {
        inside_label(fb, "native", "fallback")?;
    }
    for (i, lib) in native.libraries.iter().enumerate() {
        inside_label(&lib.file, &format!("native.library[{i}]"), "file")?;
    }
    Ok(())
}

/// Loads and validates `native.descriptor` and its referenced libraries through `src`, attaches
/// `manifest.native`, and returns the parsed descriptor alongside embedded library bytes.
pub(super) fn resolve_native(
    manifest: &mut efemod::Manifest,
    native_toml: &NativeToml,
    src: &dyn FileSource,
    limits: &BuildLimits,
) -> Result<(NativeDescriptor, BuiltNative), String> {
    validate_paths(native_toml)?;
    let desc_path = inside_label(&native_toml.descriptor, "native", "descriptor")?.join("/");
    let descriptor_bytes = src.read_bytes(&desc_path).map_err(|e| format!("{desc_path}: {e}"))?;
    let desc_len = crate::num::u64_of(descriptor_bytes.len());
    if desc_len > MAX_NATIVE_DESCRIPTOR_BYTES {
        return Err(format!("{desc_path}: {desc_len} bytes exceeds limit {MAX_NATIVE_DESCRIPTOR_BYTES}"));
    }
    if desc_len > limits.max_total_bytes {
        return Err(format!("{desc_path}: {desc_len} bytes exceeds build limit {}", limits.max_total_bytes));
    }
    let text = std::str::from_utf8(&descriptor_bytes).map_err(|_| format!("{desc_path}: not valid UTF-8"))?;
    let desc = NativeDescriptor::from_json(text).map_err(|e| format!("{desc_path}: {e}"))?;

    let expected_abi = native_toml.abi.unwrap_or(ABI_VERSION);
    if desc.abi != expected_abi {
        return Err(format!("{desc_path}: abi mismatch: descriptor has {}, mod.toml expects {expected_abi}", desc.abi));
    }
    if desc.id != manifest.id {
        return Err(format!("{desc_path}: id mismatch: descriptor has `{}`, mod.toml has `{}`", desc.id, manifest.id));
    }
    let mod_ver = manifest.version.to_string();
    if desc.version != mod_ver {
        return Err(format!("{desc_path}: version mismatch: descriptor has `{}`, mod.toml has `{mod_ver}`", desc.version));
    }
    if desc.platforms.is_empty() {
        return Err(format!("{desc_path}: requires at least one platform entry"));
    }
    for lib in &native_toml.libraries {
        if !desc.platforms.iter().any(|p| p.target.eq_ignore_ascii_case(&lib.target)) {
            return Err(format!("mod.toml: [[native.library]] target `{}` is not listed in `{desc_path}`", lib.target));
        }
    }

    let listed: Option<HashSet<String>> = src.list().map(|items| items.into_iter().collect());
    let mut sorted_platforms: Vec<&_> = desc.platforms.iter().collect();
    sorted_platforms.sort_by(|a, b| a.target.cmp(&b.target));

    let mut platforms = Vec::with_capacity(sorted_platforms.len());
    let mut embedded = BTreeMap::new();
    let mut embedded_total = 0u64;

    for dp in sorted_platforms {
        let override_path = match native_toml.override_for(&dp.target) {
            Some(p) => Some(inside_label(p, "native.library", "file")?.join("/")),
            None => None,
        };
        let size = match &dp.library {
            LibraryLocation::Embedded { path } => {
                validate_embedded_library_path(&dp.target, path)?;
                let read_path = override_path.as_deref().unwrap_or(path.as_str());
                let bytes = src.read_bytes(read_path).map_err(|e| format!("platform `{}` library `{read_path}`: {e}", dp.target))?;
                let found_size = verify_raw_library(read_path, dp.hash_algorithm, &dp.hash, dp.size, &bytes)?;
                embedded_total = embedded_total.saturating_add(found_size);
                if embedded_total > ReadLimits::HARD.total_size {
                    return Err(format!("embedded native libraries exceed {} bytes", ReadLimits::HARD.total_size));
                }
                embedded.insert(path.clone(), bytes);
                found_size
            }
            LibraryLocation::External { file } => {
                validate_library_filename(file)?;
                let read_path = match override_path.as_deref() {
                    Some(p) => Some(p),
                    None if listed.as_ref().is_some_and(|s| s.contains(file.as_str())) => Some(file.as_str()),
                    None => None,
                };
                if let Some(p) = read_path {
                    let bytes = src.read_bytes(p).map_err(|e| format!("platform `{}` external library `{p}`: {e}", dp.target))?;
                    let found_size = verify_raw_library(file, dp.hash_algorithm, &dp.hash, dp.size, &bytes)?;
                    let entry = NativePlatform {
                        target: dp.target.clone(),
                        library: dp.library.clone(),
                        hash_algorithm: dp.hash_algorithm,
                        hash: dp.hash.clone(),
                        size: found_size,
                    };
                    verify_external_library(&entry, &bytes).map_err(|e| e.to_string())?;
                    found_size
                } else if let Some(s) = dp.size {
                    if s == 0 || s > MAX_NATIVE_LIB_BYTES {
                        return Err(format!(
                            "platform `{}` external library `{file}`: size {s} must be in 1..={MAX_NATIVE_LIB_BYTES}",
                            dp.target
                        ));
                    }
                    s
                } else {
                    return Err(format!(
                        "platform `{}` external library `{file}`: descriptor omits `size` and the file is not present in the mod folder (provide `size` in `{desc_path}` or add `[[native.library]]`)",
                        dp.target
                    ));
                }
            }
        };
        platforms.push(NativePlatform {
            target: dp.target.clone(),
            library: dp.library.clone(),
            hash_algorithm: dp.hash_algorithm,
            hash: dp.hash.clone(),
            size,
        });
    }

    let descriptor_hash = blake3_hex(&descriptor_bytes);
    let native_manifest = NativeManifest {
        abi: desc.abi,
        required: native_toml.required,
        has_fallback: native_toml.fallback.is_some(),
        descriptor_hash,
        platforms,
    };
    validate_native_manifest(&native_manifest).map_err(|e| format!("{desc_path}: {e}"))?;
    let validated =
        validate_native_descriptor(&manifest.id, &mod_ver, &native_manifest, &descriptor_bytes, &embedded).map_err(|e| e.to_string())?;
    manifest.native = Some(native_manifest);
    Ok((validated, BuiltNative { descriptor_bytes, embedded }))
}

fn verify_raw_library(
    label: &str,
    algorithm: HashAlgorithm,
    expected_hash: &str,
    expected_size: Option<u64>,
    bytes: &[u8],
) -> Result<u64, String> {
    let found_size = crate::num::u64_of(bytes.len());
    if found_size == 0 || found_size > MAX_NATIVE_LIB_BYTES {
        return Err(format!("native library `{label}` size {found_size} bytes is not in 1..={MAX_NATIVE_LIB_BYTES}"));
    }
    let found_hash = match algorithm {
        HashAlgorithm::Blake3 => blake3_hex(bytes),
    };
    if found_hash != expected_hash {
        return Err(format!(
            "native library `{label}` hash mismatch ({}): expected {expected_hash}, found {found_hash}",
            algorithm.as_str()
        ));
    }
    if let Some(want) = expected_size {
        if want != found_size {
            return Err(format!("native library `{label}` size mismatch: descriptor has {want} bytes, found {found_size} bytes"));
        }
    }
    Ok(found_size)
}

fn to_vm_prim(p: efe_native_abi::types::Prim) -> VmPrim {
    match p {
        efe_native_abi::types::Prim::U8 => VmPrim::U8,
        efe_native_abi::types::Prim::I8 => VmPrim::I8,
        efe_native_abi::types::Prim::U16 => VmPrim::U16,
        efe_native_abi::types::Prim::I16 => VmPrim::I16,
        efe_native_abi::types::Prim::U32 => VmPrim::U32,
        efe_native_abi::types::Prim::I32 => VmPrim::I32,
        efe_native_abi::types::Prim::U64 => VmPrim::U64,
        efe_native_abi::types::Prim::I64 => VmPrim::I64,
        efe_native_abi::types::Prim::F32 => VmPrim::F32,
        efe_native_abi::types::Prim::F64 => VmPrim::F64,
        efe_native_abi::types::Prim::Bool => VmPrim::Bool,
        efe_native_abi::types::Prim::Entity => VmPrim::Entity,
    }
}

fn to_vm_api_type(ty: &efe_native_abi::types::ApiType) -> VmApiType {
    match ty {
        efe_native_abi::types::ApiType::I32 => VmApiType::I32,
        efe_native_abi::types::ApiType::I64 => VmApiType::I64,
        efe_native_abi::types::ApiType::F32 => VmApiType::F32,
        efe_native_abi::types::ApiType::F64 => VmApiType::F64,
        efe_native_abi::types::ApiType::Bool => VmApiType::Bool,
        efe_native_abi::types::ApiType::Entity => VmApiType::Entity,
        efe_native_abi::types::ApiType::Str => VmApiType::Str,
        efe_native_abi::types::ApiType::Bytes => VmApiType::Bytes,
        efe_native_abi::types::ApiType::Struct(name) => VmApiType::Struct(name.clone()),
    }
}

/// Generates a verified EFVM provider stub module matching `desc`'s exact structs and exported
/// function signatures, where every stub body traps deterministically with `Unreachable`.
pub fn generate_stub(desc: &NativeDescriptor) -> Result<Module, String> {
    let mut mb = ModuleBuilder::new();
    let structs: Vec<StructDesc> = desc
        .layouts
        .iter()
        .map(|lay| StructDesc {
            name: lay.name.clone(),
            size: lay.size,
            align: lay.align,
            fields: lay.fields.iter().map(|f| VmFieldDesc::new(f.name.clone(), f.offset, to_vm_prim(f.ty), f.count)).collect(),
            doc: String::new(),
            owner: String::new(),
            component: None,
            readonly: false,
        })
        .collect();
    let mut provides = Vec::with_capacity(desc.functions.len());
    for func in &desc.functions {
        let params: Vec<VmParam> = func.params.iter().map(|p| VmParam::new(p.name.clone(), to_vm_api_type(&p.ty))).collect();
        let results: Vec<VmParam> = func.results.iter().map(|r| VmParam::new(r.name.clone(), to_vm_api_type(&r.ty))).collect();
        let dummy = Provide { name: func.name.clone(), func: 0, doc: func.doc.clone(), params, results };
        let sig = dummy.func_type();
        let nparams =
            u16::try_from(sig.params.len()).map_err(|_| format!("{NATIVE_DESCRIPTOR_ENTRY}: `{}` has too many parameters", func.name))?;
        let mut fb = FunctionBuilder::new(nparams);
        fb.unreachable();
        let idx = mb.add_func(sig, fb);
        mb.export_func(&format!("efe_provide_{}", func.name), idx);
        provides.push(Provide { func: idx, ..dummy });
    }
    let iface = Interface { structs, provides, events: Vec::new(), scratch: None };
    let needs_scratch = iface.needs_scratch();
    let mut scratch = None;
    if needs_scratch {
        let mut needed: u32 = 64;
        for s in &iface.structs {
            needed = needed.max(s.size);
        }
        let aligned = needed.saturating_add(7) & !7;
        let clamped = aligned.min(64 * 1024);
        mb.memory(1, Some(1));
        scratch = Some((0, clamped));
    }
    mb.interface(Interface { scratch, ..iface });
    mb.finish().map_err(|e| format!("{NATIVE_DESCRIPTOR_ENTRY}: failed to build EFVM stub: {e}"))
}

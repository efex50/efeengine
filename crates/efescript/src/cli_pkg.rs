//! CLI subcommands for API indices, binding export, packing and package inspection.

use efescript::escape::{inline, listed};
use efescript::host_std::{std_registry, StdOptions};
use efescript::prelude::StdHost;
use efevm::api::ApiIndex;

use crate::cli_args::{read_index, read_indices, v2_args, v2_fail, write_stdout, Allow};

/// The text `efescript api` prints.
fn api_text(ix: &ApiIndex) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    let game = if ix.game.is_empty() { "(unnamed)" } else { ix.game.as_str() };
    let game = inline(game);
    let _ = writeln!(o, "API index of {game}, hash fnv1a64:{:016x}", ix.hash());
    let _ = writeln!(o, "\nnamespaces:");
    for n in &ix.namespaces {
        let _ = writeln!(o, "  {} v{} (owner {})", inline(&n.name), n.version, inline(&n.owner));
        if !n.doc.is_empty() {
            let _ = writeln!(o, "      {}", listed(&n.doc));
        }
    }
    let _ = writeln!(o, "\ntypes:");
    for t in &ix.types {
        let comp = t.component.map(|c| format!(", component id {c}")).unwrap_or_default();
        let _ = writeln!(o, "  {} (size {}, align {}{comp}, owner {})", inline(&t.name), t.size, t.align, inline(&t.owner));
        if !t.doc.is_empty() {
            let _ = writeln!(o, "      {}", listed(&t.doc));
        }
        for f in &t.fields {
            let count = if f.count > 1 { format!(" x{}", f.count) } else { String::new() };
            let doc = if f.doc.is_empty() { String::new() } else { format!("  {}", listed(&f.doc)) };
            let _ = writeln!(o, "      +{:<3} {}: {}{count}{doc}", f.offset, inline(&f.name), f.ty);
        }
    }
    let _ = writeln!(o, "\nfunctions:");
    for f in &ix.functions {
        let _ = writeln!(o, "  {}", inline(&format!("{}{}", f.qualified(), f.signature_text())));
        let _ = writeln!(o, "      {}", listed(&f.doc));
    }
    o
}

pub(super) fn v2_api(args: &[String]) -> ! {
    let a = v2_args(args, Allow::default());
    let Some(file) = a.file else { v2_fail("error: api needs a .efapi file") };
    let ix = read_index(&file);
    write_stdout(api_text(&ix).as_bytes());
    std::process::exit(0);
}

#[derive(Clone, Copy)]
enum BindingKind {
    WasmRust,
    WasmC,
    NativeRust,
    NativeC,
}

/// `api-export --rust|--c|--native-rust|--native-c INPUT... [-o FILE]`.
fn v2_api_export_bindings(args: &[String], kind: BindingKind) -> ! {
    let rest: Vec<String> =
        args.iter().filter(|a| !matches!(a.as_str(), "--rust" | "--c" | "--native-rust" | "--native-c")).cloned().collect();
    let a = v2_args(&rest, Allow { out: true, many: true, ..Allow::default() });
    let inputs: Vec<String> = a.file.into_iter().chain(a.more).collect();
    let Some(index) = read_indices(&inputs) else {
        v2_fail("error: api-export --rust/--c/--native-rust/--native-c needs at least one .efapi or .efmod input")
    };
    let text = match kind {
        BindingKind::WasmRust => efescript::rustgen::generate(&index).map_err(|e| e.to_string()),
        BindingKind::WasmC => efescript::cgen::generate(&index).map_err(|e| e.to_string()),
        BindingKind::NativeRust => efescript::native_rustgen::generate(&index).map_err(|e| e.to_string()),
        BindingKind::NativeC => efescript::native_cgen::generate(&index).map_err(|e| e.to_string()),
    };
    let text = text.unwrap_or_else(|e| v2_fail(format!("error: {e}")));
    match a.out {
        Some(o) => std::fs::write(&o, text).unwrap_or_else(|e| v2_fail(format!("error: {o}: {e}"))),
        None => write_stdout(text.as_bytes()),
    }
    std::process::exit(0);
}

pub(super) fn v2_api_export(args: &[String]) -> ! {
    if args.iter().any(|a| a == "--rust") {
        v2_api_export_bindings(args, BindingKind::WasmRust);
    }
    if args.iter().any(|a| a == "--c") {
        v2_api_export_bindings(args, BindingKind::WasmC);
    }
    if args.iter().any(|a| a == "--native-rust") {
        v2_api_export_bindings(args, BindingKind::NativeRust);
    }
    if args.iter().any(|a| a == "--native-c") {
        v2_api_export_bindings(args, BindingKind::NativeC);
    }
    let a = v2_args(args, Allow { out: true, id: true, ..Allow::default() });
    let json = if let Some(f) = &a.file {
        mod_api_json(f, a.id.as_deref())
    } else {
        if a.id.is_some() {
            v2_fail("error: --id needs a .efmod or .efvm file");
        }
        std_registry::<StdHost>(&StdOptions::default()).index().to_json()
    };
    match a.out {
        Some(o) => std::fs::write(&o, json).unwrap_or_else(|e| v2_fail(format!("error: {o}: {e}"))),
        None => write_stdout(json.as_bytes()),
    }
    std::process::exit(0);
}

/// The `.efapi` text of a `.efmod` (its own index) or a bare `.efvm` (needs `--id`).
fn mod_api_json(file: &str, id: Option<&str>) -> String {
    use efescript::pack;
    let bytes = efescript::read::bytes(file, efescript::read::MAX_BINARY).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}")));
    if bytes.starts_with(b"7z") {
        if id.is_some() {
            v2_fail("error: --id is only for a bare module (a package has its own id)");
        }
        return pack::read_api_input(std::path::Path::new(file)).unwrap_or_else(|e| v2_fail(format!("error: {e}"))).to_json();
    }
    let module = efevm::Module::decode(&bytes).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}")));
    let Some(id) = id else { v2_fail("error: a bare module needs --id ID (the namespace it provides under)") };
    let doc = format!("Functions provided by the mod `{id}`.");
    pack::mod_index(&module, id, 1, &doc).to_json()
}

pub(super) fn v2_pack(args: &[String]) -> ! {
    let a = v2_args(args, Allow { out: true, api: true, ..Allow::default() });
    let Some(dir) = a.file else { v2_fail("error: pack needs a mod folder (the one with mod.toml)") };
    let indices: Vec<ApiIndex> = a.api.iter().map(|p| read_index(p)).collect();
    let refs: Vec<&ApiIndex> = indices.iter().collect();
    let packed = efescript::pack::pack_dir(std::path::Path::new(&dir), &refs).unwrap_or_else(|e| v2_fail(e));
    let out = a.out.unwrap_or_else(|| packed.file_name.clone());
    std::fs::write(&out, &packed.bytes).unwrap_or_else(|e| v2_fail(format!("error: {out}: {e}")));
    eprintln!("packed {out} ({} bytes)", packed.bytes.len());
    // `<out>.efapi` next to the package: the mod's API fragment (provides, events, structs, components).
    let api_path = std::path::Path::new(&out).with_extension("efapi");
    std::fs::write(&api_path, packed.api.to_json()).unwrap_or_else(|e| v2_fail(format!("error: {}: {e}", api_path.display())));
    eprintln!("wrote {}", api_path.display());
    std::process::exit(0);
}

/// The text `efescript inspect` prints for a package or a bare module.
fn inspect_text(file: &str) -> String {
    use efemod::{Package, ReadLimits};
    use std::fmt::Write;
    let bytes = efescript::read::bytes(file, efescript::read::MAX_BINARY).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}")));
    let mut o = String::new();
    let pkg = if bytes.starts_with(b"7z") {
        Some(Package::read(&bytes, &ReadLimits::default()).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}"))))
    } else {
        None
    };
    let module = match &pkg {
        Some(p) => p.module.clone(),
        None => efevm::Module::decode(&bytes).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}"))),
    };
    if let Some(p) = &pkg {
        let m = &p.manifest;
        let _ = writeln!(o, "package {} {} ({})", inline(&m.id), m.version, inline(m.display_name()));
        if let Some(d) = &m.description {
            let _ = writeln!(o, "  description: {}", listed(d));
        }
        if !m.authors.is_empty() {
            let _ = writeln!(o, "  authors: {}", inline(&m.authors.join(", ")));
        }
        if let Some(l) = &m.license {
            let _ = writeln!(o, "  license: {}", inline(l));
        }
        if let Some(g) = &m.game {
            let _ = writeln!(o, "  game: {}", inline(g));
        }
        let _ = writeln!(o, "  api_version: {}", m.api_version);
        if m.format_version() > 1 {
            let _ = writeln!(o, "  format_version: {}", m.format_version());
        }
        let _ = writeln!(o, "\ndependencies:");
        for d in &m.dependencies {
            let _ = writeln!(o, "  {} {}", inline(&d.id), d.req);
        }
        let pm = &m.permissions;
        let _ = writeln!(o, "\npermissions (requested):");
        for n in &pm.namespaces {
            let _ = writeln!(o, "  namespace {}", inline(n));
        }
        if let Some(b) = pm.budget {
            let _ = writeln!(o, "  budget {b}");
        }
        if let Some(n) = pm.memory_pages {
            let _ = writeln!(o, "  memory_pages {n}");
        }
        if pm.shader.any() {
            let perms: Vec<&str> = pm.shader.enabled().into_iter().map(efemod::ShaderPermission::key).collect();
            let _ = writeln!(o, "  shader {}", perms.join(", "));
        }
        if pm.native {
            let _ = writeln!(o, "  native");
        }
        if !m.systems.is_empty() {
            let _ = writeln!(o, "\nsystems:");
            for s in &m.systems {
                let _ = writeln!(o, "  {} {} {}", inline(&s.export), s.kind.as_str(), s.side.as_str());
            }
        }
        if let (Some(nm), Some(np)) = (&m.native, &p.native) {
            efescript::pack::write_native_inspect(&mut o, nm, np, |s| inline(s).into_owned());
        }
    } else {
        let _ = writeln!(o, "bare module {}", inline(file));
    }
    let d = module.data();
    let _ = writeln!(o, "\nprovides:");
    if let Some(i) = &d.interface {
        for p in &i.provides {
            let list = |ps: &[efevm::api::Param]| {
                ps.iter().map(|p| format!("{}: {}", inline(&p.name), inline(&p.ty.to_string()))).collect::<Vec<_>>().join(", ")
            };
            let res = if p.results.is_empty() { String::new() } else { format!(" -> ({})", list(&p.results)) };
            let _ = writeln!(o, "  {}({}){res}", inline(&p.name), list(&p.params));
            let _ = writeln!(o, "      {}", listed(&p.doc));
        }
        if let Some((off, len)) = i.scratch {
            let _ = writeln!(o, "\nscratch: {len} bytes at {off}");
        }
        let _ = writeln!(o, "\nstructs:");
        for s in &i.structs {
            let owner = if s.owner.is_empty() { String::new() } else { format!(", from {}", inline(&s.owner)) };
            let _ = writeln!(o, "  {} (size {}, align {}{owner})", inline(&s.name), s.size, s.align);
            for f in &s.fields {
                let count = if f.count > 1 { format!(" x{}", f.count) } else { String::new() };
                let _ = writeln!(o, "      +{:<3} {}: {}{count}", f.offset, inline(&f.name), f.ty);
            }
        }
        let _ = writeln!(o, "\nprovided events:");
        for e in &i.events {
            let payload = e.payload.as_deref().map(|p| format!(" ({})", inline(p))).unwrap_or_default();
            let _ = writeln!(o, "  {}{payload}  {}", inline(&e.name), listed(&e.doc));
        }
    }
    let _ = writeln!(o, "\nevent references:");
    for e in &d.events {
        let payload = e.payload.as_ref().map(|(n, s)| format!(" ({}, {s} bytes)", inline(n))).unwrap_or_default();
        let _ = writeln!(o, "  {}{payload}", inline(&e.qualified()));
    }
    let _ = writeln!(o, "\nimports:");
    for i in &d.imports {
        let _ = writeln!(o, "  {}.{}", inline(&i.namespace), inline(&i.name));
    }
    let _ = writeln!(o, "\napi section:");
    match &d.api {
        Some(a) => {
            let _ = writeln!(o, "  index hash fnv1a64:{:016x}", a.hash);
            for (n, v) in &a.namespaces {
                let _ = writeln!(o, "  {} v{v}", inline(n));
            }
        }
        None => {
            let _ = writeln!(o, "  none (assembled without an index)");
        }
    }
    if let Some(p) = &pkg {
        let _ = writeln!(o, "\nassets:");
        for (n, data) in &p.assets {
            let _ = writeln!(o, "  {}  {} bytes", inline(n), data.len());
        }
        for n in &p.ignored {
            let _ = writeln!(o, "warning: ignored entry `{}`", inline(n));
        }
    }
    o
}

pub(super) fn v2_inspect(args: &[String]) -> ! {
    let a = v2_args(args, Allow::default());
    let Some(file) = a.file else { v2_fail("error: inspect needs a .efmod or .efvm file") };
    write_stdout(inspect_text(&file).as_bytes());
    std::process::exit(0);
}

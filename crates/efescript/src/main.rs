#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm
    ),
    warn(clippy::pedantic),
    // Pedantic lints that only ask for churn here:
    allow(
        clippy::must_use_candidate,      // nearly every getter and pure query
        clippy::missing_errors_doc,      // the error types and messages name the reasons
        clippy::too_many_lines,          // command, protocol and code generation tables
        clippy::many_single_char_names,  // indices, spans and LSP positions
        clippy::similar_names,           // `args`/`argv`, `sc`/`ec`
        clippy::match_same_arms          // arms are listed per case on purpose
    )
)]
use efescript::asm::AsmOptions;
use efescript::escape::{inline, listed};
use efescript::host_std::{std_registry, StdEnv, StdOptions};
use efescript::prelude::StdHost;
use efevm::api::ApiIndex;

const USAGE: &str = r"usage: efescript run   <file.efa|file.efvm|file.buke> [--budget N] [--api FILE.efapi]... [--fs-root DIR]
                       [--memory-pages N] [--heap-bytes N] [--allow-stdin]   (last three: .buke only)
       efescript build <root.efa> [more.efa...] -o <out.efvm> [--api FILE.efapi]...
       efescript dis   <file.efvm|file.efa> [-o out.efa]
       efescript bundle <file.efa|file.efvm> -o <out> [--runner PATH]
       efescript api   <file.efapi>
       efescript api-export [-o FILE.efapi]
       efescript pack  <DIR> [--api F]... [-o out.efmod]
       efescript inspect <file.efmod|file.efvm>
       efescript api-export <file.efmod|file.efvm> [--id ID] [-o FILE.efapi]
       efescript api-export --rust        <file.efapi|file.efmod>... [-o api.rs]
       efescript api-export --c           <file.efapi|file.efmod>... [-o efe_api.h]
       efescript api-export --native-rust <file.efapi|file.efmod>... [-o types.rs]
       efescript api-export --native-c    <file.efapi|file.efmod>... [-o efe_native_types.h]
       efescript native-describe <spec.toml> [--api F]... [--target T --lib FILE (--embedded PATH | --external NAME)]... [-o OUT.efnative.json]
       efescript native-describe --merge <a.efnative.json> <b.efnative.json>... [-o OUT.efnative.json]
       efescript native-describe --check <file.efnative.json>
       efescript lsp   [--api FILE.efapi]...  (language server on stdin/stdout)
       efescript debug <file.efa|file.efvm|file.buke> [--budget N] [--api FILE.efapi]... [--fs-root DIR]
                       [--memory-pages N] [--heap-bytes N]   (--budget/--memory-pages/--heap-bytes: .buke only)
                                             (debugger; commands on stdin, `help` lists them)
       efescript <file.efa> [--budget N]      (shorthand for run)

  v2 and .buke programs: run exits with main's code or the std.exit code, 2 for a load,
  compile, link or option error, 3 for a trap or an exhausted --budget. The OS takes exit
  codes modulo 256.

  Standalone .buke defaults: --budget 10000000, --memory-pages 64, --heap-bytes 16777216
  (16 MiB), 262144 live objects, 1 MiB strings/bytes, 65536 collection elements, call depth
  512, 65536 registers per fiber, 1 MiB total output, 1 MiB per std.fs operation and 16 MiB
  cumulative std.fs I/O. Everything external is denied unless granted: stdin returns EOF
  unless --allow-stdin is given, and std.fs returns -2 unless --fs-root DIR is given.
  Additional --api inputs provide declarations only; unresolved engine imports fail linking.

  --api FILE.efapi assembles against an API index (the file a game exports, see
  `api-export`): imports are checked by name and signature, `import ns.name` may leave
  out the signature, struct constants (Transform.size, Transform.pos, ...) are defined,
  and the module records the index hash and namespace versions. `run` links against the
  std host only, so it can run such a module only when it imports nothing but std.
  --api may be repeated: the indices are merged (identical entries are kept once; the
  same name with different content is an error that names both games). The merged
  index is what the module is checked against.

  build follows `use` from the root file (files below its directory only); more
  roots are linked into the same module as if the first one used them.

  --fs-root DIR lets std.fs read and write files below DIR (default: std.fs is denied).

  --api F may be a .efapi file or a .efmod package (its index is the mod's provides,
  structs and events under its id); `pack`, `build`, `run`, `debug` and `lsp` accept both.

  pack reads DIR/mod.toml, builds [build] entry (default src/main.efa) following `use`
  against the merged --api inputs plus the [build] api list (relative to mod.toml), checks
  the manifest against the module, adds every file below [build] assets (default
  assets/) and writes the canonical package. The output is -o FILE, else
  <id>-<version>.efmod in the current directory. It also writes the mod's API fragment next
  to the output (<name>.efapi: its namespace, provides, events, structs and [[meta.component]]
  components); merge it with the game's index to check scripts that use the mod.

  inspect prints a package's manifest, dependencies, permissions, systems (when declared),
  native platforms/kind/size/hash/exports (format 3), provides (with signatures and docs),
  structs, events, assets with sizes, ignored entries (warnings) and the recorded api section;
  for a bare .efvm it prints the module's contents.

  api-export FILE writes the API index of a mod (.efmod) or of a bare module (.efvm,
  which needs --id ID, the namespace it provides under). Without FILE it writes the
  index of the std host.

  api-export --rust writes Rust bindings (a module for a no_std guest crate built for
  wasm32-unknown-unknown with `efe-guest`), api-export --c a C/C++ header (with
  `efe_guest.h`, clang --target=wasm32), from one or more .efapi or .efmod inputs; several
  inputs are merged like --api (the game's index plus the mods it depends on). Without -o it
  writes to stdout. See docs/e7.4-wasm-design.md.

  api-export --native-rust and --native-c emit ABI v1 struct types (with layout hashes and
  metadata) for `efe-native` and `efe_native.h`. native-describe builds, validates, or merges
  declarative `*.efnative.json` symbol tables (embedded or external libraries) using BLAKE3
  hashes read from disk without loading or executing the library. See docs/NATIVE_MODS.md.

  api prints the namespaces, types and functions of an index file (exit 2 when it
  cannot be read). api-export writes the index of the std host (default: stdout).

  bundle writes a standalone executable: a copy of the runner with the compiled
  module appended. The runner is --runner PATH, else efescript-runner next to this
  executable, else this executable. An executable with an embedded module runs it
  and ignores the command line.
";

fn fail(msg: &str) -> ! {
    eprintln!("efescript: {msg}");
    std::process::exit(2);
}

fn v2_fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}

/// `name.ext`, case-sensitive.
fn has_extension(path: &str, ext: &str) -> bool {
    path.strip_suffix(ext).is_some_and(|stem| stem.ends_with('.'))
}

/// The options of `run`, `build`, `dis` and `api-export`.
#[derive(Default)]
struct V2Args {
    file: Option<String>,
    /// Further positional arguments (only with `Allow::many`).
    more: Vec<String>,
    out: Option<String>,
    budget: Option<u64>,
    /// Every `--api` value, in the order given.
    api: Vec<String>,
    fs_root: Option<String>,
    /// `--id` of `api-export`.
    id: Option<String>,
}

/// Which options a subcommand accepts.
#[derive(Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "one independent flag per option")]
struct Allow {
    budget: bool,
    out: bool,
    api: bool,
    fs_root: bool,
    id: bool,
    /// Several positional arguments.
    many: bool,
}

fn v2_args(args: &[String], allow: Allow) -> V2Args {
    let mut r = V2Args::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" if allow.out => match it.next() {
                Some(o) => r.out = Some(o.clone()),
                None => v2_fail("error: -o needs a file name"),
            },
            "--budget" if allow.budget => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                Some(n) => r.budget = Some(n),
                None => v2_fail("error: --budget needs a number"),
            },
            "--api" if allow.api => match it.next() {
                Some(f) => r.api.push(f.clone()),
                None => v2_fail("error: --api needs a .efapi file"),
            },
            "--id" if allow.id => match it.next() {
                Some(i) => r.id = Some(i.clone()),
                None => v2_fail("error: --id needs a mod id"),
            },
            "--fs-root" if allow.fs_root => match it.next() {
                Some(d) => r.fs_root = Some(d.clone()),
                None => v2_fail("error: --fs-root needs a directory"),
            },
            _ if a.starts_with('-') && a.len() > 1 => v2_fail(format!("error: unknown or misplaced option `{a}`")),
            _ if r.file.is_none() => r.file = Some(a.clone()),
            _ if allow.many => r.more.push(a.clone()),
            _ => v2_fail(format!("error: unexpected argument `{a}`")),
        }
    }
    r
}

/// Reads and checks an `.efapi` file or a `.efmod` package; exits 2 with a message on failure.
fn read_index(path: &str) -> ApiIndex {
    efescript::pack::read_api_input(std::path::Path::new(path)).unwrap_or_else(|e| v2_fail(format!("error: {e}")))
}

/// The index of every `--api` given: none gives `None`, one is read as is, several are
/// read and merged with `ApiIndex::merge`. Exits 2 with a message on failure.
fn read_indices(paths: &[String]) -> Option<ApiIndex> {
    if paths.is_empty() {
        return None;
    }
    let indices: Vec<ApiIndex> = paths.iter().map(|p| read_index(p)).collect();
    let refs: Vec<&ApiIndex> = indices.iter().collect();
    Some(ApiIndex::merge(&refs).unwrap_or_else(|e| v2_fail(format!("error: {e}"))))
}

/// Returns the first positional argument, skipping values attached to known options.
fn first_positional(args: &[String]) -> Option<&str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--budget" | "--memory-pages" | "--heap-bytes" | "--api" | "--id" | "--fs-root" | "--runner" => {
                let _ = it.next();
            }
            "--allow-stdin" => {}
            _ if a.starts_with('-') && a.len() > 1 => {}
            _ => return Some(a.as_str()),
        }
    }
    None
}

/// Shared `.buke` option parser for `efescript run` and future `efescript debug` (P14 seam).
fn parse_buke_args(args: &[String], allow_stdin_flag: bool) -> (String, efescript::run_buke::BukeRunOptions) {
    let mut file: Option<String> = None;
    let mut opts = efescript::run_buke::BukeRunOptions::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--budget" => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                Some(n) => opts.limits.budget = n,
                None => v2_fail("error: --budget needs a non-negative integer"),
            },
            "--memory-pages" => match it.next().and_then(|n| n.parse::<u32>().ok()) {
                Some(n) => opts.limits.memory_pages = n,
                None => v2_fail("error: --memory-pages needs a non-negative integer"),
            },
            "--heap-bytes" => match it.next().and_then(|n| n.parse::<usize>().ok()) {
                Some(n) => opts.limits.max_heap_bytes = n,
                None => v2_fail("error: --heap-bytes needs a non-negative integer"),
            },
            "--fs-root" => match it.next() {
                Some(d) => opts.fs_root = Some(d.into()),
                None => v2_fail("error: --fs-root needs a directory"),
            },
            "--api" => match it.next() {
                Some(f) => opts.api_paths.push(f.into()),
                None => v2_fail("error: --api needs a .efapi or .efmod file"),
            },
            "--allow-stdin" if allow_stdin_flag => opts.allow_stdin = true,
            _ if a.starts_with('-') && a.len() > 1 => v2_fail(format!("error: unknown or misplaced option `{a}`")),
            _ if file.is_none() => file = Some(a.clone()),
            _ => v2_fail(format!("error: unexpected argument `{a}`")),
        }
    }
    let Some(file) = file else { v2_fail("error: expected a .buke file") };
    (file, opts)
}

fn buke_run(args: &[String]) -> ! {
    use efescript::run_buke::{self, BukeEnv};
    let (file, opts) = parse_buke_args(args, true);
    let api_strs: Vec<String> = opts.api_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let extra = read_indices(&api_strs);
    let prog = run_buke::load_buke_path(&file, extra.as_ref()).unwrap_or_else(|e| v2_fail(e));
    let mut env = if opts.allow_stdin { BukeEnv::with_stdin(StdHost, &opts.limits) } else { BukeEnv::new(StdHost, &opts.limits) };
    let outcome = run_buke::run_buke(&prog, &mut env, &opts);
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    if let Some(e) = outcome.error {
        eprintln!("{e}");
    }
    std::process::exit(outcome.exit_code);
}

fn v2_run(args: &[String]) -> ! {
    use efescript::run_v2;
    if first_positional(args).is_some_and(|f| has_extension(f, "buke")) {
        buke_run(args);
    }
    let a = v2_args(args, Allow { budget: true, api: true, fs_root: true, ..Allow::default() });
    let Some(file) = a.file else { v2_fail("error: run needs a file (.efa or .efvm)") };
    let index = read_indices(&a.api);
    let prog = run_v2::load_path_with(&file, &AsmOptions { api: index.as_ref(), ..Default::default() }).unwrap_or_else(|e| v2_fail(e));
    let opts = StdOptions { fs_root: a.fs_root.map(Into::into) };
    let mut env = StdEnv::with_stdin(StdHost);
    let outcome = run_v2::run_with(&prog, &mut env, a.budget, &opts);
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    if let Some(e) = outcome.error {
        eprintln!("{e}");
    }
    std::process::exit(outcome.exit_code);
}

fn buke_debug(args: &[String]) -> ! {
    use efescript::debugger::BukeDebugger;
    use efescript::run_buke::{self, BukeEnv};
    let (file, opts) = parse_buke_args(args, false);
    let api_strs: Vec<String> = opts.api_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let extra = read_indices(&api_strs);
    let prog = run_buke::load_buke_path(&file, extra.as_ref()).unwrap_or_else(|e| v2_fail(e));
    let mut env = BukeEnv::new(StdHost, &opts.limits);
    let mut dbg = BukeDebugger::new(prog, &mut env, &opts).unwrap_or_else(|o| {
        if let Some(e) = o.error {
            eprintln!("{e}");
        }
        std::process::exit(o.exit_code);
    });
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    if let Err(e) = dbg.run_script(&mut env, &mut input, &mut out) {
        v2_fail(format!("error: {e}"));
    }
    {
        use std::io::Write;
        let _ = out.flush();
    }
    if let Some(outcome) = dbg.outcome() {
        // The session already showed the whole report.
        if let Some(e) = outcome.error.as_deref().and_then(|e| e.lines().next()) {
            eprintln!("{e}");
        }
        std::process::exit(outcome.exit_code);
    }
    std::process::exit(0);
}

/// `efescript debug`: the line debugger over the std host. Debugger commands come from
/// stdin, so the program's `std.read_line` sees end of input.
fn v2_debug(args: &[String]) -> ! {
    use efescript::{debugger::Debugger, run_v2};
    if first_positional(args).is_some_and(|f| has_extension(f, "buke")) {
        buke_debug(args);
    }
    let a = v2_args(args, Allow { api: true, fs_root: true, ..Allow::default() });
    let Some(file) = a.file else { v2_fail("error: debug needs a file (.efa or .efvm)") };
    let index = read_indices(&a.api);
    let prog = run_v2::load_path_with(&file, &AsmOptions { api: index.as_ref(), ..Default::default() }).unwrap_or_else(|e| v2_fail(e));
    let opts = StdOptions { fs_root: a.fs_root.map(Into::into) };
    let reg = std_registry::<StdHost>(&opts);
    // Show host calls by their index names: the given index, else the std one.
    let shown = index.unwrap_or_else(|| reg.index());
    let mut dbg =
        Debugger::new(prog.module.clone(), &reg.imports(), "main", Some(shown)).unwrap_or_else(|e| v2_fail(format!("error: {e}")));
    if let Some((name, text)) = &prog.source {
        dbg.add_source(name, text);
    }
    let mut env = StdEnv::new(StdHost);
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    if let Err(e) = dbg.run_script(&mut env, &mut input, &mut out) {
        v2_fail(format!("error: {e}"));
    }
    std::process::exit(0);
}

fn v2_build(args: &[String]) -> ! {
    use efescript::run_v2;
    let a = v2_args(args, Allow { out: true, api: true, many: true, ..Allow::default() });
    let Some(file) = a.file else { v2_fail("error: build needs a .efa file") };
    let Some(out) = a.out else { v2_fail("error: build needs -o <out.efvm>") };
    let index = read_indices(&a.api);
    let opts = AsmOptions { api: index.as_ref(), ..Default::default() };
    let module = if has_extension(&file, "efa") {
        // Follow `use` below the root file's directory; more roots must lie there too.
        let (src, root) = efescript::asm::FsSource::for_file(&file);
        let dir = file.rsplit_once('/').map(|(d, _)| format!("{d}/"));
        let mut roots = vec![root];
        for m in &a.more {
            match &dir {
                Some(d) => match m.strip_prefix(d.as_str()) {
                    Some(rel) => roots.push(rel.to_string()),
                    None => v2_fail(format!("error: `{m}` is not below `{d}`, the directory of the root file")),
                },
                None => roots.push(m.clone()),
            }
        }
        let refs: Vec<&str> = roots.iter().map(String::as_str).collect();
        efescript::asm::assemble_programs(&refs, &src, &opts).unwrap_or_else(|d| v2_fail(d))
    } else {
        if let Some(m) = a.more.first() {
            v2_fail(format!("error: unexpected argument `{m}`"));
        }
        run_v2::load_path_with(&file, &opts).unwrap_or_else(|e| v2_fail(e)).module
    };
    std::fs::write(&out, module.encode()).unwrap_or_else(|e| v2_fail(format!("error: {out}: {e}")));
    std::process::exit(0);
}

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

fn v2_api(args: &[String]) -> ! {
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

fn v2_api_export(args: &[String]) -> ! {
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

fn v2_pack(args: &[String]) -> ! {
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

fn v2_inspect(args: &[String]) -> ! {
    let a = v2_args(args, Allow::default());
    let Some(file) = a.file else { v2_fail("error: inspect needs a .efmod or .efvm file") };
    write_stdout(inspect_text(&file).as_bytes());
    std::process::exit(0);
}

fn write_stdout(bytes: &[u8]) {
    use std::io::Write;
    let mut so = std::io::stdout();
    let _ = so.write_all(bytes);
    let _ = so.flush();
}

fn v2_dis(args: &[String]) -> ! {
    use efescript::run_v2;
    let a = v2_args(args, Allow { out: true, ..Allow::default() });
    let (file, out) = (a.file, a.out);
    let Some(file) = file else { v2_fail("error: dis needs a .efvm or .efa file") };
    let prog = run_v2::load_path(&file).unwrap_or_else(|e| v2_fail(e));
    let text = efescript::disasm::disassemble(&prog.module);
    if let Some(o) = out {
        std::fs::write(&o, text).unwrap_or_else(|e| v2_fail(format!("error: {o}: {e}")));
    } else {
        write_stdout(text.as_bytes());
    }
    std::process::exit(0);
}

fn v2_bundle(args: &[String]) -> ! {
    use efescript::{bundle, run_v2};
    let (mut file, mut out, mut runner) = (None::<String>, None::<String>, None::<String>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" => match it.next() {
                Some(o) => out = Some(o.clone()),
                None => v2_fail("error: -o needs a file name"),
            },
            "--runner" => match it.next() {
                Some(r) => runner = Some(r.clone()),
                None => v2_fail("error: --runner needs a path"),
            },
            _ if a.starts_with('-') && a.len() > 1 => v2_fail(format!("error: unknown or misplaced option `{a}`")),
            _ if file.is_none() => file = Some(a.clone()),
            _ => v2_fail(format!("error: unexpected argument `{a}`")),
        }
    }
    let Some(file) = file else { v2_fail(format!("error: bundle needs a .efa or .efvm file\n{USAGE}")) };
    let Some(out) = out else { v2_fail(format!("error: bundle needs -o <out>\n{USAGE}")) };
    let prog = run_v2::load_path(&file).unwrap_or_else(|e| v2_fail(e));
    let module = prog.module.encode();
    let runner_path: std::path::PathBuf = if let Some(r) = runner {
        r.into()
    } else {
        let me = std::env::current_exe().unwrap_or_else(|e| v2_fail(format!("error: cannot locate the executable: {e}")));
        let name = format!("efescript-runner{}", std::env::consts::EXE_SUFFIX);
        match me.parent().map(|d| d.join(&name)) {
            Some(c) if c.is_file() => c,
            _ => me,
        }
    };
    let runner_len = efescript::read::bytes(&runner_path, 1024 * 1024 * 1024)
        .map_or_else(|e| v2_fail(format!("error: {}: {e}", runner_path.display())), |b| bundle::strip_payload(&b).len());
    bundle::write_bundle(&runner_path, &module, std::path::Path::new(&out)).unwrap_or_else(|e| v2_fail(e));
    eprintln!("bundled {out} (runner {runner_len} bytes + module {} bytes)", module.len());
    std::process::exit(0);
}

fn v2_native_describe(args: &[String]) -> ! {
    use efe_native_abi::LibraryLocation;
    use efescript::native_desc::{self, PlatformInput};

    if args.iter().any(|a| a == "--check") {
        let rest: Vec<String> = args.iter().filter(|a| a.as_str() != "--check").cloned().collect();
        let a = v2_args(&rest, Allow::default());
        let Some(file) = a.file else { v2_fail("error: native-describe --check needs a .efnative.json file") };
        let text = efescript::read::text(&file).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}")));
        let desc = native_desc::check_json(&text).unwrap_or_else(|e| v2_fail(format!("error: {file}: {e}")));
        eprintln!(
            "ok: {} {} (abi {}, {} layouts, {} functions, {} platforms)",
            desc.id,
            desc.version,
            desc.abi,
            desc.layouts.len(),
            desc.functions.len(),
            desc.platforms.len()
        );
        std::process::exit(0);
    }

    if args.iter().any(|a| a == "--merge") {
        let rest: Vec<String> = args.iter().filter(|a| a.as_str() != "--merge").cloned().collect();
        let a = v2_args(&rest, Allow { out: true, many: true, ..Allow::default() });
        let inputs: Vec<String> = a.file.into_iter().chain(a.more).collect();
        let mut docs = Vec::with_capacity(inputs.len());
        for path in &inputs {
            docs.push(efescript::read::text(path).unwrap_or_else(|e| v2_fail(format!("error: {path}: {e}"))));
        }
        let desc = native_desc::merge_json(&docs).unwrap_or_else(|e| v2_fail(format!("error: {e}")));
        let json = desc.to_json();
        match a.out {
            Some(o) => std::fs::write(&o, json).unwrap_or_else(|e| v2_fail(format!("error: {o}: {e}"))),
            None => write_stdout(json.as_bytes()),
        }
        std::process::exit(0);
    }

    let mut spec: Option<String> = None;
    let mut out: Option<String> = None;
    let mut apis: Vec<String> = Vec::new();
    let mut platforms: Vec<PlatformInput> = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-o" => match it.next() {
                Some(v) => out = Some(v.clone()),
                None => v2_fail("error: -o needs a file name"),
            },
            "--api" => match it.next() {
                Some(v) => apis.push(v.clone()),
                None => v2_fail("error: --api needs a .efapi or .efmod file"),
            },
            "--target" => {
                let target = it.next().unwrap_or_else(|| v2_fail("error: --target needs a triple")).clone();
                let mut lib_file: Option<String> = None;
                let mut location: Option<LibraryLocation> = None;
                for _ in 0..2 {
                    match it.next().map(String::as_str) {
                        Some("--lib") => lib_file = Some(it.next().unwrap_or_else(|| v2_fail("error: --lib needs a path")).clone()),
                        Some("--embedded") => {
                            let p = it.next().unwrap_or_else(|| v2_fail("error: --embedded needs native/<target>/<file>")).clone();
                            location = Some(LibraryLocation::Embedded { path: p });
                        }
                        Some("--external") => {
                            let f = it.next().unwrap_or_else(|| v2_fail("error: --external needs a plain filename")).clone();
                            location = Some(LibraryLocation::External { file: f });
                        }
                        _ => v2_fail("error: --target must be followed by --lib FILE and either --embedded PATH or --external NAME"),
                    }
                }
                let (Some(file), Some(library)) = (lib_file, location) else {
                    v2_fail("error: --target needs both --lib FILE and either --embedded PATH or --external NAME");
                };
                platforms.push(PlatformInput { target, library, file: std::path::PathBuf::from(file) });
            }
            s if s.starts_with('-') => v2_fail(format!("error: unknown option `{s}`")),
            s => {
                if spec.is_some() {
                    v2_fail(format!("error: unexpected argument `{s}`"));
                }
                spec = Some(s.to_string());
            }
        }
    }
    let Some(spec_path) = spec else { v2_fail("error: native-describe needs a spec TOML file") };
    let indices: Vec<ApiIndex> = apis.iter().map(|p| read_index(p)).collect();
    let refs: Vec<&ApiIndex> = indices.iter().collect();
    let desc = native_desc::generate_from_toml_file(std::path::Path::new(&spec_path), &refs, &platforms)
        .unwrap_or_else(|e| v2_fail(format!("error: {e}")));
    let json = desc.to_json();
    match out {
        Some(o) => std::fs::write(&o, json).unwrap_or_else(|e| v2_fail(format!("error: {o}: {e}"))),
        None => write_stdout(json.as_bytes()),
    }
    std::process::exit(0);
}

fn main() {
    if let Some(code) = efescript::run_v2::run_embedded() {
        std::process::exit(code);
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let rest = argv.get(1..).unwrap_or_default();
    match argv.first().map(String::as_str) {
        Some("run") => v2_run(rest),
        Some("build") => v2_build(rest),
        Some("dis") => v2_dis(rest),
        Some("api") => v2_api(rest),
        Some("debug") => v2_debug(rest),
        Some("api-export") => v2_api_export(rest),
        Some("native-describe") => v2_native_describe(rest),
        Some("pack") => v2_pack(rest),
        Some("inspect") => v2_inspect(rest),
        Some("bundle") => v2_bundle(rest),
        Some("lsp") => {
            let a = v2_args(rest, Allow { api: true, ..Allow::default() });
            if let Some(extra) = a.file {
                v2_fail(format!("error: unexpected argument `{extra}`"));
            }
            let apis: Vec<std::path::PathBuf> = a.api.into_iter().map(Into::into).collect();
            std::process::exit(efescript::lsp::run_stdio_code(apis));
        }
        Some(f) if has_extension(f, "efa") => v2_run(&argv),
        _ => {}
    }

    match argv.first() {
        Some(f) if has_extension(f, "efe") || has_extension(f, "efec") => {
            eprintln!("efescript: the legacy .efe/.efec format was removed; use .efa (see docs/efa-syntax.md)");
            std::process::exit(2);
        }
        Some(f) if f == "-h" || f == "--help" => {
            println!("{USAGE}");
        }
        Some(f) => fail(&format!("unknown command or file type `{f}`\n{USAGE}")),
        None => {
            eprintln!("{USAGE}");
            std::process::exit(1);
        }
    }
}

#[allow(warnings, clippy::unused_io_amount)]
mod tests {
    use std::io::{stdout, BufWriter, Write};

    #[test]
    fn _flush() {
        let mut b = BufWriter::new(stdout());
        b.write("sa".as_bytes());
        println!("sa yazıldı");
        b.write("as".as_bytes());
        println!("as yazıldı");
        println!("b flush'landı");
        write!(b, "lan");
        b.write("\n".as_bytes());
        b.flush().unwrap();
    }

    #[test]
    fn vecflush() {
        let a = vec![b'a'; 10];
        let mut buf = BufWriter::new(stdout());
        buf.write(&a);
        buf.flush();
    }
}
#[allow(warnings)]
mod grok {
    use std::io::{self, Write};

    #[test]
    fn grok() -> io::Result<()> {
        let mut buffer = io::BufWriter::new(io::stdout());

        // Write some data to the buffer
        writeln!(buffer, "Hello, world!")?;

        // Flush the buffer to ensure the "Hello, world!" is actually printed
        buffer.flush()?;

        let a = 10;

        Ok(())
    }
}

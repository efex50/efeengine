//! Shared CLI usage text, argument parsing, API index loading and stdout helpers.

use efevm::api::ApiIndex;

pub(super) const USAGE: &str = r"usage: efescript run   <file.efa|file.efvm|file.buke> [--budget N] [--api FILE.efapi]... [--fs-root DIR]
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

pub(super) fn fail(msg: &str) -> ! {
    eprintln!("efescript: {msg}");
    std::process::exit(2);
}

pub(super) fn v2_fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}

/// `name.ext`, case-sensitive.
pub(super) fn has_extension(path: &str, ext: &str) -> bool {
    path.strip_suffix(ext).is_some_and(|stem| stem.ends_with('.'))
}

/// The options of `run`, `build`, `dis` and `api-export`.
#[derive(Default)]
pub(super) struct V2Args {
    pub(super) file: Option<String>,
    /// Further positional arguments (only with `Allow::many`).
    pub(super) more: Vec<String>,
    pub(super) out: Option<String>,
    pub(super) budget: Option<u64>,
    /// Every `--api` value, in the order given.
    pub(super) api: Vec<String>,
    pub(super) fs_root: Option<String>,
    /// `--id` of `api-export`.
    pub(super) id: Option<String>,
}

/// Which options a subcommand accepts.
#[derive(Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "one independent flag per option")]
pub(super) struct Allow {
    pub(super) budget: bool,
    pub(super) out: bool,
    pub(super) api: bool,
    pub(super) fs_root: bool,
    pub(super) id: bool,
    /// Several positional arguments.
    pub(super) many: bool,
}

pub(super) fn v2_args(args: &[String], allow: Allow) -> V2Args {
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
pub(super) fn read_index(path: &str) -> ApiIndex {
    efescript::pack::read_api_input(std::path::Path::new(path)).unwrap_or_else(|e| v2_fail(format!("error: {e}")))
}

/// The index of every `--api` given: none gives `None`, one is read as is, several are
/// read and merged with `ApiIndex::merge`. Exits 2 with a message on failure.
pub(super) fn read_indices(paths: &[String]) -> Option<ApiIndex> {
    if paths.is_empty() {
        return None;
    }
    let indices: Vec<ApiIndex> = paths.iter().map(|p| read_index(p)).collect();
    let refs: Vec<&ApiIndex> = indices.iter().collect();
    Some(ApiIndex::merge(&refs).unwrap_or_else(|e| v2_fail(format!("error: {e}"))))
}

/// Returns the first positional argument, skipping values attached to known options.
pub(super) fn first_positional(args: &[String]) -> Option<&str> {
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

pub(super) fn write_stdout(bytes: &[u8]) {
    use std::io::Write;
    let mut so = std::io::stdout();
    let _ = so.write_all(bytes);
    let _ = so.flush();
}

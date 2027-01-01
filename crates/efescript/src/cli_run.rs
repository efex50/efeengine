//! CLI subcommands for running, debugging and building programs.

use efescript::asm::AsmOptions;
use efescript::host_std::{std_registry, StdEnv, StdOptions};
use efescript::prelude::StdHost;

use crate::cli_args::{first_positional, has_extension, read_indices, v2_args, v2_fail, Allow};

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

pub(super) fn v2_run(args: &[String]) -> ! {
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
pub(super) fn v2_debug(args: &[String]) -> ! {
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

pub(super) fn v2_build(args: &[String]) -> ! {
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

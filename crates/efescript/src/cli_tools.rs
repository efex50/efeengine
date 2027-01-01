//! CLI subcommands for disassembly, bundling and native descriptor generation.

use efevm::api::ApiIndex;

use crate::cli_args::{read_index, v2_args, v2_fail, write_stdout, Allow, USAGE};

pub(super) fn v2_dis(args: &[String]) -> ! {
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

pub(super) fn v2_bundle(args: &[String]) -> ! {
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

pub(super) fn v2_native_describe(args: &[String]) -> ! {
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

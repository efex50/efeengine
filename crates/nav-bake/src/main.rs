//! Offline CLI tool for `.efnav` navigation assets (section 13.8).
//!
//! Commands:
//! - `efe-nav-bake bake <source.navsrc> --output <out.efnav>`
//! - `efe-nav-bake inspect <asset.efnav>`
//! - `efe-nav-bake validate <asset.efnav>`
//! - `efe-nav-bake check <source.navsrc> --asset <asset.efnav>`

use std::path::Path;
use std::process::ExitCode;

use efe_nav_bake::{NavBakeError, bake_source, check_source_against_asset, inspect_asset, parse_source_ron, validate_asset};
use efeengine_navigation::{AssetLimits, BakeLimits};
use efeengine_platform::fs::native;

const USAGE: &str = "\
usage:
  efe-nav-bake bake <source.navsrc> --output <out.efnav>
  efe-nav-bake inspect <asset.efnav>
  efe-nav-bake validate <asset.efnav>
  efe-nav-bake check <source.navsrc> --asset <asset.efnav>
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(Some(msg)) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(NavBakeError::Usage(msg)) => {
            eprintln!("{msg}\n{USAGE}");
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<Option<String>, NavBakeError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(NavBakeError::Usage("missing command".to_owned()));
    };
    let bake_limits = BakeLimits::default();
    let asset_limits = AssetLimits::default();
    match cmd {
        "-h" | "--help" | "help" => Ok(Some(USAGE.trim_end().to_owned())),
        "bake" => {
            let (source_path, out_path) = parse_pair_arg(&args[1..], "--output", "-o", "bake")?;
            let src_text = read_utf8(&source_path, asset_limits.max_file_bytes)?;
            let source = parse_source_ron(&src_text)?;
            let bytes = bake_source(&source, bake_limits, &asset_limits)?;
            native::write_atomic(Path::new(&out_path), &bytes).map_err(|e| NavBakeError::Io(e.to_string()))?;
            Ok(Some(format!("wrote {} bytes to {out_path}", bytes.len())))
        }
        "inspect" => {
            let asset_path = parse_single_arg(&args[1..], "inspect")?;
            let bytes = read_bytes(&asset_path, asset_limits.max_file_bytes)?;
            let report = inspect_asset(&bytes, &asset_limits)?;
            Ok(Some(report.trim_end().to_owned()))
        }
        "validate" => {
            let asset_path = parse_single_arg(&args[1..], "validate")?;
            let bytes = read_bytes(&asset_path, asset_limits.max_file_bytes)?;
            let report = validate_asset(&bytes, &asset_limits)?;
            Ok(Some(report))
        }
        "check" => {
            let (source_path, asset_path) = parse_pair_arg(&args[1..], "--asset", "-a", "check")?;
            let src_text = read_utf8(&source_path, asset_limits.max_file_bytes)?;
            let source = parse_source_ron(&src_text)?;
            let bytes = read_bytes(&asset_path, asset_limits.max_file_bytes)?;
            check_source_against_asset(&source, &bytes, bake_limits, &asset_limits)?;
            Ok(Some(format!("ok: {asset_path} matches canonical hash of {source_path}")))
        }
        other => Err(NavBakeError::Usage(format!("unknown command: {other}"))),
    }
}

fn parse_single_arg(args: &[String], cmd: &str) -> Result<String, NavBakeError> {
    if args.len() != 1 {
        return Err(NavBakeError::Usage(format!("{cmd} expects exactly one path argument")));
    }
    Ok(args[0].clone())
}

fn parse_pair_arg(args: &[String], long_flag: &str, short_flag: &str, cmd: &str) -> Result<(String, String), NavBakeError> {
    let mut positional: Option<String> = None;
    let mut flagged: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == long_flag || a == short_flag {
            let Some(val) = args.get(i + 1) else {
                return Err(NavBakeError::Usage(format!("{cmd}: missing value after {a}")));
            };
            if flagged.replace(val.clone()).is_some() {
                return Err(NavBakeError::Usage(format!("{cmd}: duplicate {long_flag} argument")));
            }
            i += 2;
        } else if let Some(val) = a.strip_prefix(&format!("{long_flag}=")) {
            if val.is_empty() {
                return Err(NavBakeError::Usage(format!("{cmd}: empty value for {long_flag}")));
            }
            if flagged.replace(val.to_owned()).is_some() {
                return Err(NavBakeError::Usage(format!("{cmd}: duplicate {long_flag} argument")));
            }
            i += 1;
        } else if a.starts_with('-') {
            return Err(NavBakeError::Usage(format!("{cmd}: unexpected flag {a}")));
        } else if positional.replace(a.clone()).is_some() {
            return Err(NavBakeError::Usage(format!("{cmd}: unexpected extra argument {a}")));
        } else {
            i += 1;
        }
    }
    let Some(src) = positional else {
        return Err(NavBakeError::Usage(format!("{cmd}: missing input .navsrc path")));
    };
    let Some(dst) = flagged else {
        return Err(NavBakeError::Usage(format!("{cmd}: missing {long_flag} path")));
    };
    Ok((src, dst))
}

fn read_bytes(path: &str, max_bytes: u64) -> Result<Vec<u8>, NavBakeError> {
    let bytes = native::read(Path::new(path), max_bytes).map_err(|e| NavBakeError::Io(e.to_string()))?;
    Ok(bytes.to_vec())
}

fn read_utf8(path: &str, max_bytes: u64) -> Result<String, NavBakeError> {
    let bytes = read_bytes(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|e| NavBakeError::Parse(format!("UTF-8 error in {path}: {e}")))
}

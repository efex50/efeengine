//! Minimal host example opting into in-process native mods via `NativeHostPlugin`, with
//! `--no-native` running the portable EFVM fallback (no native approval needed).
//!
//! Run after building and packing `fastmath.efmod` (see `examples/native_mod/README.md`):
//! `cargo run -p native_mod -- <path/to/fastmath.efmod>`
//! `cargo run -p native_mod -- --no-native <path/to/fastmath.efmod>`

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::path::PathBuf;

    let mut no_native = false;
    let mut pkg_path: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        if arg == "--no-native" {
            no_native = true;
        } else if pkg_path.is_none() {
            pkg_path = Some(PathBuf::from(arg));
        } else {
            eprintln!("usage: native_mod [--no-native] <path/to/fastmath.efmod>");
            std::process::exit(2);
        }
    }
    let Some(pkg_path) = pkg_path else {
        eprintln!("usage: native_mod [--no-native] <path/to/fastmath.efmod>");
        std::process::exit(2);
    };
    match native_mod::run_package_path(&pkg_path, no_native) {
        Ok(out) => print!("{}", out.format_lines()),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}

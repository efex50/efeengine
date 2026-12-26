use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

/// The crates whose sources decide what bytes a script compiles to.
const COMPILER_SOURCES: [&str; 5] = ["../efa/src", "../buke/src", "../efevm/src", "../calc/src", "../efe-wasm/src"];

/// `EFE_COMPILER_ID`, part of every script cache key: editing a compiler invalidates the cache
/// without anyone having to bump a version.
fn compiler_id() {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                collect(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut hash = DefaultHasher::new();
    for root in COMPILER_SOURCES {
        println!("cargo:rerun-if-changed={root}");
        let mut files = Vec::new();
        collect(Path::new(root), &mut files);
        files.sort();
        for file in files {
            let data = std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            hash.write(file.to_string_lossy().as_bytes());
            hash.write_u64(data.len() as u64);
            hash.write(&data);
        }
    }
    println!("cargo:rustc-env=EFE_COMPILER_ID={:016x}", hash.finish());
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    compiler_id();
    // Rust'a vcpkg üzerinden SDL3'ü bulmasını ve bağlamasını söylüyoruz
    // `cfg!()` would still compile this block on every platform, but vcpkg is
    // only a build-dependency on Windows, so gate it at compile time instead.
    #[cfg(target_os = "windows")]
    if std::env::var_os("CARGO_FEATURE_CLIENT").is_some() {
        // SAFETY: a build script's `main`, with no other thread running (`compiler_id` starts
        // none), so nothing reads the environment meanwhile.
        unsafe { std::env::set_var("VCPKGRS_DYNAMIC", "1") };
        vcpkg::Config::new().find_package("sdl3").expect("SDL3 kütüphanesi vcpkg ile bulunamadı! VCPKG_ROOT ayarlı mı?");
    }
}

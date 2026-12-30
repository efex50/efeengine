//! Compiles `src/shaders/*.wesl` into `OUT_DIR/*.wgsl` for the enabled Cargo features.

use std::path::{Path, PathBuf};

fn main() {
    let shader_dir = Path::new("src/shaders");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={}", shader_dir.display());
    if let Ok(entries) = std::fs::read_dir(shader_dir) {
        for entry in entries.flatten() {
            println!("cargo::rerun-if-changed={}", entry.path().display());
        }
    }

    let pbr = std::env::var_os("CARGO_FEATURE_PBR").is_some();
    let shadows = std::env::var_os("CARGO_FEATURE_SHADOWS").is_some();
    let skinning = std::env::var_os("CARGO_FEATURE_SKINNING").is_some();
    let sky = std::env::var_os("CARGO_FEATURE_SKY").is_some();
    let features = [("pbr", pbr), ("shadows", shadows), ("skinning", skinning), ("sky", sky)];

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    compile_to(shader_dir, "forward", &features, &out_dir);
    compile_to(shader_dir, "fullscreen", &features, &out_dir);
    compile_to(shader_dir, "particle", &features, &out_dir);
    compile_to(shader_dir, "decal", &features, &out_dir);
    compile_to(shader_dir, "lines", &features, &out_dir);
    if shadows {
        compile_to(shader_dir, "caster", &features, &out_dir);
    }
    if sky {
        compile_to(shader_dir, "sky", &features, &out_dir);
    }
}

fn compile_to(dir: &Path, entry: &str, features: &[(&str, bool)], out_dir: &Path) {
    let wgsl = efeengine_shader_build::compile_engine_dir(dir, entry, features)
        .unwrap_or_else(|e| panic!("failed to compile shader `{entry}`: {e}"));
    let out_path = out_dir.join(format!("{entry}.wgsl"));
    std::fs::write(&out_path, wgsl).unwrap_or_else(|e| panic!("failed to write {}: {e}", out_path.display()));
}

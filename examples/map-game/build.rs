//! Embeds `assets/world.map` on wasm32 when the baked file exists, so the browser build starts
//! with the map synchronously before `install_renderer` runs. Native builds read the file at runtime.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=assets/world.map");
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let has_map = Path::new(&manifest_dir).join("assets").join("world.map").is_file();

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let dest = Path::new(&out_dir).join("embedded_map.rs");
    let code = if target_arch == "wasm32" && has_map {
        "pub const EMBEDDED_WORLD_MAP: Option<&[u8]> = Some(include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/world.map\")));\n"
    } else {
        "pub const EMBEDDED_WORLD_MAP: Option<&[u8]> = None;\n"
    };
    fs::write(dest, code).expect("write embedded_map.rs");
}

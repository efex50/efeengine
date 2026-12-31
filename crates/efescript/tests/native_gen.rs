//! Tests for the native mod ABI v1 generators (`native_rustgen`, `native_cgen`, `native_desc`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use efe_native_abi::wire::encode_descriptor;
use efe_native_abi::{LibraryLocation, NativeDescriptor};
use efescript::native_desc::{check_json, generate_from_toml, generate_from_toml_file, merge_json, PlatformInput};
use efescript::{native_cgen, native_rustgen};
use efevm::api::{ApiIndex, FieldDesc, Prim, StructDesc};

fn unique_temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("efescript_native_gen_{label}_{}_{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_api() -> ApiIndex {
    let mut ix = ApiIndex::default();
    ix.types.push(
        StructDesc::repr_c(
            "Vec3",
            "game",
            "A 3D vector.",
            &[
                ("x".into(), Prim::F32, 1, "X component.".into()),
                ("y".into(), Prim::F32, 1, "Y component.".into()),
                ("z".into(), Prim::F32, 1, "Z component.".into()),
            ],
        )
        .unwrap(),
    );
    ix.types.push(
        StructDesc::new("Flagged", 24, 8)
            .doc("Mixed types with padding and an array.")
            .field(FieldDesc::new("flag", 0, Prim::Bool, 1))
            .field(FieldDesc::new("id", 4, Prim::U32, 1))
            .field(FieldDesc::new("owner", 8, Prim::Entity, 1))
            .field(FieldDesc::new("weights", 16, Prim::F32, 2)),
    );
    ix.types.push(StructDesc::new("mod:other/Hidden", 4, 4).field(FieldDesc::new("v", 0, Prim::I32, 1)));
    ix
}

#[test]
fn native_rustgen_emits_valid_deterministic_structs() {
    let ix = sample_api();
    let rs1 = native_rustgen::generate(&ix).unwrap();
    let rs2 = native_rustgen::generate(&ix).unwrap();
    assert_eq!(rs1, rs2);
    assert!(rs1.contains("pub use ::efe_native::Entity;"));
    assert!(rs1.contains("#[efe_native(pad)]"));
    assert!(rs1.contains("pub _pad1: [u8; 3],"));
    assert!(rs1.contains("pub owner: Entity,"));
    assert!(!rs1.contains("::efe_guest::Entity"));
    assert!(rs1.contains("Skipped: `mod:other/Hidden`"));
    assert!(rs1.contains("LAYOUT_HASH =="));
    let parsed: syn::File = syn::parse_str(&rs1).expect("generated Rust must parse cleanly");
    assert!(parsed.items.len() >= 3);
}

#[test]
fn native_cgen_compiles_under_c11_and_cpp17() {
    let ix = sample_api();
    let h = native_cgen::generate(&ix).unwrap();
    assert_eq!(h, native_cgen::generate(&ix).unwrap());
    assert!(h.contains("EfeNativeEntity owner;"));
    assert!(h.contains("EFE_LAYOUT_HASH_VEC3"));
    assert!(h.contains("EFE_LAYOUT_HASH_FLAGGED"));
    assert!(h.contains("efe_layout_Flagged"));

    let dir = unique_temp_dir("cgen");
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../efe-native/include");
    std::fs::write(dir.join("efe_native_types.h"), &h).unwrap();

    let driver = r#"
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native_types.h"
#include <assert.h>
int main(void) {
    assert(efe_native_layout_hash(&efe_layout_Vec3) == EFE_LAYOUT_HASH_VEC3);
    assert(efe_native_layout_hash(&efe_layout_Flagged) == EFE_LAYOUT_HASH_FLAGGED);
    return 0;
}
"#;
    std::fs::write(dir.join("driver.c"), driver).unwrap();
    std::fs::write(dir.join("driver.cpp"), driver).unwrap();

    let st = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"])
        .arg(&include)
        .arg("-I")
        .arg(&dir)
        .arg(dir.join("driver.c"))
        .arg("-o")
        .arg(dir.join("driver_c"))
        .status()
        .unwrap();
    assert!(st.success(), "generated C header failed to compile under C11");
    assert!(Command::new(dir.join("driver_c")).status().unwrap().success());

    let st = Command::new("c++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"])
        .arg(&include)
        .arg("-I")
        .arg(&dir)
        .arg(dir.join("driver.cpp"))
        .arg("-o")
        .arg(dir.join("driver_cpp"))
        .status()
        .unwrap();
    assert!(st.success(), "generated C header failed to compile under C++17");
    assert!(Command::new(dir.join("driver_cpp")).status().unwrap().success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_desc_hashes_without_loading_and_supports_embedded_and_external() {
    let dir = unique_temp_dir("desc_no_exec");
    let marker = dir.join("CONSTRUCTOR_RAN");
    let ctor_c = dir.join("ctor_trap.c");
    let ctor_so = dir.join("libfixture.so");

    // Shared library with a constructor that writes a marker file if ever loaded.
    std::fs::write(
        &ctor_c,
        format!(
            r#"
#include <stdio.h>
__attribute__((constructor))
static void boom(void) {{
    FILE *f = fopen("{}", "w");
    if (f) {{ fputs("executed", f); fclose(f); }}
}}
int dummy_symbol(void) {{ return 1; }}
"#,
            marker.display()
        ),
    )
    .unwrap();
    let st = Command::new("cc").args(["-shared", "-fPIC"]).arg(&ctor_c).arg("-o").arg(&ctor_so).status().unwrap();
    assert!(st.success());
    let expected_hash = blake3::hash(&std::fs::read(&ctor_so).unwrap()).to_hex().to_string();

    let spec = r#"
[mod]
id = "fixture"
version = "1.0.0"
stateful = true

[[export]]
name = "dot"
doc = "Return the dot product."
params = [{ name = "a", type = "&Vec3" }, { name = "b", type = "&Vec3" }]
result = "f32"

[[export]]
name = "check_flag"
doc = "Toggle flag."
params = [{ name = "f", type = "&Flagged" }, { name = "tag", type = "str" }, { name = "buf", type = "bytes" }]
result = "bool"
"#;
    let api = sample_api();
    let spec_path = dir.join("fixture.native.toml");
    std::fs::write(&spec_path, spec).unwrap();

    let embedded = generate_from_toml_file(
        &spec_path,
        &[&api],
        &[PlatformInput {
            target: "x86_64-unknown-linux-gnu".into(),
            library: LibraryLocation::Embedded { path: "native/x86_64-unknown-linux-gnu/libfixture.so".into() },
            file: ctor_so.clone(),
        }],
    )
    .unwrap();
    let external = generate_from_toml_file(
        &spec_path,
        &[&api],
        &[PlatformInput {
            target: "x86_64-pc-windows-msvc".into(),
            library: LibraryLocation::External { file: "fixture.dll".into() },
            file: ctor_so.clone(),
        }],
    )
    .unwrap();

    assert!(!marker.exists(), "native-describe must NEVER load or execute the library constructor");
    assert_eq!(embedded.platforms[0].hash, expected_hash);
    assert_eq!(external.platforms[0].hash, expected_hash);

    let merged = merge_json(&[embedded.to_json(), external.to_json()]).unwrap();
    assert_eq!(merged.platforms.len(), 2);
    let reparsed = check_json(&merged.to_json()).unwrap();
    assert_eq!(encode_descriptor(&reparsed).unwrap(), encode_descriptor(&embedded).unwrap());
    assert_eq!(NativeDescriptor::from_json(&reparsed.to_json()).unwrap(), merged);

    // Inline [[layout]] produces identical schema without --api.
    let inline_spec = r#"
[mod]
id = "inline_mod"
version = "0.1.0"

[[layout]]
name = "Vec3"
fields = [{ name = "x", type = "f32" }, { name = "y", type = "f32" }, { name = "z", type = "f32" }]

[[export]]
name = "dot"
doc = "Dot product."
params = [{ name = "a", type = "&Vec3" }, { name = "b", type = "&Vec3" }]
result = "f32"
"#;
    let inline_desc = generate_from_toml(inline_spec, &dir, &[], &[]).unwrap();
    assert_eq!(inline_desc.layouts.len(), 1);
    assert_eq!(inline_desc.layouts[0].size, 12);

    // Bad specs rejected.
    let bad_ptr = inline_spec.replace("type = \"&Vec3\"", "type = \"ptr\"");
    assert!(generate_from_toml(&bad_ptr, &dir, &[], &[]).is_err());

    let bad_ret = inline_spec.replace("result = \"f32\"", "result = \"str\"");
    assert!(generate_from_toml(&bad_ret, &dir, &[], &[]).is_err());

    let bad_doc = inline_spec.replace("doc = \"Dot product.\"", "doc = \"   \"");
    assert!(generate_from_toml(&bad_doc, &dir, &[], &[]).is_err());

    let bad_path = format!(
        "{inline_spec}\n[[platform]]\ntarget = \"x86_64-unknown-linux-gnu\"\nexternal = \"../evil.so\"\nfile = \"{}\"\n",
        ctor_so.display()
    );
    assert!(generate_from_toml(&bad_path, &dir, &[], &[]).is_err());

    let missing_layout = inline_spec.replace("name = \"Vec3\"", "name = \"Other\"");
    assert!(generate_from_toml(&missing_layout, &dir, &[], &[]).is_err());

    // Merging incompatible schemas fails.
    assert!(merge_json(&[embedded.to_json(), inline_desc.to_json()]).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

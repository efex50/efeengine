//! Native verification for the committed browser mod-sides package (`tests/web/mod_sides.efmod`).
//!
//! Regenerate the committed package with:
//!
//!   cargo run --offline -p efescript -- pack examples/native_mod/mods/mod_sides \
//!     --api examples/native_mod/mods/mod_sides/test.efapi \
//!     -o examples/native_mod/tests/web/mod_sides.efmod
//!
//! (If `test.efapi` itself ever changes, run with `EFE_BLESS=1` first.)

#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;

use efeengine_core::efa::asm::FsSource;
use efeengine_core::efa::mod_folder::{BuildLimits, build_mod};
use efemod::Package;
use native_mod::mod_sides::{ModSidesReport, run_mod_sides_bytes, test_api_index};

const REGEN_CMD: &str = "cargo run --offline -p efescript -- pack examples/native_mod/mods/mod_sides \
--api examples/native_mod/mods/mod_sides/test.efapi -o examples/native_mod/tests/web/mod_sides.efmod";

#[test]
fn committed_mod_sides_efmod_is_up_to_date_and_matches_expected_counters() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let efapi_path = manifest_dir.join("mods/mod_sides/test.efapi");
    let pkg_path = manifest_dir.join("tests/web/mod_sides.efmod");
    let bless = std::env::var_os("EFE_BLESS").is_some();

    let api = test_api_index().expect("build test api index");
    let fresh_api = api.to_json();
    if bless {
        std::fs::write(&efapi_path, &fresh_api).expect("write test.efapi");
    } else {
        let committed_api = std::fs::read_to_string(&efapi_path).expect("read committed test.efapi");
        assert_eq!(committed_api, fresh_api, "examples/native_mod/mods/mod_sides/test.efapi is out of date");
    }

    let mod_dir = manifest_dir.join("mods/mod_sides");
    let src = FsSource::with_prefix(&mod_dir, "");
    let built = build_mod(&src, Some(&api), &[], &BuildLimits::default()).expect("build mod_sides");
    let fresh_pkg =
        Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).expect("pack mod_sides");
    if bless {
        std::fs::write(&pkg_path, &fresh_pkg).expect("write mod_sides.efmod");
    }
    let committed_pkg = std::fs::read(&pkg_path).expect("read committed mod_sides.efmod");
    assert_eq!(
        committed_pkg.as_slice(),
        fresh_pkg.as_slice(),
        "examples/native_mod/tests/web/mod_sides.efmod is out of date; regenerate with:\n{REGEN_CMD}"
    );

    let report = run_mod_sides_bytes(&committed_pkg).expect("run mod_sides package");
    assert_eq!(report, ModSidesReport { server: [10, 0, 10, 10], client: [0, 10, 10, 10], none: [10, 10, 10, 10] });
}

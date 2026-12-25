//! The importer over raw bytes, with the limits of untrusted content.
//!
//!   cargo +nightly fuzz run import_glb corpus/import_glb seeds -- -max_len=65536 -dict=gltf.dict

#![no_main]

use efeengine_render3d::{ImportLimits, import_glb};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = import_glb(data, &ImportLimits::untrusted());
});

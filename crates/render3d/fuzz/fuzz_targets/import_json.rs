//! The importer behind a container that is always well formed, so that mutations reach the
//! document and the buffer: two bytes of JSON length, the JSON, then the BIN chunk.
//!
//!   cargo +nightly fuzz run import_json corpus/import_json -- -max_len=65536 -dict=gltf.dict

#![no_main]

use efeengine_render3d::fixtures::glb_container;
use efeengine_render3d::{ImportLimits, import_glb};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((len, rest)) = data.split_first_chunk::<2>() else { return };
    let (json, bin) = rest.split_at(usize::from(u16::from_le_bytes(*len)).min(rest.len()));
    let Ok(json) = std::str::from_utf8(json) else { return };
    let _ = import_glb(&glb_container(json, bin), &ImportLimits::untrusted());
});

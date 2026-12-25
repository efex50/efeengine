#![no_main]
//! `.efapi` text: parsing never panics, and an accepted index survives writing and re-reading.

use efevm::ApiIndex;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let Ok(index) = ApiIndex::from_json(text) else { return };
    let written = index.to_json();
    let again = ApiIndex::from_json(&written).expect("a written index does not read back");
    assert_eq!(again.to_json(), written);
    assert_eq!(again.hash(), index.hash());
    let _ = ApiIndex::merge(&[&index, &again]);
});

//! The navigation crate's fixed 3D scene, baked in the demo so a browser can compare its hashes
//! with the native ones.

#[cfg(any(test, target_arch = "wasm32"))]
fn hashes() -> String {
    efeengine_navigation::bake::ground3d::reference::reference_hashes().expect("bake 3d reference scene")
}

#[cfg(target_arch = "wasm32")]
#[efeengine_core::wasm_bindgen::prelude::wasm_bindgen(wasm_bindgen = efeengine_core::wasm_bindgen)]
/// Bake the 3D reference scene and return `"<input hash>:<asset hash>"` in hex for the browser fixture.
pub fn ground3d_reference_hashes() -> String {
    hashes()
}

#[test]
fn ground3d_reference_hashes_match_browser_fixture() {
    let expected = efeengine_navigation::bake::ground3d::reference::REFERENCE_HASHES;
    assert_eq!(hashes(), expected);
    assert!(include_str!("../tests/browser.html").contains(expected), "update the hashes in tests/browser.html");
}

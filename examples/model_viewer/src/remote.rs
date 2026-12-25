//! The model that is fetched at run time, through the game's asset store: a stream from the server
//! in a browser, a file natively. It sits on the crate and turns with the rest.

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_platform::fs::{self, AssetStore, Key};
use efeengine_render3d::{AssetState, Assets3D};

/// Tells the page's `main.js` to set up the platform's stores before the game starts.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(js_name = efeNeedsPlatform)]
pub fn needs_platform() {}

/// Above the crate.
pub const PLACE: [f32; 3] = [0.0, 1.15, 0.0];

/// Resource: the fetched model.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub model: MeshHandle,
    pub key: String,
    reported: bool,
}

/// The game's own assets: below the page in a browser, below this example's folder natively.
fn store() -> Result<Arc<dyn AssetStore>, String> {
    #[cfg(target_arch = "wasm32")]
    let root = None;
    #[cfg(not(target_arch = "wasm32"))]
    let root = Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
    Ok(fs::mount("model_viewer", root).map_err(|e| e.to_string())?.assets)
}

/// Ask for `key`. `None` if there is nothing to ask or nowhere to ask it from, said in the log.
pub fn request(assets: &mut Assets3D, key: &str) -> Option<Fetched> {
    if key.is_empty() {
        return None;
    }
    let requested = store().and_then(|store| {
        let parsed = Key::parse(key).map_err(|e| e.to_string())?;
        assets.request_glb(store, parsed).map_err(|e| e.to_string())
    });
    match requested {
        Ok(model) => Some(Fetched { model, key: key.to_owned(), reported: false }),
        Err(error) => {
            global_error(&format!("[model_viewer] {key}: {error}"));
            None
        }
    }
}

pub fn state_line(assets: Option<&Assets3D>, fetched: Option<&Fetched>) -> String {
    let Some(fetched) = fetched else { return "Fetched: nothing".into() };
    match assets.and_then(|a| a.state(fetched.model)) {
        Some(AssetState::Ready { .. }) => "Fetched: ready".into(),
        Some(AssetState::Loading) => "Fetched: loading".into(),
        Some(AssetState::Failed(error)) => format!("Fetched: failed, {error}"),
        None => "Fetched: nothing".into(),
    }
}

/// Say once how the request ended.
pub fn report(cx: &mut Ctx<'_>) {
    if cx.resources.get::<Fetched>().is_none_or(|f| f.reported) {
        return;
    }
    let line = {
        let fetched = cx.resources.get::<Fetched>();
        let assets = cx.resources.get::<Assets3D>();
        state_line(assets.as_deref(), fetched.as_deref())
    };
    if line.ends_with("loading") {
        return;
    }
    let time = cx.time.elapsed();
    if let Some(fetched) = cx.resources.get_mut::<Fetched>() {
        fetched.reported = true;
        global_info(&format!("[model_viewer] {line} ({}) at {time:.2} s", fetched.key));
    }
}

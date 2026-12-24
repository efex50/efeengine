//! The exports the web page hands files to (templates/web/mods.js).

use std::sync::{Mutex, MutexGuard, TryLockError};

use efeengine_core::ecs::EngineCommands;
use efeengine_platform::{Completer, Error, ErrorKind, Request};
use wasm_bindgen::prelude::{JsValue, wasm_bindgen};
use wasm_bindgen_futures::spawn_local;

use crate::mods::{ModOrigin, Mods, import_mod};

struct Upload {
    name: String,
    bytes: Vec<u8>,
    done: Completer<String>,
}

static MODS: Mutex<Option<Mods>> = Mutex::new(None);
static UPLOADS: Mutex<Vec<Upload>> = Mutex::new(Vec::new());

/// Never waits with `Atomics.wait`, which throws on the browser main thread.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

pub(crate) fn enable(mods: Mods) {
    *lock(&MODS) = Some(mods);
}

pub(crate) fn run_imports(commands: &mut EngineCommands) {
    for upload in std::mem::take(&mut *lock(&UPLOADS)) {
        commands.engine_task(move |engine| match import_mod(engine, &upload.bytes, &upload.name) {
            Ok(import) => spawn_local(async move {
                let result = import.stored.await.map(|()| import.id);
                upload.done.complete(result);
            }),
            Err(e) => upload.done.complete(Err(e)),
        });
    }
}

fn mods() -> Result<Mods, JsValue> {
    lock(&MODS).clone().ok_or_else(|| JsValue::from_str("this game takes no mods"))
}

fn to_js(e: Error) -> JsValue {
    let message = if e.kind == ErrorKind::Cancelled { "the game stopped".into() } else { e.message };
    JsValue::from_str(&message)
}

/// True once the running game called `add_mods`.
#[wasm_bindgen(js_name = efeModsEnabled)]
pub fn enabled() -> bool {
    lock(&MODS).is_some()
}

/// Imports a package; resolves with the mod id once it is stored, rejects with the reason.
#[wasm_bindgen(js_name = efeImportMod)]
pub async fn import(name: String, bytes: Vec<u8>) -> Result<String, JsValue> {
    mods()?;
    let (done, result) = Request::pending();
    lock(&UPLOADS).push(Upload { name, bytes, done });
    result.await.map_err(to_js)
}

/// `[{id, version, user, enabled, problem}]`.
#[wasm_bindgen(js_name = efeListMods)]
pub fn list() -> Result<js_sys::Array, JsValue> {
    let out = js_sys::Array::new();
    for info in mods()?.list().map_err(to_js)? {
        let item = js_sys::Object::new();
        let set = |name: &str, value: JsValue| drop(js_sys::Reflect::set(&item, &name.into(), &value));
        set("id", info.id.into());
        set("version", info.version.into());
        set("user", (info.origin == ModOrigin::User).into());
        set("enabled", info.enabled.into());
        set("problem", info.problem.into());
        out.push(&item);
    }
    Ok(out)
}

/// Deletes an imported mod; resolves once stored.
#[wasm_bindgen(js_name = efeRemoveMod)]
pub async fn remove(id: String) -> Result<(), JsValue> {
    mods()?.remove(&id).map_err(to_js)?.await.map_err(to_js)
}

#[wasm_bindgen(js_name = efeSetModEnabled)]
pub async fn set_enabled(id: String, enabled: bool) -> Result<(), JsValue> {
    mods()?.set_enabled(&id, enabled).map_err(to_js)?.await.map_err(to_js)
}

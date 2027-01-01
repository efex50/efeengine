//! A launcher uses inspection and store APIs without constructing an engine.

use std::path::{Path, PathBuf};

use efeengine_core::efemod::{ModInspection, native::LibraryLocation};
use efeengine_core::mods::consent_request::{Choice, ConsentRequest, consent_plain_text};
use efeengine_core::mods::consent_store::ConsentStore;

use crate::{GAME, context, inspect};

const MAX_INPUT: u64 = 256 * 1024 * 1024;

/// Explicit per-player location, shared between the launcher and the game.
pub fn store_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("EFE_CONSENT_STORE") {
        return Ok(path.into());
    }
    Ok(efeengine_platform::fs::native::data_dir(GAME).map_err(|e| e.to_string())?.join("config").join("mod-consent.json"))
}

/// Inspects one package using the launcher's actual host profile.
pub fn review(path: &Path, store: &ConsentStore) -> Result<ConsentRequest, String> {
    let bytes = read(path)?;
    let inspection = inspect(&bytes)?;
    let source = path.file_name().and_then(|name| name.to_str()).unwrap_or(GAME);
    store.request(&inspection, context(source, true)).map_err(|e| e.to_string())
}

/// Lists packages in a stable order without opening any libraries.
pub fn packages(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "efmod") && entry.file_type().map_err(|e| e.to_string())?.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Inspects every package. A damaged one gives a message and does not hide the others.
pub fn review_all(paths: Vec<PathBuf>, store: &ConsentStore) -> (Vec<(PathBuf, ConsentRequest)>, Vec<String>) {
    let (mut requests, mut refused) = (Vec::new(), Vec::new());
    for path in paths {
        match review(&path, store) {
            Ok(request) => requests.push((path, request)),
            Err(error) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                refused.push(consent_plain_text(&format!("{name}: {error}")));
            }
        }
    }
    (requests, refused)
}

/// Records the player's choice after checking the package again.
pub fn answer(path: &Path, store_path: &Path, store: &mut ConsentStore, request: &ConsentRequest, choice: Choice) -> Result<(), String> {
    let current = read(path)?;
    let library = if matches!(choice, Choice::Native(_)) { external_library(path, &inspect(&current)?)? } else { None };
    let decision = request.answer(choice, &current, &context("Local package", true), library.as_deref()).map_err(|e| e.to_string())?;
    if let Some(parent) = store_path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    store.save_file(store_path, decision).map_err(|e| e.to_string())
}

pub(super) fn read(path: &Path) -> Result<efeengine_platform::Bytes, String> {
    efeengine_platform::fs::native::read(path, MAX_INPUT).map_err(|e| e.to_string())
}

pub(super) fn external_library(path: &Path, inspection: &ModInspection) -> Result<Option<efeengine_platform::Bytes>, String> {
    let Some(platform) = inspection.native.as_ref().and_then(|native| native.platform(efe_native_host::host_target().ok()?)) else {
        return Ok(None);
    };
    match &platform.library {
        LibraryLocation::Embedded { .. } => Ok(None),
        LibraryLocation::External { file } => read(&path.with_file_name(file)).map(Some),
    }
}

/// Prints only sanitized requests. The process constructs no window, engine, or mod instance.
pub fn print_requests(folder: &Path) -> Result<(), String> {
    let mut store = ConsentStore::new(GAME);
    if let Err(error) = store.load_file(&store_path()?) {
        eprintln!("{error}");
    }
    let (requests, refused) = review_all(packages(folder)?, &store);
    for message in refused {
        eprintln!("{message}");
    }
    let requests: Vec<_> = requests.into_iter().map(|(_, request)| request).collect();
    println!("{}", serde_json::to_string_pretty(&requests).map_err(|e| e.to_string())?);
    Ok(())
}

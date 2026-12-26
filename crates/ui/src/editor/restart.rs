//! The in-game editor's "Rebuild & Restart" (docs/SCENES.md S4.2, docs/IN_GAME_EDITOR.md):
//! native only (`#[cfg(not(target_arch = "wasm32"))]`). A toolbar button saves the world as a
//! restart snapshot plus an [`EditorRestoreState`] sidecar, builds the package on a background
//! thread (streaming the log into the editor's message line), and on success starts the new game
//! binary with `EFE_RESTORE_SNAPSHOT` + `EFE_EDITOR_START=edit` and exits this process. On failure
//! the editor keeps running and reports the error.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, channel};

use efeengine_core::prelude::*;
use efeengine_platform::{env, fs::native, process, thread};
use efeengine_project::build::{CommandSpec, build_command, game_binary, run_build, snapshot_file, target_dir, with_restore};
use serde::{Deserialize, Serialize};

use super::edit;
use super::viewport::{self, ViewportRt};
use super::{EditorMode, EditorSelection, EditorState, EditorView};

const MAX_SIDECAR_BYTES: u64 = 1 << 20;

/// The editor mode as written to the restart sidecar (serde-friendly; [`EditorMode`] is not).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RestoreMode {
    #[default]
    Edit,
    Play,
    Paused,
}

impl From<EditorMode> for RestoreMode {
    fn from(m: EditorMode) -> Self {
        match m {
            EditorMode::Edit => RestoreMode::Edit,
            EditorMode::Play => RestoreMode::Play,
            EditorMode::Paused => RestoreMode::Paused,
        }
    }
}

impl From<RestoreMode> for EditorMode {
    fn from(m: RestoreMode) -> Self {
        match m {
            RestoreMode::Edit => EditorMode::Edit,
            RestoreMode::Play => EditorMode::Play,
            RestoreMode::Paused => EditorMode::Paused,
        }
    }
}

/// The editor state saved next to the restart snapshot and read back on the next run: the editor
/// camera (position and zoom), the selection (by `EditorId`), the mode and the layout (detached /
/// window). The world itself travels in the restart snapshot; this sidecar only carries the tool's
/// own state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorRestoreState {
    /// Editor camera position (x, y) and zoom (pixels per world unit).
    pub camera: (f32, f32, f32),
    /// The selected entity's `EditorId`.
    pub selected: Option<u64>,
    pub mode: RestoreMode,
    /// Layout B (the separate editor window) vs layout A.
    pub detached: bool,
    /// The editor window size in layout B (0 while attached).
    pub window_size: (u32, u32),
}

impl EditorRestoreState {
    /// The state of the running editor.
    pub fn capture(e: &Engine) -> Self {
        let camera = e.resources().get::<ViewportRt>().map_or((0.0, 0.0, 1.0), |rt| (rt.cam.0.x, rt.cam.0.y, rt.cam.1));
        let selected = e.resources().get::<EditorSelection>().and_then(|s| s.editor_id);
        let mode = e.resources().get::<EditorState>().map_or(EditorMode::Edit, |s| s.mode);
        let view = e.resources().get::<EditorView>().map(|v| (*v).clone()).unwrap_or_default();
        EditorRestoreState { camera, selected, mode: mode.into(), detached: view.detached, window_size: view.window_size }
    }

    pub fn to_ron(self) -> String {
        let cfg = ron::ser::PrettyConfig::new().struct_names(true);
        ron::ser::to_string_pretty(&self, cfg).expect("an editor restore state always serialises") + "\n"
    }

    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str(text).map_err(|e| e.to_string())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        native::write_atomic(path, (*self).to_ron().as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Reads the sidecar back; a missing or broken file is `None` (the editor starts fresh).
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = native::read(path, MAX_SIDECAR_BYTES).ok()?;
        Self::from_ron(std::str::from_utf8(&bytes).ok()?).ok()
    }
}

/// The sidecar file: next to the restart snapshot (`target/efe-restart.ron`).
pub fn editor_state_file(project_dir: &Path) -> PathBuf {
    project_dir.join("target/efe-restart.editor.ron")
}

/// The package and workspace the "Rebuild & Restart" button builds. A resource, inserted only on
/// native when [`super::EditorPlugin::rebuild_package`] is set.
#[derive(Clone, Debug)]
pub(super) struct RestartConfig {
    pub package: String,
    pub workspace_root: PathBuf,
}

/// What the background build thread sends back to the editor.
enum RestartEvent {
    Line(String),
    Finished { code: Option<i32> },
}

/// Runtime of the rebuild: the receiver from the build thread while one is running. A resource.
/// The receiver is behind a `Mutex` so the resource is `Send + Sync` (`std::sync::mpsc::Receiver`
/// is `Send` but not `Sync`).
#[derive(Default)]
pub(super) struct RestartRt {
    rx: Mutex<Option<Receiver<RestartEvent>>>,
    building: bool,
}

/// Writes the restart snapshot and the editor state sidecar (used by [`begin`], split out so it
/// is testable without spawning a build thread).
fn write_restart_files(e: &Engine, cfg: &RestartConfig) -> Result<(), String> {
    let snap = e.restart_snapshot();
    let snap_path = snapshot_file(&cfg.workspace_root);
    if let Some(parent) = snap_path.parent() {
        native::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    native::write_atomic(&snap_path, snap.to_ron().as_bytes()).map_err(|e| format!("{}: {e}", snap_path.display()))?;
    let state = EditorRestoreState::capture(e);
    state.save(&editor_state_file(&cfg.workspace_root))?;
    Ok(())
}

/// The "Rebuild & Restart" button: snapshot, build on a background thread, then restart.
pub(crate) fn begin(e: &mut Engine) {
    let Some(cfg) = e.resources().get::<RestartConfig>().map(|c| (*c).clone()) else {
        return edit::say(e, "Rebuild & Restart: no package is configured", true);
    };
    if e.resources().get::<RestartRt>().is_some_and(|rt| rt.building) {
        return edit::say(e, "Rebuild & Restart: a build is already running", true);
    }
    if let Err(err) = write_restart_files(e, &cfg) {
        return edit::say(e, format!("Rebuild & Restart: {err}"), true);
    }
    let build = build_command(&cfg.workspace_root, &cfg.package, false);
    let (tx, rx) = channel();
    let spawned = thread::spawn_named("efe-rebuild", move || {
        let cancel = AtomicBool::new(false);
        let result = run_build(&build, &cancel, |line| {
            let _ = tx.send(RestartEvent::Line(line));
        });
        let code = match result {
            Ok(code) => code,
            Err(e) => {
                let _ = tx.send(RestartEvent::Line(e));
                None
            }
        };
        let _ = tx.send(RestartEvent::Finished { code });
    });
    if let Err(err) = spawned {
        return edit::say(e, format!("Rebuild & Restart: {err}"), true);
    }
    if let Some(rt) = e.resources_mut().get_mut::<RestartRt>() {
        *rt.rx.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
        rt.building = true;
    }
    edit::say(e, format!("Rebuild & Restart: building {} ...", cfg.package), false);
}

/// Starts the freshly built game binary (with `EFE_RESTORE_SNAPSHOT` and `EFE_EDITOR_START=edit`),
/// detached so it survives this process's exit.
fn spawn_new_game(cfg: &RestartConfig) -> Result<(), String> {
    let target = target_dir(&cfg.workspace_root, env::var("CARGO_TARGET_DIR").ok().flatten().as_deref());
    let mut spec = CommandSpec {
        program: game_binary(&target, false, &cfg.package).to_string_lossy().into_owned(),
        args: Vec::new(),
        cwd: cfg.workspace_root.clone(),
        env: vec![("EFE_EDITOR_START".into(), "edit".into())],
    };
    spec = with_restore(spec, &snapshot_file(&cfg.workspace_root));
    let mut command = process::command(spec.program.as_ref());
    command.args(&spec.args).current_dir(&spec.cwd).envs(spec.env.iter().map(|(k, v)| (k, v)));
    command.spawn().map(|_| ()).map_err(|e| format!("could not start {}: {e}", spec.program))
}

/// Polls the build thread once per frame: streams lines into the message area, and on success
/// spawns the new game and exits; on failure it reports and keeps the editor running.
pub(super) fn poll(cx: &mut Ctx) {
    let Some(rt) = cx.resources.get_mut::<RestartRt>() else { return };
    let mut lines = Vec::new();
    let mut finished = false;
    let mut code = None;
    {
        let mut guard = rt.rx.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rx) = guard.as_ref() {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    RestartEvent::Line(l) => lines.push(l),
                    RestartEvent::Finished { code: c } => {
                        finished = true;
                        code = c;
                    }
                }
            }
            if finished {
                *guard = None;
            }
        }
    }
    if finished {
        rt.building = false;
    }
    for l in lines {
        cx.commands.engine_task(move |e| edit::say(e, l, false));
    }
    if !finished {
        return;
    }
    match code {
        Some(0) => {
            let Some(cfg) = cx.resources.get::<RestartConfig>().map(|c| (*c).clone()) else { return };
            match spawn_new_game(&cfg) {
                Ok(()) => process::exit(0),
                Err(err) => {
                    cx.commands
                        .engine_task(move |e| edit::say(e, format!("Rebuild succeeded but the new game could not start: {err}"), true));
                }
            }
        }
        _ => {
            let msg = match code {
                Some(c) => format!("Rebuild failed (exit code {c}); the editor is still running"),
                None => "Rebuild was stopped; the editor is still running".to_string(),
            };
            cx.commands.engine_task(move |e| edit::say(e, msg, true));
        }
    }
}

/// Reads the sidecar back at startup: restores the camera and the selection (by `EditorId`, the
/// entity is re-resolved once the restart snapshot is restored) and, unless `EFE_EDITOR_START=edit`
/// overrides it, returns the mode it stored. `None` without a sidecar.
pub(crate) fn restore_and_mode(cx: &mut Ctx) -> Option<EditorMode> {
    let cfg = cx.resources.get::<RestartConfig>().map(|c| (*c).clone())?;
    let state = EditorRestoreState::load(&editor_state_file(&cfg.workspace_root))?;
    if let Some(rt) = cx.resources.get_mut::<ViewportRt>() {
        rt.cam = (Vec2::new(state.camera.0, state.camera.1), state.camera.2);
        rt.home = rt.cam;
    }
    if let Some(s) = cx.resources.get_mut::<EditorSelection>() {
        s.editor_id = state.selected;
        s.entity = None;
    }
    if state.detached {
        cx.commands.engine_task(|e| viewport::set_detached(e, true));
    }
    if env::var_os("EFE_EDITOR_START").ok().flatten().is_some_and(|v| v == "edit") {
        Some(EditorMode::Edit)
    } else {
        Some(state.mode.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_restore_state_round_trips_through_ron() {
        let state = EditorRestoreState {
            camera: (12.5, -3.0, 2.0),
            selected: Some(7),
            mode: RestoreMode::Play,
            detached: true,
            window_size: (1100, 720),
        };
        let back = EditorRestoreState::from_ron(&state.to_ron()).unwrap();
        assert_eq!(back, state, "camera, selection, mode and layout survive a RON round trip");
    }

    #[test]
    fn editor_restore_state_save_and_load_survive_the_file() {
        let dir = std::env::temp_dir().join(format!("efe_restore_state_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.ron");
        let state = EditorRestoreState {
            camera: (1.0, 2.0, 3.0),
            selected: Some(4),
            mode: RestoreMode::Edit,
            detached: false,
            window_size: (0, 0),
        };
        state.save(&path).unwrap();
        assert_eq!(EditorRestoreState::load(&path), Some(state));
        assert_eq!(EditorRestoreState::load(&dir.join("missing.ron")), None);
        assert_eq!(EditorRestoreState::load(&dir), None, "a directory is not a sidecar");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restore_mode_maps_editor_modes_both_ways() {
        for m in [EditorMode::Edit, EditorMode::Play, EditorMode::Paused] {
            assert_eq!(EditorMode::from(RestoreMode::from(m)), m);
        }
        assert_eq!(RestoreMode::default(), RestoreMode::Edit);
    }

    #[test]
    fn the_sidecar_sits_next_to_the_snapshot() {
        assert_eq!(editor_state_file(std::path::Path::new("/p")), std::path::Path::new("/p/target/efe-restart.editor.ron"));
    }
}

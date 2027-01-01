//! Script and mod access to video playback (step V.8): the `video` host namespace, the
//! `video.finished` and `video.skipped` script events, and per-module player ownership & limits.
//!
//! # Why a queue
//!
//! Scripts run in parallel lanes without direct access to engine resources; [`crate::player::Videos`] and the
//! video backend live on the main thread. Host functions validate arguments and ownership against
//! [`VideoScripts`] synchronously and queue operations; [`pump`] applies them on the main thread
//! in `(module, call_order)` order so results are independent of lane scheduling.
//!
//! # Handles and textures
//!
//! `video.play(path, looping)` returns a positive `i64` handle unique across modules
//! (`((module_id + 1) << 32) | local`) or a negative status (`-STATUS_*`). `video.texture(player)`
//! returns `0` until the next `pump` creates the underlying player and allocates its
//! [`efeengine_core::prelude::TextureHandle`], after which it returns `TextureHandle.id`.
//!
//! # Ownership and assets
//!
//! * A **mod** (limited to a grant) can load videos from its own package assets (`.webm` files
//!   captured by the plugin's [`efeengine_core::mods::AssetHandler`]) or assets registered by the game via
//!   [`VideoScripts::add_asset`]. It never accesses the host filesystem, is capped at
//!   [`VideoScripts::set_mod_player_limit`] active players (default 8) and at 256 queued
//!   operations per frame (`play`, `pause`, `resume`, `seek`, `stop`; `texture` is a query and
//!   does not count; a refused call does not use up the quota), and can only control
//!   (`texture`, `pause`, `resume`, `seek`, `stop`) players it started. A handle of another
//!   module is `STATUS_BAD_HANDLE`, exactly like one that does not exist, so a mod cannot probe
//!   for other modules' players.
//! * A **game script** (trusted) can also load relative/native paths on non-wasm targets (at most 512 MiB a file), has no
//!   player or operation limit, and can control any active script player.
//! * Paths are at most 256 bytes, non-empty, without NUL; seek times are finite and `>= 0`
//!   (`STATUS_BAD_ARG`). There are no volume arguments: sound goes through the audio crate.
//!
//! # `video.skip` and `video.skipped`
//!
//! `video.skip(player)` stops the player like `stop` (the handle is invalid straight away and the
//! player slot is free) but the host then reports it as skipped: the owner gets `video.skipped`
//! (payload [`SKIPPED_STRUCT`], host-only, owner only) once the skip has been applied, and
//! never `video.finished` for that player. It follows the `stop` rules: ownership (a foreign or
//! unknown handle is `STATUS_BAD_HANDLE`), one queued operation per call against the per-frame cap,
//! and a refused call uses no quota.
//!
//! # `video.finished`
//!
//! Registered host-only (scripts cannot send it) and delivered with
//! [`efeengine_core::prelude::Ctx::send_script_event_to`] to the module that owns the player only; other modules and Rust
//! systems (`Ctx::script_events`) never see it.

mod register;
mod state;
#[cfg(test)]
mod tests;

pub use register::VideoScripts;
pub(crate) use register::{pump, register};
pub use state::{
    FINISHED_STRUCT, NS, OWNER, SKIPPED_STRUCT, STATUS_BAD_ARG, STATUS_BAD_HANDLE, STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_FOUND,
    STATUS_OK, Violation,
};

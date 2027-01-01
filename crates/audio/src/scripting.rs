//! Script and mod access to audio (step A.7): the `audio` host namespace, the `audio.finished`
//! script event, and per-module voice ownership and limits.
//!
//! # Why a queue
//!
//! Scripts run in parallel lanes without access to engine resources; [`crate::audio::Audio`] and [`crate::clip::Clips`] live
//! on the main thread. Host functions validate arguments, policy and ownership against
//! [`AudioScripts`] synchronously and queue operations; [`pump`] (a `PostUpdate` system added by
//! [`AudioPlugin`](crate::AudioPlugin)) applies them on the main thread in `(module, call order)`
//! order, so the result does not depend on how the lanes were scheduled. A control operation on a
//! voice that another module is about to start in the same frame (a trusted script controlling a
//! mod's voice) is applied after the rest of the queue.
//!
//! # Functions
//!
//! Functions that create a voice return its handle (`> 0`) or `-status`; all others return a
//! status (`i32`, `0` is ok).
//!
//! | function | result |
//! |---|---|
//! | `play(path: str, volume: f32, bus: str)` | `i64` voice |
//! | `play_tagged(path: str, volume: f32, bus: str, tag: str)` | `i64` voice |
//! | `stop(voice)`, `pause(voice)`, `resume(voice)` | status |
//! | `set_volume(voice, volume: f32)`, `set_pan(voice, pan: f32)` | status |
//! | `fade(voice, to: f32, secs: f32)`, `set_looping(voice, on: bool)` | status |
//! | `set_bus_volume(bus: str, volume: f32)` | status |
//! | `set_bus_lowpass(bus: str, cutoff: f32, q: f32, mix: f32)` | status |
//! | `set_bus_reverb(bus: str, room: f32, damping: f32, mix: f32)` | status |
//! | `clear_bus_effect(bus: str)` | status |
//! | `set_position(voice, x: f32, y: f32)` | status |
//! | `set_position_3d(voice, x: f32, y: f32, z: f32)` | status |
//! | `stop_tag(tag)`, `pause_tag(tag)`, `resume_tag(tag)`, `set_tag_volume(tag, volume: f32)` | status |
//!
//! (The VM has no overloads, so the tagged `play` is its own function.)
//!
//! # Status codes
//!
//! * [`STATUS_OK`] (0).
//! * [`STATUS_BAD_HANDLE`] (1): the voice is unknown, finished, or not the caller's. A mod never
//!   learns whether another module's handle exists: a foreign handle is `BAD_HANDLE` for it.
//! * [`STATUS_NOT_FOUND`] (2): the path is not an asset the caller may use.
//! * [`STATUS_LIMIT`] (3): the voice limit, the tag limit, or the per-frame operation cap.
//! * [`STATUS_DENIED`] (4): policy: a bus a mod may not use, a bus volume a mod may not set,
//!   `notify` without permission.
//! * [`STATUS_BAD_ARG`] (5): empty or too long path or tag, NaN or infinite number, an unknown
//!   bus name for a mod.
//! * [`STATUS_BAD_CLIP`] (6): the asset is not decodable audio.
//!
//! # Handles
//!
//! `((module_id + 1) << 32) | local`, with `local` strictly increasing per module and never reused.
//! A voice slot is reserved when `play` is called (the record exists at once) and counted until the
//! mixer reports the voice finished, so a stop frees the slot one frame later.
//!
//! # Ownership and limits
//!
//! * A **mod** controls only its own voices, has at most
//!   [`AudioScripts::set_mod_voice_limit`] active voices (default 8; per name with
//!   [`set_mod_voice_limit_for`](AudioScripts::set_mod_voice_limit_for)), at most 256 queued
//!   operations per frame, and at most 8 distinct tags. Its volumes are clamped to `0..=1`.
//! * A **game script** (a module that is not a mod) may control any script voice, has no limits,
//!   and may set volumes up to `4`.
//! * Positions are clamped to `-1e6..=1e6`.
//! * Pan is clamped to `-1..=1`, fade seconds to `0..=60`. Non-finite numbers are `BAD_ARG`.
//!
//! # Buses
//!
//! Names: `master`, `music`, `sfx`, `voice`, `ui`, `notify`. A mod may play on `music`, `sfx`,
//! `voice`, `ui`; `notify` (audible in the background) only after
//! [`AudioScripts::allow_mod_notify`]; `master` is `DENIED`; any other name is `BAD_ARG`.
//! A game script may use any name (`Bus::new(name)`, so game-defined buses work).
//! `set_bus_volume` is `DENIED` for mods unless [`AudioScripts::allow_mod_bus_volume`], and always
//! for `master`; game scripts may always use it.
//!
//! # Bus effects
//!
//! `set_bus_lowpass`, `set_bus_reverb` and `clear_bus_effect` drive the per-bus effect slot
//! (`effects.rs`). Calling a setter again with the same kind glides the parameters (no click, no
//! new allocation), so a script may call it every frame; another kind replaces the effect with a
//! crossfade. The rules are those of `set_bus_volume`: a mod needs
//! [`AudioScripts::allow_mod_bus_volume`] (else `DENIED`), `master` is `DENIED`, `notify` is `DENIED`
//! for mods (even with `allow_mod_notify`), an unknown bus name is `BAD_ARG`; game scripts may use
//! any bus, master included. A non-finite number is `BAD_ARG`; cutoff (20..20000 Hz), q (0.1..20),
//! mix, room and damping (0..1) are clamped. Each call counts toward the 256 operations per frame.
//!
//! # Positional audio
//!
//! `set_position(voice, x, y)` makes the caller's own voice positional (world units, clamped to
//! +-1e6, non-finite is `BAD_ARG`): the game's listener (`AudioListener` entity, else the active 2D
//! camera) and distance model (`Audio::set_default_spatial`) turn it into a ramped pan and gain that
//! stack on `set_volume` / `set_pan`. Call it again to move the voice. A foreign or finished handle
//! is `BAD_HANDLE` for a mod (a trusted script may position any script voice); one operation of the
//! per-frame quota. Mods cannot change the distance model.
//!
//! # Tags
//!
//! For a mod the tag `x` becomes the mixer tag `mod:<module name>:x`, so `stop_tag` and friends
//! only reach the mod's own voices and two mods may use the same word. A game script's tag is the
//! plain `x`. The mixer never releases a tag entry once `set_tag_volume` created it (its table
//! holds [`MAX_TAGS`](crate::mixer::MAX_TAGS) tags for the whole game), hence the limit of 8
//! distinct tags per mod.
//!
//! # Assets and paths
//!
//! * A mod's `*.ogg` / `*.opus` package assets are checked when the mod loads (an undecodable file
//!   refuses the mod) and registered with [`crate::clip::Clips`]; `play` paths are the asset paths as the
//!   package lists them (relative to `assets/`, for example `"coin.ogg"`). Small clips (decoded
//!   size known and at most 2 MiB; at most 32 MiB per mod in total) are `Preload`ed, the rest
//!   streamed.
//! * Assets the game registers with [`AudioScripts::add_asset`] are available to everybody, after
//!   the mod's own assets. They are registered with `Clips` lazily by the pump, once per path.
//! * A game script may also read native files by path (not on wasm); they are cached by path
//!   in a registry of their own that mods never consult (a mod asking for such a path gets
//!   `NOT_FOUND`). A mod never touches the file system.
//! * An unknown path is `NOT_FOUND` at once; bytes that turn out not to decode make `play`
//!   return `BAD_CLIP` from then on (the first failure is only logged by the pump and frees the
//!   voice slot).
//!
//! # Events
//!
//! `audio.finished` (struct `AudioFinished { voice: i64 }`) is sent to the module that started the
//! voice (targeted delivery, readable next frame). It follows the mixer's `Finished`, so it fires
//! when the clip ends, when the script stops the voice, after a fade-out, and when the voice is
//! stolen. The event is host-only: a script that
//! sends `audio.finished` itself with `engine.events.send` traps. A voice that disappears because its module was unloaded sends nothing.

mod assets;
mod pump;
mod register;
mod state;
#[cfg(test)]
mod tests;

pub use assets::AudioScripts;
pub(crate) use assets::run;
#[cfg(test)]
pub(crate) use pump::apply;
pub(crate) use pump::pump;
pub(crate) use register::register;
pub use state::{
    FINISHED_STRUCT, NS, OWNER, STATUS_BAD_ARG, STATUS_BAD_CLIP, STATUS_BAD_HANDLE, STATUS_DENIED, STATUS_LIMIT, STATUS_NOT_FOUND,
    STATUS_OK, Violation,
};
pub(crate) use state::{Inner, MAX_POSITION, Op, Who};

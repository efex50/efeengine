//! Script and mod access to the UI (API.md section 9): the `ui` host namespace, the `ui.signal`
//! script event and the rules that keep a mod inside its own widgets.
//!
//! # Why a queue
//!
//! Scripts run in parallel lanes against a frozen snapshot of the world; the [`crate::tree::UiTree`] is a
//! resource and the backend lives on the main thread. So host functions never touch the tree.
//! They validate against a small shared table ([`UiScripts`]: one [`state::ModState`] per module) and
//! queue an operation; `ui_scripts_apply` (PostUpdate, `LATE + 15`) applies the queued operations
//! on the main thread, in module order and call order, so the result does not depend on how the
//! lanes were scheduled.
//!
//! # Handles
//!
//! A widget handle is an `i64` that is positive and unique across modules:
//! `((module id + 1) << 32) | local`. The tree's `WidgetId` never reaches a script. Creating
//! functions return the handle at once (the node exists after the frame's apply step) or a
//! negative status (`-STATUS_*`). Other functions return a status (0 = ok). A handle of another
//! module, a removed node or a made-up number is `STATUS_BAD_HANDLE`.
//!
//! # Who may do what
//!
//! * A **mod** (a module limited to a grant) owns `Owner::Mod(<mod name>)` nodes. Its layers and
//!   keys are prefixed `mod:<mod name>/`. It can change and remove only nodes it created. The
//!   game can expose a node as a **mount point** ([`UiScripts::expose`]): `ui.find(key)` then
//!   returns a handle that is good as a `parent` for creating widgets, and for nothing else. At
//!   most [`UiScripts::set_max_nodes`] nodes per mod (default 256), no modal layers unless the
//!   game allows them, and layer `z` inside a range (default `0..=100`).
//! * A **game script** (not a mod) is trusted: owner `Owner::Plugin("script:<name>")`, plain keys,
//!   no limits, and `ui.find` reaches every keyed node of the tree.
//! * Nodes of a mod are removed when the mod unloads (or is replaced by a reload).
//!
//! Violations never panic and never trap: the call returns a status, the first one of each kind
//! per module is logged, and [`UiScripts::violations`] keeps the last ones for tests.

mod apply;
mod nine;
mod register;
mod state;

pub use apply::UiScripts;
pub use nine::nine_flag;
pub(crate) use register::{add_systems, register};
pub use state::{
    NS, OWNER, SIGNAL_STRUCT, STATUS_BAD_ARG, STATUS_BAD_HANDLE, STATUS_DENIED, STATUS_LIMIT, STATUS_OK, STATUS_WRONG_KIND, Violation,
    signal_kind,
};

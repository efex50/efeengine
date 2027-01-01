//! The web backend: the [`crate::tree::UiTree`] as DOM elements under the `#ui` layer element (wasm32 only).
//! Design and consequences: `docs/ui/API.md` sections 5, 6, 10 and 12; the pure parts
//! (element mapping, class list, declarations, diff) are in [`crate::dom_plan`].
//!
//! - One element per node, found by the `data-efui-id` attribute (`WidgetId::to_bits`). Inline
//!   style = the resolved normal style; hover, pressed, focus and disabled come from the theme
//!   stylesheet (`<style id="efui-theme">`).
//! - One delegated listener per event type on the layer element (no closure per widget). The
//!   closures live in the backend and are removed again on drop.
//! - Only the DOM thread (main) touches this; the backend is not `Send`.

mod backend;
mod events;
mod nine;
mod state;
mod sync;

pub use backend::WebBackend;

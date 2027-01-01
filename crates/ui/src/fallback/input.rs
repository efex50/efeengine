//! Interaction: hit testing, hover / press / focus, the widget state machines (button,
//! checkbox, slider, text input, scroll) and the signals they produce.
//!
//! Positions arrive in physical pixels and are converted to logical ones (the layout's unit).
//! Hit testing walks the last layout: layers from the top (a modal layer ends the walk),
//! children in reverse tree order, `Scroll` nodes clip and shift their children. The verdict
//! (`Filter`) follows API.md section 10: pointer events are captured while the pointer is over a
//! blocking node or a modal layer is visible, keyboard events while a text input has focus (or
//! for keys the UI used: Tab, Enter / Space on a focused button, ...).

mod focus_keys;
mod pointer;
mod state;
#[cfg(test)]
mod tests;
mod text_input;

pub use state::Interaction;

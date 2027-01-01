//! The mixer: voices, buses, resampling, ramps. Pure and single-threaded; a host drives it.
//!
//! Design in short:
//! - Output is stereo at `MixerConfig::sample_rate`, rendered in blocks of [`crate::host::BLOCK_FRAMES`].
//! - Every gain (voice volume, fade, pause/stop, pan, bus, master) is a [`crate::ramp::Ramp`]: its value at the
//!   start and at the end of a block are known, and the block interpolates linearly between them,
//!   so any change reaches its target over one block without a click.
//! - Each voice resamples with linear interpolation between two consecutive source frames (`s0`,
//!   `s1`) and a Q32 fixed-point phase. Integer phase makes the number of source frames a block
//!   needs exactly predictable, so frames are pulled through one shared scratch buffer, with no
//!   leftover between blocks and no per-voice buffers. At step 1.0 the phase stays 0 and the output
//!   is bit-exact. The previous frame is kept across loop seams and render calls.

mod ops;
mod state;
mod voice;

pub use state::Mixer;
pub use voice::{BACKGROUND_RAMP_FRAMES, MAX_TAGS, MixerConfig, SPATIAL_RAMP_FRAMES, VoicePositions};

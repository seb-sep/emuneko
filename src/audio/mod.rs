//! Audio output: the cpal stream ([`output`]), frame pacing driven by it
//! ([`pacer`]), and WAV capture for headless runs ([`wav`]). Everything here
//! consumes [`crate::cores::Samples`] and knows nothing about the emulator.

mod output;
mod pacer;
mod wav;

pub use output::Audio;
pub use pacer::{DEFAULT_TARGET_MS, Pacer};
pub use wav::WavDump;

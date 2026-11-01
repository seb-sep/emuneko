//! Audio output: the cpal stream ([`output`]), frame pacing driven by it
//! ([`pacer`]), rate conversion ([`resample`]), and WAV capture for headless
//! runs ([`wav`]). Everything here
//! consumes [`emuneko_core::cores::Samples`] and knows nothing about the emulator.

mod output;
mod pacer;
mod resample;
mod wav;

pub use output::Audio;
pub use pacer::{DEFAULT_TARGET_MS, Pacer};
pub use resample::Resampler;
pub use wav::WavDump;

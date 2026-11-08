//! [`Samples`]: the PCM type cores hand to audio outputs.

use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    Mono,
    #[cfg_attr(not(any(feature = "gba", feature = "snes")), allow(dead_code))] // GBA and SNES
    Stereo,
}

impl Channels {
    pub fn count(self) -> usize {
        match self {
            Channels::Mono => 1,
            Channels::Stereo => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    /// Sample frames per second.
    pub sample_rate: u32,
    pub channels: Channels,
}

/// PCM produced by one emulated frame.
///
/// Samples are f32, interleaved (`L, R, L, R` for stereo), nominally in
/// `[-1.0, 1.0]`. Cores may overshoot; consumers clamp at the output.
#[derive(Clone, Copy, Debug)]
pub struct Samples<'a> {
    data: &'a [f32],
    format: AudioFormat,
}

impl<'a> Samples<'a> {
    /// Requires a whole number of sample frames.
    pub fn new(data: &'a [f32], format: AudioFormat) -> Result<Self> {
        let ch = format.channels.count();
        ensure!(
            data.len().is_multiple_of(ch),
            "{} samples isn't a whole number of {ch}-channel frames",
            data.len()
        );
        Ok(Self { data, format })
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Raw interleaved samples, not clamped.
    pub fn interleaved(&self) -> &'a [f32] {
        self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_need_whole_frames() {
        let fmt = AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Stereo,
        };
        let s = Samples::new(&[1.0, 0.0, 2.0, 2.0], fmt).unwrap();
        assert_eq!(s.interleaved(), [1.0, 0.0, 2.0, 2.0]);
        assert!(Samples::new(&[0.0; 3], fmt).is_err());
    }
}

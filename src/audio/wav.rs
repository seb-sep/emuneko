//! `--dump-wav`: collect a headless run's audio and write it as a WAV file.

use std::path::Path;

use anyhow::{Context, Result};

use emuneko_core::cores::{AudioFormat, Channels, Samples};

/// Collects a headless run's audio and writes it as a 16-bit WAV in the
/// core's format (rate and channel count from the first samples pushed).
#[derive(Default)]
pub struct WavDump {
    samples: Vec<f32>,
    format: Option<AudioFormat>,
}

impl WavDump {
    pub fn push(&mut self, samples: &Samples<'_>) {
        let format = *self.format.get_or_insert(samples.format());
        debug_assert_eq!(
            format,
            samples.format(),
            "core changed audio format mid-run"
        );
        self.samples.extend_from_slice(samples.interleaved());
    }

    /// Write the WAV and return a one-line summary (duration, peak, RMS).
    pub fn write(&self, path: &Path) -> Result<String> {
        let format = self.format.unwrap_or(AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Mono,
        });
        let channels = format.channels.count();
        let rate = format.sample_rate;
        let spec = hound::WavSpec {
            channels: channels as u16,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec)
            .with_context(|| format!("creating {}", path.display()))?;
        let (mut peak, mut sq, mut clipped) = (0f32, 0f64, 0usize);
        for &s in &self.samples {
            peak = peak.max(s.abs());
            sq += f64::from(s) * f64::from(s);
            clipped += usize::from(s.abs() > 1.0);
            w.write_sample((s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)?;
        }
        w.finalize()?;
        let n = self.samples.len().max(1);
        Ok(format!(
            "wav: {} samples @ {} Hz{} = {:.3} s | peak {:.3} ({:.1} dBFS) | rms {:.4} | clipped {}",
            self.samples.len(),
            rate,
            if channels > 1 { " stereo" } else { "" },
            (self.samples.len() / channels) as f64 / f64::from(rate),
            peak,
            20.0 * f64::from(peak.max(1e-9)).log10(),
            (sq / n as f64).sqrt(),
            clipped,
        ))
    }
}

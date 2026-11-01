//! The audio output stream: a cpal stream fed from a lock-free SPSC ring
//! buffer (`rtrb`). The emulator thread pushes f32 sample frames at the
//! device rate, stored as interleaved stereo (mono is duplicated to both
//! sides); the cpal callback pops one frame per output frame, maps it onto
//! the device's channels (stereo devices get L/R, mono devices the average,
//! extra channels the average), clamps to [-1, 1], and plays silence on
//! underrun or while paused.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use anyhow::{Context, Result, anyhow};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};

use emuneko_core::cores::{Channels, Samples};

/// Values per frame in the ring (L, R).
const RING_CH: usize = 2;

/// Ring capacity. Generous so pushes never drop in practice; the pacer keeps
/// the actual level near the target.
const RING_MS: u32 = 500;

/// State shared between the emulator thread and the audio callback.
#[derive(Default)]
struct Shared {
    /// Callback plays silence and leaves the queue alone.
    paused: AtomicBool,
    /// Callback discards this many queued values (those queued before a
    /// reset) on its next run, keeping anything pushed since.
    flush: AtomicUsize,
    /// Output frames played as silence because the queue ran dry.
    underruns: AtomicU64,
    /// The stream reported an error.
    error: AtomicBool,
    /// Volume multiplier as f32 bits.
    volume: AtomicU64,
}

impl Shared {
    fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed) as u32)
    }
}

/// An open cpal output stream fed from a ring buffer.
pub struct Audio {
    _stream: cpal::Stream,
    prod: Producer<f32>,
    shared: Arc<Shared>,
    pub sample_rate: u32,
    /// Frames dropped because the ring was full.
    pub dropped: u64,
}

impl Audio {
    /// Open the default output device at its default config.
    pub fn open(volume: f32) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("no output device"))?;
        let supported = device
            .default_output_config()
            .context("querying default output config")?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let sample_rate = config.sample_rate;

        let (prod, cons) = RingBuffer::new((sample_rate * RING_MS / 1000) as usize * RING_CH);
        let shared = Arc::new(Shared::default());
        shared
            .volume
            .store(u64::from(volume.to_bits()), Ordering::Relaxed);

        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, cons, &shared),
            SampleFormat::F64 => build::<f64>(&device, &config, cons, &shared),
            SampleFormat::I16 => build::<i16>(&device, &config, cons, &shared),
            SampleFormat::U16 => build::<u16>(&device, &config, cons, &shared),
            SampleFormat::I32 => build::<i32>(&device, &config, cons, &shared),
            SampleFormat::U32 => build::<u32>(&device, &config, cons, &shared),
            SampleFormat::I8 => build::<i8>(&device, &config, cons, &shared),
            SampleFormat::U8 => build::<u8>(&device, &config, cons, &shared),
            other => Err(anyhow!("unsupported sample format {other}")),
        }?;
        stream.play().context("starting output stream")?;
        Ok(Self {
            _stream: stream,
            prod,
            shared,
            sample_rate,
            dropped: 0,
        })
    }

    /// Sample frames currently waiting in the ring.
    pub fn queued(&self) -> usize {
        self.queued_values() / RING_CH
    }

    fn queued_values(&self) -> usize {
        self.prod.buffer().capacity() - self.prod.slots()
    }

    /// Queue mono or stereo samples, already at [`Audio::sample_rate`].
    pub fn push(&mut self, samples: &Samples<'_>) {
        self.dropped += push_samples(&mut self.prod, samples) as u64;
    }

    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    /// The stream reported a fatal error.
    pub fn failed(&self) -> bool {
        self.shared.error.load(Ordering::Relaxed)
    }

    /// Play silence and leave the queue alone while paused.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    /// Drop everything queued so far (e.g. on reset); samples pushed after
    /// this call are kept.
    pub fn flush(&self) {
        self.shared
            .flush
            .store(self.queued_values(), Ordering::Relaxed);
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut cons: Consumer<f32>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels);
    let cb_shared = Arc::clone(shared);
    let err_shared = Arc::clone(shared);
    // After start and after a reset flush, wait (playing silence) until a full
    // callback buffer is queued, so we don't play a fragment and then underrun.
    let mut primed = false;
    device
        .build_output_stream(
            *config,
            move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
                let s = &cb_shared;
                let n = s.flush.swap(0, Ordering::Relaxed);
                if n > 0 {
                    drain(&mut cons, n);
                    primed = false;
                }
                primed |= cons.slots() / RING_CH >= out.len() / channels.max(1);
                let paused = s.paused.load(Ordering::Relaxed) || !primed;
                let short = fill(out, channels, &mut cons, paused, s.volume());
                if short > 0 {
                    s.underruns.fetch_add(short as u64, Ordering::Relaxed);
                }
            },
            move |err| {
                // Xruns are transient; anything else means the stream is gone.
                if !matches!(err.kind(), cpal::ErrorKind::Xrun) {
                    err_shared.error.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .context("opening output stream")
}

/// Push as many whole frames as fit, as stereo; returns how many frames were
/// dropped.
fn push_samples(prod: &mut Producer<f32>, samples: &Samples<'_>) -> usize {
    let data = samples.interleaved();
    let (frames, stereo) = match samples.format().channels {
        Channels::Mono => (data.len(), false),
        Channels::Stereo => (data.len() / 2, true),
    };
    let n = frames.min(prod.slots() / RING_CH);
    if n > 0
        && let Ok(chunk) = prod.write_chunk_uninit(n * RING_CH)
    {
        if stereo {
            chunk.fill_from_iter(data[..n * 2].iter().copied());
        } else {
            chunk.fill_from_iter(data[..n].iter().flat_map(|&v| [v, v]));
        }
    }
    frames - n
}

/// Discard up to `n` queued values.
fn drain(cons: &mut Consumer<f32>, n: usize) {
    let n = n.min(cons.slots());
    if let Ok(chunk) = cons.read_chunk(n) {
        chunk.commit_all();
    }
}

/// Fill an interleaved output buffer from the stereo queue: L/R on the first
/// two channels, their average on a mono device and on any extra channels.
/// Returns the number of output frames that had to be silence because the
/// queue ran dry (not counted while paused).
fn fill<T: SizedSample + FromSample<f32>>(
    out: &mut [T],
    channels: usize,
    cons: &mut Consumer<f32>,
    paused: bool,
    volume: f32,
) -> usize {
    let mut short = 0;
    for frame in out.chunks_mut(channels.max(1)) {
        let (l, r) = if paused {
            (0.0, 0.0)
        } else {
            match cons.read_chunk(RING_CH) {
                Ok(c) => {
                    let (a, b) = c.as_slices();
                    let (l, r) = if a.len() == 2 {
                        (a[0], a[1])
                    } else {
                        (a[0], b[0])
                    };
                    c.commit_all();
                    (l, r)
                }
                Err(_) => {
                    short += 1;
                    (0.0, 0.0)
                }
            }
        };
        let side = |v: f32| T::from_sample((v * volume).clamp(-1.0, 1.0));
        // (v + v) / 2 == v exactly, so mono sources are bit-identical to
        // duplicating them.
        let mid = side((l + r) / 2.0);
        match frame {
            [m] => *m = mid,
            [a, b, rest @ ..] => {
                *a = side(l);
                *b = side(r);
                rest.fill(mid);
            }
            [] => {}
        }
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuneko_core::cores::AudioFormat;

    fn mono(v: &[f32]) -> Samples<'_> {
        let f = AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Mono,
        };
        Samples::new(v, f).unwrap()
    }

    fn stereo(v: &[f32]) -> Samples<'_> {
        let f = AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Stereo,
        };
        Samples::new(v, f).unwrap()
    }

    #[test]
    fn push_drops_overflow() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8); // 4 frames
        assert_eq!(push_samples(&mut prod, &mono(&[1.0, 2.0, 3.0])), 0);
        assert_eq!(push_samples(&mut prod, &mono(&[4.0, 5.0, 6.0])), 2);
        let got: Vec<f32> = std::iter::from_fn(|| cons.pop().ok()).collect();
        assert_eq!(got, [1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0]);
        // Stereo frames are kept whole.
        assert_eq!(push_samples(&mut prod, &stereo(&[1.0, 2.0, 3.0, 4.0])), 0);
        assert_eq!(
            push_samples(&mut prod, &stereo(&[5.0, 6.0, 7.0, 8.0, 9.0, 10.0])),
            1
        );
        let got: Vec<f32> = std::iter::from_fn(|| cons.pop().ok()).collect();
        assert_eq!(got, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
    }

    #[test]
    fn fill_duplicates_mono_and_pads_with_silence() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(16);
        push_samples(&mut prod, &mono(&[0.5, -0.5]));
        let mut out = [9.0f32; 8]; // 4 stereo frames
        let short = fill(&mut out, 2, &mut cons, false, 1.0);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(short, 2);
    }

    #[test]
    fn fill_maps_stereo_to_device_channels() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(16);
        push_samples(&mut prod, &stereo(&[0.5, -0.25, 1.0, 0.0, 0.2, 0.4]));
        let mut out = [9.0f32; 2]; // stereo device: L, R
        fill(&mut out, 2, &mut cons, false, 1.0);
        assert_eq!(out, [0.5, -0.25]);
        let mut out = [9.0f32; 1]; // mono device: average
        fill(&mut out, 1, &mut cons, false, 1.0);
        assert_eq!(out, [0.5]);
        let mut out = [9.0f32; 4]; // 4 channels: L, R, mid, mid
        fill(&mut out, 4, &mut cons, false, 1.0);
        assert!((out[0] - 0.2).abs() < 1e-6 && (out[1] - 0.4).abs() < 1e-6);
        assert!((out[2] - 0.3).abs() < 1e-6 && (out[3] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn fill_paused_keeps_queue() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8);
        push_samples(&mut prod, &mono(&[0.5, 0.25]));
        let mut out = [1i16; 4];
        assert_eq!(fill(&mut out, 2, &mut cons, true, 1.0), 0);
        assert_eq!(out, [0; 4]);
        assert_eq!(cons.slots(), 4);
        let mut out = [0u16; 2];
        fill(&mut out, 1, &mut cons, false, 1.0);
        assert!(out[0] > 32768 && out[1] > 32768, "{out:?}");
    }

    #[test]
    fn fill_applies_volume_and_drain_clears() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8);
        push_samples(&mut prod, &mono(&[0.5, 0.5, 0.5]));
        let mut out = [0f32; 1];
        fill(&mut out, 1, &mut cons, false, 0.0);
        assert_eq!(out, [0.0]);
        push_samples(&mut prod, &mono(&[0.25]));
        drain(&mut cons, 4);
        assert_eq!(cons.pop(), Ok(0.25));
        assert_eq!(cons.pop(), Ok(0.25));
        assert_eq!(cons.slots(), 0);
    }
}

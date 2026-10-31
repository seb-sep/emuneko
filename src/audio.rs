//! Audio output and audio-driven frame pacing.
//!
//! The emulator thread pushes each frame's samples (downmixed to mono) into a lock-free
//! SPSC ring buffer (`rtrb`); the cpal callback pops them, duplicates each one
//! to every output channel, and plays silence on underrun or while paused.
//!
//! When audio is active, [`Pacer`] paces emulation off the ring level instead
//! of a wall-clock timer: a frame is emulated only once the queue drops below
//! a target (~2 frames). The sound card's clock then drives emulation, so the
//! queue can't drift. Without audio (`--mute`, no device, stream failure) it
//! falls back to a sleep-based timer at the core's frame rate.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::core::{AudioFormat, Channels, Samples};

/// Default target queue level for audio-driven pacing (~2 NES frames).
pub const DEFAULT_TARGET_MS: u32 = 33;
/// Ring capacity. Generous so pushes never drop in practice; the pacer keeps
/// the actual level near the target.
const RING_MS: u32 = 500;
/// If the queue doesn't drain for this long (device unplugged, stream died),
/// give up on audio and fall back to timer pacing.
const STALL_TIMEOUT: Duration = Duration::from_millis(250);

/// State shared between the emulator thread and the audio callback.
#[derive(Default)]
struct Shared {
    /// Callback plays silence and leaves the queue alone.
    paused: AtomicBool,
    /// Callback discards this many queued samples (those queued before a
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
    /// Samples dropped because the ring was full.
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

        let (prod, cons) = RingBuffer::new((sample_rate * RING_MS / 1000) as usize);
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

    /// Mono samples currently waiting in the ring.
    pub fn queued(&self) -> usize {
        self.prod.buffer().capacity() - self.prod.slots()
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.dropped += push_samples(&mut self.prod, samples) as u64;
    }

    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    fn failed(&self) -> bool {
        self.shared.error.load(Ordering::Relaxed)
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
                primed |= cons.slots() >= out.len() / channels.max(1);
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

/// Push as many samples as fit; returns how many were dropped.
fn push_samples(prod: &mut Producer<f32>, samples: &[f32]) -> usize {
    let n = samples.len().min(prod.slots());
    if n > 0
        && let Ok(chunk) = prod.write_chunk_uninit(n)
    {
        chunk.fill_from_iter(samples[..n].iter().copied());
    }
    samples.len() - n
}

/// Discard up to `n` queued samples.
fn drain(cons: &mut Consumer<f32>, n: usize) {
    let n = n.min(cons.slots());
    if let Ok(chunk) = cons.read_chunk(n) {
        chunk.commit_all();
    }
}

/// Fill an interleaved output buffer from the mono queue, duplicating each
/// sample to all channels. Returns the number of output frames that had to be
/// silence because the queue ran dry (not counted while paused).
fn fill<T: SizedSample + FromSample<f32>>(
    out: &mut [T],
    channels: usize,
    cons: &mut Consumer<f32>,
    paused: bool,
    volume: f32,
) -> usize {
    let mut short = 0;
    for frame in out.chunks_mut(channels.max(1)) {
        let v = if paused {
            0.0
        } else {
            match cons.pop() {
                Ok(v) => (v * volume).clamp(-1.0, 1.0),
                Err(_) => {
                    short += 1;
                    0.0
                }
            }
        };
        frame.fill(T::from_sample(v));
    }
    short
}

/// Audio pacing decision: emulate another frame now? True while the queue
/// holds less than the target.
pub fn should_emulate(queued: usize, target: usize) -> bool {
    queued < target
}

/// After emulating a frame, are we more than a frame behind? The frame just
/// pushed should leave the queue at or above the target; if it doesn't, the
/// queue had drained past target minus one frame, so skip drawing to catch up.
pub fn audio_behind(queued_after_push: usize, target: usize) -> bool {
    queued_after_push < target
}

pub fn samples_to_ms(samples: usize, rate: u32) -> f64 {
    samples as f64 * 1000.0 / f64::from(rate.max(1))
}

pub fn ms_to_samples(ms: u32, rate: u32) -> usize {
    (u64::from(ms) * u64::from(rate) / 1000) as usize
}

/// Compact sample-rate label: 48000 -> "48k", 44100 -> "44.1k".
pub fn rate_label(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        format!("{}k", rate / 1000)
    } else {
        format!("{:.1}k", f64::from(rate) / 1000.0)
    }
}

/// Frame pacing: audio-driven when an output stream is open, else a
/// sleep-based timer at `fps`.
pub struct Pacer {
    audio: Option<Audio>,
    /// Shown in the status line when there's no audio ("muted", "no audio").
    off_label: &'static str,
    target: usize,
    paused: bool,
    frame_dur: Duration,
    next_frame: Instant,
    /// Downmix buffer for multi-channel cores.
    mono: Vec<f32>,
}

impl Pacer {
    pub fn new(audio: Option<Audio>, off_label: &'static str, fps: f64, target_ms: u32) -> Self {
        let target = audio
            .as_ref()
            .map_or(0, |a| ms_to_samples(target_ms, a.sample_rate));
        Self {
            audio,
            off_label,
            target,
            paused: false,
            frame_dur: Duration::from_secs_f64(1.0 / fps),
            next_frame: Instant::now(),
            mono: Vec::new(),
        }
    }

    pub fn sample_rate(&self) -> Option<u32> {
        self.audio.as_ref().map(|a| a.sample_rate)
    }

    /// Queue this frame's samples (no-op without audio). They must already be
    /// at [`Pacer::sample_rate`]; multi-channel audio is downmixed to mono.
    pub fn push(&mut self, samples: &Samples<'_>) {
        let Some(a) = &mut self.audio else { return };
        debug_assert_eq!(samples.format().sample_rate, a.sample_rate);
        if samples.format().channels == Channels::Mono {
            a.push(samples.interleaved());
        } else {
            self.mono.clear();
            self.mono.extend(samples.mono());
            a.push(&self.mono);
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(a) = &self.audio {
            a.shared.paused.store(paused, Ordering::Relaxed);
        }
    }

    /// Drop everything queued (e.g. on reset).
    pub fn clear(&mut self) {
        if let Some(a) = &self.audio {
            a.shared.flush.store(a.queued(), Ordering::Relaxed);
        }
    }

    /// Call once per loop iteration after emulating: whether we're more than a
    /// frame behind, so drawing should be skipped this iteration.
    pub fn behind(&mut self) -> bool {
        match &self.audio {
            Some(a) if !self.paused => audio_behind(a.queued(), self.target),
            _ => {
                self.next_frame += self.frame_dur;
                Instant::now() > self.next_frame + self.frame_dur
            }
        }
    }

    /// Block until the next frame should be emulated.
    pub fn wait(&mut self) {
        if self.audio.is_some() && !self.paused {
            self.wait_audio();
            return;
        }
        let now = Instant::now();
        if self.next_frame > now {
            std::thread::sleep(self.next_frame - now);
        } else if now - self.next_frame > self.frame_dur * 10 {
            // Way behind (e.g. terminal stalled); resync instead of fast-forwarding.
            self.next_frame = now;
        }
    }

    fn wait_audio(&mut self) {
        let Some(a) = &self.audio else { return };
        let start = Instant::now();
        let mut last = a.queued();
        let mut last_change = start;
        loop {
            let q = a.queued();
            if a.failed() {
                break;
            }
            if should_emulate(q, self.target) {
                return;
            }
            let now = Instant::now();
            if q != last {
                (last, last_change) = (q, now);
            } else if now - last_change > STALL_TIMEOUT {
                break;
            }
            // Sleep roughly until the excess drains, capped at 1 ms granularity.
            let excess = samples_to_ms(q + 1 - self.target, a.sample_rate);
            std::thread::sleep(Duration::from_secs_f64((excess / 1e3).clamp(0.0005, 0.002)));
        }
        // Stream died or stopped consuming: fall back to timer pacing.
        self.audio = None;
        self.off_label = "audio lost";
        self.next_frame = Instant::now();
    }

    /// Compact status-line label, e.g. `audio 48k q=31ms` or `muted`.
    pub fn label(&self) -> String {
        match &self.audio {
            Some(a) => {
                let mut s = format!(
                    "audio {} q={:2.0}ms",
                    rate_label(a.sample_rate),
                    samples_to_ms(a.queued(), a.sample_rate)
                );
                let u = a.underruns();
                if u > 0 {
                    s += &format!(" xrun={u}");
                }
                s
            }
            None => self.off_label.to_string(),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_decisions() {
        let target = ms_to_samples(DEFAULT_TARGET_MS, 48_000);
        assert_eq!(target, 1584);
        assert!(should_emulate(0, target));
        assert!(should_emulate(target - 1, target));
        assert!(!should_emulate(target, target));
        // Normal steady state: just under target, push ~799 -> not behind.
        assert!(!audio_behind(target - 10 + 799, target));
        // Drained more than a frame below target: behind even after a push.
        assert!(audio_behind(target - 900 + 799, target));
        assert!(audio_behind(0, target));
    }

    #[test]
    fn labels_and_conversions() {
        assert_eq!(rate_label(48_000), "48k");
        assert_eq!(rate_label(44_100), "44.1k");
        assert!((samples_to_ms(1584, 48_000) - 33.0).abs() < 1e-9);
        assert_eq!(ms_to_samples(1000, 44_100), 44_100);
    }

    #[test]
    fn push_drops_overflow() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(4);
        assert_eq!(push_samples(&mut prod, &[1.0, 2.0, 3.0]), 0);
        assert_eq!(push_samples(&mut prod, &[4.0, 5.0, 6.0]), 2);
        let got: Vec<f32> = std::iter::from_fn(|| cons.pop().ok()).collect();
        assert_eq!(got, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn fill_duplicates_mono_and_pads_with_silence() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8);
        push_samples(&mut prod, &[0.5, -0.5]);
        let mut out = [9.0f32; 8]; // 4 stereo frames
        let short = fill(&mut out, 2, &mut cons, false, 1.0);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(short, 2);
    }

    #[test]
    fn fill_paused_keeps_queue() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8);
        push_samples(&mut prod, &[0.5, 0.25]);
        let mut out = [1i16; 4];
        assert_eq!(fill(&mut out, 2, &mut cons, true, 1.0), 0);
        assert_eq!(out, [0; 4]);
        assert_eq!(cons.slots(), 2);
        let mut out = [0u16; 2];
        fill(&mut out, 1, &mut cons, false, 1.0);
        assert!(out[0] > 32768 && out[1] > 32768, "{out:?}");
    }

    #[test]
    fn fill_applies_volume_and_drain_clears() {
        let (mut prod, mut cons) = RingBuffer::<f32>::new(8);
        push_samples(&mut prod, &[0.5, 0.5, 0.5]);
        let mut out = [0f32; 1];
        fill(&mut out, 1, &mut cons, false, 0.0);
        assert_eq!(out, [0.0]);
        push_samples(&mut prod, &[0.25]);
        drain(&mut cons, 2);
        assert_eq!(cons.pop(), Ok(0.25));
        assert_eq!(cons.slots(), 0);
    }

    #[test]
    fn timer_pacer_without_audio() {
        let mut p = Pacer::new(None, "muted", 60.0988, DEFAULT_TARGET_MS);
        assert_eq!(p.label(), "muted");
        assert_eq!(p.sample_rate(), None);
        let fmt = AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Mono,
        };
        p.push(&Samples::new(&[0.1; 800], fmt).unwrap()); // no-op
        assert!(!p.behind());
        let t = Instant::now();
        p.wait();
        assert!(t.elapsed() >= Duration::from_millis(10));
    }
}

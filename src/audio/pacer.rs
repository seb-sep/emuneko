//! Frame pacing. When audio is active, [`Pacer`] paces emulation off the
//! output queue level instead of a wall-clock timer: a frame is emulated only
//! once the queue drops below a target (~2 frames). The sound card's clock
//! then drives emulation, so the queue can't drift. Without audio (`--mute`,
//! no device, stream failure) it falls back to a sleep-based timer at the
//! core's frame rate.

use std::time::{Duration, Instant};

use super::output::Audio;
use crate::cores::{Channels, Samples};

/// Default target queue level for audio-driven pacing (~2 NES frames).
pub const DEFAULT_TARGET_MS: u32 = 33;
/// If the queue doesn't drain for this long (device unplugged, stream died),
/// give up on audio and fall back to timer pacing.
const STALL_TIMEOUT: Duration = Duration::from_millis(250);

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
            a.set_paused(paused);
        }
    }

    /// Drop everything queued (e.g. on reset).
    pub fn clear(&mut self) {
        if let Some(a) = &self.audio {
            a.flush();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::AudioFormat;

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

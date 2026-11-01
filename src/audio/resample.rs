//! [`Resampler`]: converts a core's audio to the output rate, whatever the
//! core produces (mono or stereo, any rate, changing mid-run).
//!
//! Cubic (Catmull-Rom) interpolation between input frames, per channel. It's
//! cheap, has no startup transient beyond two input frames of latency, and is
//! clean for the cases that matter: upsampling band-limited emulator output
//! (the GBA mixes at 32768 Hz, already band-limited by blip_buf) to 44.1/48
//! kHz. Downsampling (a GBA game switching to 65536 Hz or more) has no
//! anti-alias filter, so content above the output Nyquist folds back; the
//! GBA's own output has little there.
//!
//! Input at exactly the output rate passes through untouched (same samples,
//! same channel count), so cores that already resample (tetanes) are
//! unaffected. The phase carries across calls and across rate changes, so a
//! switch from 32768 to 65536 Hz is seamless.

use emuneko_core::cores::{AudioFormat, Samples};

pub struct Resampler {
    out_rate: u32,
    channels: usize,
    /// Pending input frames, interleaved. Frame 0 is the one before the
    /// current interpolation window.
    hist: Vec<f32>,
    /// Position of the next output frame, in input frames from `hist[0]`.
    pos: f64,
    /// Input rate of the frames most recently appended to `hist`.
    in_rate: u32,
    /// After a rate change: index in `hist` of the first frame at the new
    /// rate, and the step (input frames per output frame) before it. Until
    /// `pos` passes it, it advances at the old step, so time stays exact.
    switch: Option<(usize, f64)>,
    out: Vec<f32>,
}

impl Resampler {
    pub fn new(out_rate: u32) -> Self {
        Self {
            out_rate,
            channels: 0,
            hist: Vec::new(),
            pos: 0.0,
            in_rate: 0,
            switch: None,
            out: Vec::new(),
        }
    }

    /// Drop buffered input (e.g. on reset, so stale audio isn't played).
    pub fn clear(&mut self) {
        self.hist.clear();
        self.channels = 0;
        self.switch = None;
    }

    /// `samples` at the output rate, same channel count. Returns them as-is
    /// when they're already at the output rate.
    pub fn process<'a>(&'a mut self, samples: Samples<'a>) -> Samples<'a> {
        let fmt = samples.format();
        let ch = fmt.channels.count();
        if fmt.sample_rate == self.out_rate && self.hist.is_empty() {
            return samples;
        }
        let out_fmt = AudioFormat {
            sample_rate: self.out_rate,
            channels: fmt.channels,
        };
        self.out.clear();
        if fmt.sample_rate == 0 {
            return Samples::new(&self.out, out_fmt).expect("empty");
        }
        if ch != self.channels || self.hist.is_empty() {
            // Start (or restart): one silent frame before the first input.
            self.channels = ch;
            self.hist.clear();
            self.hist.resize(ch, 0.0);
            self.pos = 1.0;
            self.switch = None;
        } else if fmt.sample_rate != self.in_rate {
            let old = f64::from(self.in_rate) / f64::from(self.out_rate);
            self.switch = Some((self.hist.len() / ch, old));
        }
        self.in_rate = fmt.sample_rate;
        self.hist.extend_from_slice(samples.interleaved());
        let frames = self.hist.len() / ch;
        let step = f64::from(fmt.sample_rate) / f64::from(self.out_rate);
        let h = &self.hist;
        // Interpolating at `pos` needs frames i-1 ..= i+2, i = floor(pos).
        while (self.pos as usize) + 2 < frames {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            for c in 0..ch {
                let at = |k: usize| h[k * ch + c];
                self.out
                    .push(catmull_rom(at(i - 1), at(i), at(i + 1), at(i + 2), t));
            }
            match self.switch {
                Some((sw, old)) if self.pos < sw as f64 => {
                    self.pos += old;
                    let sw = sw as f64;
                    if self.pos >= sw {
                        // The part of this step past the switch is at the new rate.
                        self.pos = sw + (self.pos - sw) * step / old;
                    }
                }
                _ => self.pos += step,
            }
        }
        // Keep from frame floor(pos) - 1 on.
        let drop = ((self.pos as usize).saturating_sub(1)).min(frames);
        self.hist.drain(..drop * ch);
        self.pos -= drop as f64;
        self.switch = self
            .switch
            .map(|(sw, old)| (sw.saturating_sub(drop), old))
            .filter(|&(sw, _)| self.pos < sw as f64);
        Samples::new(&self.out, out_fmt).expect("whole frames")
    }
}

/// Catmull-Rom spline through p1 (t = 0) and p2 (t = 1).
fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    p1 + 0.5
        * t
        * (p2 - p0 + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + t * (3.0 * (p1 - p2) + p3 - p0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuneko_core::cores::Channels;
    use std::f64::consts::TAU;

    fn fmt(rate: u32, channels: Channels) -> AudioFormat {
        AudioFormat {
            sample_rate: rate,
            channels,
        }
    }

    /// `secs` of a sine at `freq`, starting at `phase` (radians), stereo with
    /// the right channel inverted.
    fn sine(rate: u32, freq: f64, secs: f64, phase: f64) -> (Vec<f32>, f64) {
        let n = (f64::from(rate) * secs) as usize;
        let mut v = Vec::with_capacity(n * 2);
        let w = TAU * freq / f64::from(rate);
        for k in 0..n {
            let s = (phase + w * k as f64).sin() as f32 * 0.5;
            v.extend([s, -s]);
        }
        (v, phase + w * n as f64)
    }

    /// Frequency of channel `c` of interleaved `v` by counting rising zero
    /// crossings (with linear interpolation of the crossing points).
    fn freq(v: &[f32], ch: usize, c: usize, rate: u32) -> f64 {
        let x: Vec<f32> = v.iter().skip(c).step_by(ch).copied().collect();
        let mut crossings = Vec::new();
        for i in 1..x.len() {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let frac = f64::from(-x[i - 1] / (x[i] - x[i - 1]));
                crossings.push(i as f64 - 1.0 + frac);
            }
        }
        let (a, b) = (crossings[0], *crossings.last().unwrap());
        (crossings.len() - 1) as f64 / ((b - a) / f64::from(rate))
    }

    /// Feed `input` in per-frame chunks (~1/60 s), like a core does.
    fn run(rs: &mut Resampler, input: &[f32], f: AudioFormat, out: &mut Vec<f32>) {
        let chunk = (f.sample_rate as usize / 60).max(1) * f.channels.count();
        for c in input.chunks(chunk) {
            let s = rs.process(Samples::new(c, f).unwrap());
            assert_eq!(s.format().sample_rate, 48_000);
            assert_eq!(s.format().channels, f.channels);
            out.extend_from_slice(s.interleaved());
        }
    }

    #[test]
    fn same_rate_passes_through() {
        let mut rs = Resampler::new(48_000);
        let data = [0.1, -0.2, 0.3];
        let f = fmt(48_000, Channels::Mono);
        let out = rs.process(Samples::new(&data, f).unwrap());
        assert!(std::ptr::eq(out.interleaved(), &data[..]));
        assert_eq!(out.format(), f);
    }

    #[test]
    fn upsample_keeps_pitch_and_length() {
        for rate in [32_768, 44_100, 22_050] {
            let mut rs = Resampler::new(48_000);
            let f = fmt(rate, Channels::Stereo);
            let (input, _) = sine(rate, 1000.0, 2.0, 0.3);
            let mut out = Vec::new();
            run(&mut rs, &input, f, &mut out);
            let frames = out.len() / 2;
            // Up to ~3 input frames of latency are held back.
            let slack = 3 * 48_000 / rate as usize + 1;
            assert!(frames.abs_diff(96_000) <= slack, "{rate}: {frames} frames");
            for c in 0..2 {
                let hz = freq(&out, 2, c, 48_000);
                assert!((hz - 1000.0).abs() < 0.5, "{rate} ch{c}: {hz} Hz");
            }
            // Channels stay separate (right is the inverse of left).
            for f in out.chunks_exact(2).skip(10) {
                assert!((f[0] + f[1]).abs() < 1e-6);
            }
            // Amplitude is preserved (no gain change from interpolation).
            let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!((peak - 0.5).abs() < 0.01, "{rate}: peak {peak}");
        }
    }

    #[test]
    fn downsample_keeps_pitch_and_length() {
        let mut rs = Resampler::new(48_000);
        let f = fmt(65_536, Channels::Mono);
        let (st, _) = sine(65_536, 440.0, 1.0, 0.0);
        let mono: Vec<f32> = st.iter().step_by(2).copied().collect();
        let mut out = Vec::new();
        run(&mut rs, &mono, f, &mut out);
        assert!(out.len().abs_diff(48_000) <= 3, "{}", out.len());
        let hz = freq(&out, 1, 0, 48_000);
        assert!((hz - 440.0).abs() < 0.5, "{hz}");
    }

    #[test]
    fn rate_change_mid_run_is_continuous() {
        // 1 s at 32768 Hz, then 1 s at 65536 Hz, of one continuous 1 kHz
        // tone: the output is 2 s at 48 kHz of the same tone, no jump.
        let mut rs = Resampler::new(48_000);
        let (a, phase) = sine(32_768, 1000.0, 1.0, 0.0);
        let (b, _) = sine(65_536, 1000.0, 1.0, phase);
        let mut out = Vec::new();
        run(&mut rs, &a, fmt(32_768, Channels::Stereo), &mut out);
        let split = out.len() / 2;
        run(&mut rs, &b, fmt(65_536, Channels::Stereo), &mut out);
        let frames = out.len() / 2;
        assert!(frames.abs_diff(96_000) <= 4, "{frames}");
        assert!((freq(&out[..split * 2], 2, 0, 48_000) - 1000.0).abs() < 0.5);
        assert!((freq(&out[split * 2..], 2, 0, 48_000) - 1000.0).abs() < 0.5);
        // No discontinuity at the switch: neighbouring samples of a 1 kHz
        // sine at 48 kHz differ by at most 0.5 * 2*pi*1000/48000 ~= 0.066.
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let max_jump = left
            .windows(2)
            .skip(4)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(max_jump < 0.07, "jump {max_jump}");
    }

    #[test]
    fn channel_change_and_clear_restart() {
        let mut rs = Resampler::new(48_000);
        let st = rs
            .process(Samples::new(&[0.5; 2000], fmt(32_768, Channels::Stereo)).unwrap())
            .interleaved()
            .len();
        assert!(st > 0 && st.is_multiple_of(2));
        let mono = rs.process(Samples::new(&[0.5; 1000], fmt(32_768, Channels::Mono)).unwrap());
        assert_eq!(mono.format().channels, Channels::Mono);
        rs.clear();
        // After clear, output-rate input passes through again.
        let d = [0.25f32; 4];
        let p = rs.process(Samples::new(&d, fmt(48_000, Channels::Mono)).unwrap());
        assert!(std::ptr::eq(p.interleaved(), &d[..]));
    }
}

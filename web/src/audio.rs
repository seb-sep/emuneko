//! Sound through the Web Audio API.
//!
//! Cores are asked for samples at the AudioContext's rate
//! (`Core::set_audio`), but whatever [`Samples`] they hand back (mono or
//! stereo, any rate) is played as is: after each animation frame, the
//! samples it made go into an AudioBuffer of their own format, scheduled
//! right after the previous one and a little ahead of the audio clock so
//! there's no gap between them.
//!
//! Browsers keep an AudioContext suspended until the user interacts with
//! the page, so `resume` is called from click and key handlers.

use emuneko_core::cores::{AudioFormat, Samples};
use web_sys::{AudioContext, AudioContextState};

/// Seconds of audio queued ahead after an underrun.
const LEAD: f64 = 0.06;
/// More queued than this and the emulator is running ahead: drop audio.
const MAX_LEAD: f64 = 0.25;

pub struct Audio {
    ctx: Option<AudioContext>,
    /// When the next chunk should start, on the context's clock.
    next: f64,
    /// Samples since the last flush, per channel, all in `format`.
    pending: Vec<Vec<f32>>,
    format: Option<AudioFormat>,
}

impl Audio {
    pub fn new() -> Self {
        Audio {
            ctx: AudioContext::new().ok(),
            next: 0.0,
            pending: Vec::new(),
            format: None,
        }
    }

    /// The output sample rate, to ask cores for.
    pub fn rate(&self) -> u32 {
        self.ctx.as_ref().map_or(48_000, |c| c.sample_rate() as u32)
    }

    /// Start (or restart) output. Only works from a user-gesture handler.
    pub fn resume(&self) {
        if let Some(ctx) = &self.ctx
            && ctx.state() != AudioContextState::Running
        {
            let _ = ctx.resume();
        }
    }

    /// Queue one emulated frame's samples.
    pub fn push(&mut self, samples: Samples) {
        let format = samples.format();
        if self.format != Some(format) {
            self.flush();
            self.format = Some(format);
            self.pending = vec![Vec::new(); format.channels.count()];
        }
        let n = self.pending.len();
        for frame in samples.interleaved().chunks_exact(n) {
            for (ch, &s) in self.pending.iter_mut().zip(frame) {
                ch.push(s);
            }
        }
    }

    /// Schedule everything pushed since the last call.
    pub fn flush(&mut self) {
        if self.pending.first().is_some_and(|c| !c.is_empty()) {
            self.schedule();
        }
        for ch in &mut self.pending {
            ch.clear();
        }
    }

    /// Forget queued sound (a new game).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.format = None;
    }

    fn schedule(&mut self) {
        let (Some(ctx), Some(format)) = (&self.ctx, self.format) else {
            return;
        };
        if ctx.state() != AudioContextState::Running {
            return;
        }
        let now = ctx.current_time();
        if self.next < now + 0.01 {
            self.next = now + LEAD; // fell behind (or just started)
        } else if self.next > now + MAX_LEAD {
            return;
        }
        let frames = self.pending[0].len();
        let rate = format.sample_rate as f32;
        let Ok(buffer) = ctx.create_buffer(self.pending.len() as u32, frames as u32, rate) else {
            return;
        };
        for (i, ch) in self.pending.iter().enumerate() {
            let _ = buffer.copy_to_channel(ch, i as i32);
        }
        let Ok(source) = ctx.create_buffer_source() else {
            return;
        };
        source.set_buffer(Some(&buffer));
        let _ = source.connect_with_audio_node(&ctx.destination());
        let _ = source.start_with_when(self.next);
        self.next += frames as f64 / rate as f64;
    }
}

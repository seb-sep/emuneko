//! Sound through the Web Audio API.
//!
//! mGBA resamples to the AudioContext's rate (see `emu_load`). After each
//! animation frame, the samples it made are put in an AudioBuffer and
//! scheduled to play right after the previous one, a little ahead of the
//! audio clock so there's no gap between them.
//!
//! Browsers keep an AudioContext suspended until the user interacts with
//! the page, so `resume` is called from click and key handlers.

use web_sys::{AudioContext, AudioContextState};

unsafe extern "C" {
    fn emu_read_audio(out: *mut i16, max: i32) -> i32;
}

/// Seconds of audio queued ahead after an underrun.
const LEAD: f64 = 0.06;
/// More queued than this and the emulator is running ahead: drop audio.
const MAX_LEAD: f64 = 0.25;
const SCRATCH_FRAMES: usize = 2048;

pub struct Audio {
    ctx: Option<AudioContext>,
    /// When the next chunk should start, on the context's clock.
    next: f64,
    scratch: Vec<i16>,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Audio {
    pub fn new() -> Self {
        Audio {
            ctx: AudioContext::new().ok(),
            next: 0.0,
            scratch: vec![0; SCRATCH_FRAMES * 2],
            left: Vec::new(),
            right: Vec::new(),
        }
    }

    /// The output sample rate, for mGBA's resampler.
    pub fn rate(&self) -> f64 {
        self.ctx.as_ref().map_or(48_000.0, |c| c.sample_rate() as f64)
    }

    /// Start (or restart) output. Only works from a user-gesture handler.
    pub fn resume(&self) {
        if let Some(ctx) = &self.ctx {
            if ctx.state() != AudioContextState::Running {
                let _ = ctx.resume();
            }
        }
    }

    /// Take the samples mGBA made during the last emulated frame. Must be
    /// called after every frame, even when they won't be played, or mGBA's
    /// buffer fills up.
    pub fn collect(&mut self) {
        loop {
            // SAFETY: a game is loaded; `scratch` holds SCRATCH_FRAMES
            // stereo frames.
            let n = unsafe { emu_read_audio(self.scratch.as_mut_ptr(), SCRATCH_FRAMES as i32) };
            for lr in self.scratch[..n as usize * 2].chunks_exact(2) {
                self.left.push(lr[0] as f32 / 32768.0);
                self.right.push(lr[1] as f32 / 32768.0);
            }
            if (n as usize) < SCRATCH_FRAMES {
                break;
            }
        }
    }

    /// Schedule everything collected since the last call.
    pub fn flush(&mut self) {
        let n = self.left.len();
        if n > 0 {
            self.schedule();
        }
        self.left.clear();
        self.right.clear();
    }

    fn schedule(&mut self) {
        let Some(ctx) = &self.ctx else { return };
        if ctx.state() != AudioContextState::Running {
            return;
        }
        let now = ctx.current_time();
        if self.next < now + 0.01 {
            self.next = now + LEAD; // fell behind (or just started)
        } else if self.next > now + MAX_LEAD {
            return;
        }
        let rate = ctx.sample_rate();
        let Ok(buffer) = ctx.create_buffer(2, self.left.len() as u32, rate) else { return };
        let _ = buffer.copy_to_channel(&self.left, 0);
        let _ = buffer.copy_to_channel(&self.right, 1);
        let Ok(source) = ctx.create_buffer_source() else { return };
        source.set_buffer(Some(&buffer));
        let _ = source.connect_with_audio_node(&ctx.destination());
        let _ = source.start_with_when(self.next);
        self.next += self.left.len() as f64 / rate as f64;
    }
}

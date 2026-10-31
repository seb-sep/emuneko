//! The NES core: tetanes behind the [`Core`] trait, plus the NES button enum.
//! Nothing outside this module knows about tetanes or NES video/audio specs.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use tetanes_core::{
    apu::Apu,
    common::ResetKind,
    control_deck::{Config, ControlDeck, HeadlessMode},
    input::{JoypadBtnState, Player},
    video::VideoFilter,
};

use super::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::input::{PadButton, PadState};

/// Every button on an NES controller. Serde names are the config names.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NesButton {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    Select,
    Start,
}

impl PadButton for NesButton {
    const CONSOLE: &'static str = "nes";
    const ALL: &'static [NesButton] = &[
        NesButton::Up,
        NesButton::Down,
        NesButton::Left,
        NesButton::Right,
        NesButton::A,
        NesButton::B,
        NesButton::Select,
        NesButton::Start,
    ];

    fn name(self) -> &'static str {
        match self {
            NesButton::Up => "up",
            NesButton::Down => "down",
            NesButton::Left => "left",
            NesButton::Right => "right",
            NesButton::A => "a",
            NesButton::B => "b",
            NesButton::Select => "select",
            NesButton::Start => "start",
        }
    }

    fn label(self) -> &'static str {
        match self {
            NesButton::Up => "↑",
            NesButton::Down => "↓",
            NesButton::Left => "←",
            NesButton::Right => "→",
            NesButton::A => "A",
            NesButton::B => "B",
            NesButton::Select => "Sel",
            NesButton::Start => "St",
        }
    }

    fn default_keys(self) -> &'static [&'static str] {
        match self {
            NesButton::Up => &["up", "w"],
            NesButton::Down => &["down", "s"],
            NesButton::Left => &["left", "a"],
            NesButton::Right => &["right", "d"],
            NesButton::A => &["x", "k"],
            NesButton::B => &["z", "j"],
            NesButton::Select => &["backspace", "space", "shift"],
            NesButton::Start => &["enter", "kpenter"],
        }
    }
}

impl From<NesButton> for JoypadBtnState {
    fn from(b: NesButton) -> Self {
        match b {
            NesButton::Up => JoypadBtnState::UP,
            NesButton::Down => JoypadBtnState::DOWN,
            NesButton::Left => JoypadBtnState::LEFT,
            NesButton::Right => JoypadBtnState::RIGHT,
            NesButton::A => JoypadBtnState::A,
            NesButton::B => JoypadBtnState::B,
            NesButton::Select => JoypadBtnState::SELECT,
            NesButton::Start => JoypadBtnState::START,
        }
    }
}

// --------------------------------------------------------------------------
// The core
// --------------------------------------------------------------------------

const WIDTH: usize = 256;
const HEIGHT: usize = 240;
/// NTSC NES frame rate.
const FPS: f64 = 60.0988;
const _: () = assert!(tetanes_core::video::Frame::SIZE == WIDTH * HEIGHT * 4);

/// An NES running in tetanes.
pub struct TetanesCore {
    deck: ControlDeck,
    /// Requested output rate; `None` = audio mixing off.
    rate: Option<u32>,
    /// Rate the APU is configured for. Changing it rebuilds the resampler,
    /// so it's only set when it actually changes.
    apu_rate: u32,
    /// This frame's samples, copied out of tetanes so the frame and audio
    /// can be borrowed at the same time.
    audio: Vec<f32>,
}

impl TetanesCore {
    /// Load an iNES ROM. `ntsc` selects tetanes' NTSC composite filter
    /// instead of raw palette colors. Audio starts on at tetanes' default rate
    /// (mixing from power-on keeps the APU's output in sync); call
    /// `set_audio` to change or disable it.
    /// `zipped` is `(file name, bytes)` for a ROM read out of an archive;
    /// otherwise the ROM is loaded from `rom` directly.
    pub fn load(rom: &Path, zipped: Option<(&str, &[u8])>, ntsc: bool) -> Result<Self> {
        let mut cfg = Config::default();
        cfg.filter = if ntsc {
            VideoFilter::Ntsc
        } else {
            VideoFilter::Pixellate
        };
        let cfg = cfg
            .with_headless_mode(HeadlessMode::empty())
            .with_sram_dir(None);
        let mut deck = ControlDeck::with_config(cfg);
        match zipped {
            None => deck.load_rom_path(rom),
            Some((name, mut data)) => deck.load_rom(name, &mut data),
        }
        .with_context(|| format!("loading ROM {}", rom.display()))?;
        Ok(Self {
            deck,
            rate: Some(Apu::DEFAULT_SAMPLE_RATE as u32),
            apu_rate: Apu::DEFAULT_SAMPLE_RATE as u32,
            audio: Vec::new(),
        })
    }
}

impl Core for TetanesCore {
    type Button = NesButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            // Most TVs hid the top and bottom 8 scanlines.
            visible: Rect {
                x: 0,
                y: 8,
                w: WIDTH,
                h: HEIGHT - 16,
            },
            frame_rate: FPS,
        }
    }

    fn set_audio(&mut self, rate: Option<u32>) {
        self.rate = rate;
        match rate {
            Some(r) => {
                self.deck.set_headless_mode(HeadlessMode::empty());
                if r != self.apu_rate {
                    self.deck.set_sample_rate(r as f32);
                    self.apu_rate = r;
                }
            }
            None => self.deck.set_headless_mode(HeadlessMode::NO_AUDIO),
        }
    }

    fn step(&mut self, pad: PadState<NesButton>) -> Result<FrameOutput<'_>> {
        let joypad = self.deck.joypad_mut(Player::One);
        for &b in NesButton::ALL {
            joypad.set_button(JoypadBtnState::from(b), pad.contains(b));
        }
        let _ = self.deck.clock_frame()?;
        self.audio.clear();
        let audio = match self.rate {
            Some(sample_rate) => {
                self.audio.extend_from_slice(self.deck.audio_samples());
                let format = AudioFormat {
                    sample_rate,
                    channels: Channels::Mono,
                };
                Some(Samples::new(&self.audio, format)?)
            }
            None => None,
        };
        let video = Frame::packed(self.deck.frame_buffer(), WIDTH, HEIGHT)?;
        Ok(FrameOutput { video, audio })
    }

    fn frame(&mut self) -> Frame<'_> {
        // The size is checked at compile time above.
        Frame::packed(self.deck.frame_buffer(), WIDTH, HEIGHT).expect("tetanes frame size")
    }

    fn reset(&mut self) {
        self.deck.reset(ResetKind::Soft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::value::{Error, StrDeserializer};

    #[test]
    fn names_match_serde() {
        for &b in NesButton::ALL {
            let parsed = NesButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

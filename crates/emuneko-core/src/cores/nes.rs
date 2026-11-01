//! The NES core: tetanes behind the [`Core`] trait, plus the NES button enum.
//! Nothing outside this module knows about tetanes or NES video/audio specs.

use std::path::Path;

use anyhow::{Context, Result};
use tetanes_core::{
    apu::Apu,
    common::ResetKind,
    control_deck::{Config, ControlDeck, HeadlessMode},
    input::{JoypadBtnState, Player},
    video::VideoFilter,
};

use super::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::named::{Named, named_enum};
use crate::pad::{PadButton, PadState};
use crate::saves::{Battery, SaveInfo, Settle};

named_enum! {
    /// NES controller (player 1).
    pub enum NesButton {
        /// Up on the D-pad.
        Up = "up",
        /// Down on the D-pad.
        Down = "down",
        /// Left on the D-pad.
        Left = "left",
        /// Right on the D-pad.
        Right = "right",
        /// A (the right face button).
        A = "a",
        /// B (the left face button).
        B = "b",
        /// Select.
        Select = "select",
        /// Start.
        Start = "start",
    }
}

impl PadButton for NesButton {
    const CONSOLE: &'static str = "nes";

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
    /// The cart's battery save; `None` for a cart without a battery.
    save: Option<NesSave>,
}

/// Battery-backed PRG-RAM (plus any board state tetanes keeps with it), as
/// raw bytes: the same `.sav` other NES emulators use. tetanes doesn't
/// signal when a game has finished saving, so [`Settle`] waits for the RAM
/// to stop changing.
struct NesSave {
    battery: Battery,
    settle: Settle,
    /// Bytes of save memory.
    size: usize,
}

impl TetanesCore {
    /// Load an iNES ROM. `ntsc` selects tetanes' NTSC composite filter
    /// instead of raw palette colors. Audio starts on at tetanes' default rate
    /// (mixing from power-on keeps the APU's output in sync); call
    /// `set_audio` to change or disable it.
    /// `zipped` is `(file name, bytes)` for a ROM read out of an archive;
    /// otherwise the ROM is loaded from `rom` directly. `battery` is used
    /// only if the cart has one.
    pub fn load(
        rom: &Path,
        zipped: Option<(&str, &[u8])>,
        ntsc: bool,
        battery: Battery,
    ) -> Result<Self> {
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
        // `sram()` is empty without a battery. A stored save of another
        // size is copied as far as it fits; the next write fixes the size.
        let save = (!deck.sram().is_empty()).then(|| {
            if let Some(d) = battery.stored() {
                deck.set_sram(&d);
            }
            let ram = deck.sram();
            NesSave {
                size: ram.len(),
                settle: Settle::new(ram),
                battery,
            }
        });
        Ok(Self {
            deck,
            rate: Some(Apu::DEFAULT_SAMPLE_RATE as u32),
            apu_rate: Apu::DEFAULT_SAMPLE_RATE as u32,
            audio: Vec::new(),
            save,
        })
    }

    /// [`load`](Self::load) a ROM already in memory, named `name` (for
    /// messages and tetanes' mapper lookup).
    pub fn from_bytes(name: &str, data: &[u8], ntsc: bool, battery: Battery) -> Result<Self> {
        Self::load(Path::new(name), Some((name, data)), ntsc, battery)
    }
}

impl Drop for TetanesCore {
    fn drop(&mut self) {
        if let Some(s) = &self.save {
            s.battery.persist(self.deck.sram());
        }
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
        if let Some(s) = &mut self.save {
            let ram = self.deck.sram();
            if s.settle.tick(ram) {
                s.battery.persist(ram);
            }
        }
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

    fn save(&self) -> Option<SaveInfo> {
        let s = self.save.as_ref()?;
        Some(SaveInfo::of(
            format!("battery RAM {}K", s.size.div_ceil(1024)),
            &s.battery,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::status_line;
    use crate::named::Named;
    use crate::saves::{MemStore, SETTLE_FRAMES};
    use serde::Deserialize;
    use serde::de::value::{Error, StrDeserializer};

    /// A 16K NROM cart (`battery`: header flag 6 bit 1) whose program keeps
    /// a boot counter at $6000, initialized via a magic byte at $6001, then
    /// spins: LDA $6001 / CMP #$A5 / BEQ +10 / LDA #0 / STA $6000 /
    /// LDA #$A5 / STA $6001 / INC $6000 / JMP * / (RTI for NMI and IRQ).
    fn counter_rom(battery: bool) -> Vec<u8> {
        let mut rom = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1, if battery { 0x02 } else { 0 }];
        rom.resize(16, 0);
        let mut prg = vec![0xEA; 0x4000];
        let code = [
            0xAD, 0x01, 0x60, 0xC9, 0xA5, 0xF0, 0x0A, 0xA9, 0x00, 0x8D, 0x00, 0x60, 0xA9, 0xA5,
            0x8D, 0x01, 0x60, 0xEE, 0x00, 0x60, 0x4C, 0x14, 0x80, 0x40,
        ];
        prg[..code.len()].copy_from_slice(&code);
        prg[0x3FFA..].copy_from_slice(&[0x17, 0x80, 0x00, 0x80, 0x17, 0x80]);
        rom.extend(prg);
        rom.extend(vec![0; 0x2000]);
        rom
    }

    fn boot(rom: &[u8], store: &MemStore) -> TetanesCore {
        let battery = Battery::open(store.clone()).unwrap();
        TetanesCore::load(Path::new("t.nes"), Some(("t.nes", rom)), false, battery).unwrap()
    }

    fn frames(core: &mut TetanesCore, n: u32) {
        for _ in 0..n {
            core.step(PadState::default()).unwrap();
        }
    }

    fn counter(store: &MemStore) -> Option<(u8, u8, usize)> {
        store.data.borrow().as_ref().map(|d| (d[0], d[1], d.len()))
    }

    #[test]
    fn battery_ram_is_saved_after_it_settles_and_reloaded() {
        let rom = counter_rom(true);
        let store = MemStore::default();
        let mut core = boot(&rom, &store);
        assert_eq!(status_line(&core).as_deref(), Some("save battery RAM 8K"));
        frames(&mut core, 2);
        assert_eq!(counter(&store), None, "not until the RAM settles");
        frames(&mut core, SETTLE_FRAMES + 1);
        assert_eq!(counter(&store), Some((1, 0xA5, 0x2000)));
        drop(core);
        let mut core = boot(&rom, &store);
        frames(&mut core, SETTLE_FRAMES + 3);
        assert_eq!(counter(&store), Some((2, 0xA5, 0x2000)));
    }

    #[test]
    fn drop_saves_without_waiting() {
        let rom = counter_rom(true);
        let store = MemStore::default();
        let mut core = boot(&rom, &store);
        frames(&mut core, 2);
        drop(core);
        assert_eq!(counter(&store), Some((1, 0xA5, 0x2000)));
    }

    #[test]
    fn write_failure_shows_in_status() {
        let rom = counter_rom(true);
        let store = MemStore::default();
        *store.fail.borrow_mut() = Some("disk full".into());
        let mut core = boot(&rom, &store);
        frames(&mut core, SETTLE_FRAMES + 3);
        assert_eq!(
            status_line(&core).as_deref(),
            Some("save battery RAM 8K, WRITE FAILED")
        );
        *store.fail.borrow_mut() = None;
        drop(core);
        assert_eq!(counter(&store), Some((1, 0xA5, 0x2000)), "retried on drop");
    }

    #[test]
    fn cart_without_battery_has_no_save() {
        let store = MemStore::with(&[7; 0x2000]);
        let mut core = boot(&counter_rom(false), &store);
        assert_eq!(core.save(), None);
        frames(&mut core, SETTLE_FRAMES + 3);
        drop(core);
        assert_eq!(counter(&store), Some((7, 7, 0x2000)), "store untouched");
    }

    #[test]
    fn names_match_serde() {
        for &b in NesButton::ALL {
            let parsed = NesButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

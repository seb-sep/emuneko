//! [`TetanesCore`]: tetanes behind the [`Core`] trait.

use anyhow::{Context, Result};
use tetanes_core::{
    apu::Apu,
    common::ResetKind,
    control_deck::{Config, ControlDeck, HeadlessMode},
    input::{JoypadBtnState, Player},
    video::VideoFilter,
};

use super::NesButton;
use crate::cores::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::named::Named;
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo, Settle};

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
/// tetanes-core's version (kept in step with Cargo.lock by a test).
const TETANES_VERSION: &str = "0.17.0";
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
    /// Load an iNES ROM image named `name` (for messages and tetanes'
    /// mapper lookup). `ntsc` selects tetanes' NTSC composite filter
    /// instead of raw palette colors. Audio starts on at tetanes' default
    /// rate (mixing from power-on keeps the APU's output in sync); call
    /// `set_audio` to change or disable it. `battery` is used only if the
    /// cart has one.
    pub fn load(name: &str, mut rom: &[u8], ntsc: bool, battery: Battery) -> Result<Self> {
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
        deck.load_rom(name, &mut rom)
            .with_context(|| format!("loading NES ROM {name}"))?;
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
            visible: Some(Rect {
                x: 0,
                y: 8,
                w: WIDTH,
                h: HEIGHT - 16,
            }),
            frame_rate: FPS,
            square_pixels: false,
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

    fn emulator(&self) -> String {
        format!("tetanes {TETANES_VERSION}")
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.deck
            .save_state(&mut out)
            .context("tetanes couldn't save the state")?;
        Ok(out)
    }

    /// tetanes checks its header and version, decodes into a fresh console
    /// and refuses another cartridge's state before replacing anything.
    fn restore(&mut self, state: &[u8]) -> Result<()> {
        self.deck
            .load_state(state)
            .map_err(|e| anyhow::anyhow!("tetanes refused the snapshot: {e}"))?;
        // Keep this session's audio settings, whatever the state carried.
        self.apu_rate = 0;
        self.set_audio(self.rate);
        self.audio.clear();
        Ok(())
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
    use crate::saves::{MemStore, SETTLE_FRAMES};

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
        TetanesCore::load("t.nes", rom, false, battery).unwrap()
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
    fn snapshots_restore_the_console_and_its_battery_ram() {
        let rom = counter_rom(true);
        let store = MemStore::default();
        let mut core = boot(&rom, &store);
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((1, 0xA5, 0x2000)));
        let snap = core.snapshot().unwrap();
        drop(core);
        // Booted again, the counter moves on; the snapshot takes it back.
        let mut core = boot(&rom, &store);
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((2, 0xA5, 0x2000)));
        core.restore(&snap).unwrap();
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((1, 0xA5, 0x2000)));
    }

    #[test]
    fn bad_snapshots_are_refused_without_touching_the_game() {
        let rom = counter_rom(true);
        let store = MemStore::default();
        let mut core = boot(&rom, &store);
        frames(&mut core, 3);
        let good = core.snapshot().unwrap();
        let look = |c: &mut TetanesCore| (c.deck.sram().to_vec(), c.frame().row(100).to_vec());
        let before = look(&mut core);
        let mut other_rom = counter_rom(true);
        other_rom[16 + 0x100] = 0x00; // a different PRG
        let other = boot(&other_rom, &MemStore::default()).snapshot().unwrap();
        for (what, state) in [
            ("empty", &[][..]),
            ("truncated", &good[..good.len() / 2]),
            ("garbage", &vec![0x5a; good.len()][..]),
            ("another game", &other[..]),
        ] {
            let err = core.restore(state).expect_err(what).to_string();
            assert!(err.contains("refused"), "{what}: {err}");
            assert!(look(&mut core) == before, "{what}: game changed");
        }
        frames(&mut core, 1);
    }

    #[test]
    fn version_matches_cargo_lock() {
        let lock = include_str!("../../../../../Cargo.lock");
        let entry = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"tetanes-core\""))
            .expect("tetanes-core in Cargo.lock");
        assert!(
            entry.contains(&format!("version = \"{TETANES_VERSION}\"")),
            "update TETANES_VERSION: {entry}"
        );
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
}

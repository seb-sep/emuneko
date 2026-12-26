//! [`GenesisCore`]: jgenesis's `genesis-core` behind the [`Core`] trait.

use std::convert::Infallible;
use std::fmt::{self, Display, Formatter};

use anyhow::{Context, Result, anyhow};
use genesis_config::{
    GenesisButton as JgButton, GenesisController, GenesisEmulatorConfig, GenesisInputs,
    GenesisJoypadState,
};
use genesis_core::GenesisEmulator;
use genesis_core::api::GenesisHardware;
use jgenesis_common::frontend::{
    AudioOutput, Color, ConstantInputPoller, EmulatorTrait, FrameSize, RenderFrameOptions,
    Renderer, SaveWriter, TickEffect, TimingMode,
};

use super::GenesisButton;
use crate::cores::{
    AudioFormat, BYTES_PER_PIXEL, Channels, Core, Frame, FrameOutput, Samples, VideoSpec,
};
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo};

/// Default audio output sample rate (Hz), matching jgenesis's resampler default.
const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const NTSC_FPS: f64 = 59.922743;
const PAL_FPS: f64 = 49.701459;

/// A Sega Genesis / Mega Drive running in jgenesis's `genesis-core`.
pub struct GenesisCore {
    emu: GenesisEmulator,
    frame: FrameBuf,
    audio: AudioBuf,
    /// Requested output rate; `None` = audio mixing off.
    rate: Option<u32>,
    /// Rate jgenesis's resampler is currently configured for.
    emu_rate: u32,
    save: BatterySave,
}

struct FrameBuf {
    rgba: Vec<u8>,
    width: usize,
    height: usize,
    fps: f64,
}

impl FrameBuf {
    fn new(fps: f64) -> Self {
        Self {
            rgba: vec![0; 320 * 224 * BYTES_PER_PIXEL],
            width: 320,
            height: 224,
            fps,
        }
    }

    fn as_frame(&self) -> Frame<'_> {
        Frame::packed(&self.rgba, self.width, self.height).expect("jgenesis frame size")
    }
}

impl Renderer for FrameBuf {
    type Err = Infallible;

    fn render_frame(
        &mut self,
        frame_buffer: &[Color],
        frame_size: FrameSize,
        target_fps: f64,
        _options: RenderFrameOptions,
    ) -> std::result::Result<(), Self::Err> {
        let width = frame_size.width as usize;
        let height = frame_size.height as usize;
        let pixels = width * height;
        self.width = width;
        self.height = height;
        if target_fps.is_finite() && target_fps > 0.0 {
            self.fps = target_fps;
        }
        self.rgba.clear();
        self.rgba.reserve(pixels * BYTES_PER_PIXEL);
        for c in &frame_buffer[..pixels.min(frame_buffer.len())] {
            self.rgba.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        self.rgba.resize(pixels * BYTES_PER_PIXEL, 0);
        Ok(())
    }
}

struct AudioBuf {
    samples: Vec<f32>,
    enabled: bool,
}

impl AudioOutput for AudioBuf {
    type Err = Infallible;

    fn push_sample(&mut self, sample_l: f64, sample_r: f64) -> std::result::Result<(), Self::Err> {
        if self.enabled {
            self.samples.push(sample_l as f32);
            self.samples.push(sample_r as f32);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct SaveErr(String);

impl Display for SaveErr {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SaveErr {}

/// Bridges jgenesis's [`SaveWriter`] to emuneko's [`Battery`].
struct BatterySave {
    battery: Battery,
    /// Size of the last loaded or persisted save, if any.
    size: usize,
}

impl SaveWriter for BatterySave {
    type Err = SaveErr;

    fn load_bytes(&mut self, extension: &str) -> std::result::Result<Vec<u8>, Self::Err> {
        if extension != "sav" {
            return Err(SaveErr(format!("unsupported save extension: {extension}")));
        }
        match self.battery.stored() {
            Some(bytes) => {
                self.size = bytes.len();
                Ok(bytes)
            }
            None => Err(SaveErr("no stored save".into())),
        }
    }

    fn persist_bytes(
        &mut self,
        extension: &str,
        bytes: &[u8],
    ) -> std::result::Result<(), Self::Err> {
        if extension == "sav" {
            self.size = bytes.len();
            self.battery.persist(bytes);
        }
        Ok(())
    }

    fn load_serialized<D: bincode::Decode<()>>(
        &mut self,
        extension: &str,
    ) -> std::result::Result<D, Self::Err> {
        let bytes = self.load_bytes(extension)?;
        bincode::decode_from_slice(&bytes, bincode::config::standard())
            .map(|(v, _)| v)
            .map_err(|e| SaveErr(e.to_string()))
    }

    fn persist_serialized<E: bincode::Encode>(
        &mut self,
        extension: &str,
        data: E,
    ) -> std::result::Result<(), Self::Err> {
        let bytes = bincode::encode_to_vec(data, bincode::config::standard())
            .map_err(|e| SaveErr(e.to_string()))?;
        self.persist_bytes(extension, &bytes)
    }
}

impl GenesisCore {
    /// Load a Sega Genesis / Mega Drive ROM image. `battery` is used if the
    /// cartridge has battery-backed SRAM/EEPROM.
    pub fn load(rom: Vec<u8>, battery: Battery) -> Result<Self> {
        let mut save = BatterySave { battery, size: 0 };
        let config = GenesisEmulatorConfig::default();
        let mut emu = GenesisEmulator::create(
            GenesisHardware::Standalone,
            Some(rom),
            None,
            None,
            config,
            &mut save,
        )
        .map_err(|e| anyhow!("initializing jgenesis: {e}"))?;
        let fps = match emu.timing_mode() {
            TimingMode::Ntsc => NTSC_FPS,
            TimingMode::Pal => PAL_FPS,
        };
        let mut frame = FrameBuf::new(fps);
        let _ = emu.force_render(&mut frame);
        emu.update_audio_output_frequency(u64::from(DEFAULT_SAMPLE_RATE));
        Ok(Self {
            emu,
            frame,
            audio: AudioBuf {
                samples: Vec::with_capacity(2048),
                enabled: true,
            },
            rate: Some(DEFAULT_SAMPLE_RATE),
            emu_rate: DEFAULT_SAMPLE_RATE,
            save,
        })
    }
}

fn inputs_from_pad(pad: PadState<GenesisButton>) -> GenesisInputs {
    let mut joypad = GenesisJoypadState::default();
    joypad.set_button(JgButton::Up, pad.contains(GenesisButton::Up));
    joypad.set_button(JgButton::Down, pad.contains(GenesisButton::Down));
    joypad.set_button(JgButton::Left, pad.contains(GenesisButton::Left));
    joypad.set_button(JgButton::Right, pad.contains(GenesisButton::Right));
    joypad.set_button(JgButton::A, pad.contains(GenesisButton::A));
    joypad.set_button(JgButton::B, pad.contains(GenesisButton::B));
    joypad.set_button(JgButton::C, pad.contains(GenesisButton::C));
    joypad.set_button(JgButton::X, pad.contains(GenesisButton::X));
    joypad.set_button(JgButton::Y, pad.contains(GenesisButton::Y));
    joypad.set_button(JgButton::Z, pad.contains(GenesisButton::Z));
    joypad.set_button(JgButton::Mode, pad.contains(GenesisButton::Mode));
    joypad.set_button(JgButton::Start, pad.contains(GenesisButton::Start));
    GenesisInputs {
        p1: GenesisController::SixButton(joypad),
        p2: GenesisController::None,
    }
}

impl Core for GenesisCore {
    type Button = GenesisButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            visible: None,
            frame_rate: self.frame.fps,
            square_pixels: false,
        }
    }

    fn set_audio(&mut self, rate: Option<u32>) {
        self.rate = rate;
        self.audio.enabled = rate.is_some();
        if let Some(r) = rate
            && r != self.emu_rate
        {
            self.emu.update_audio_output_frequency(u64::from(r));
            self.emu_rate = r;
        }
    }

    fn step(&mut self, pad: PadState<GenesisButton>) -> Result<FrameOutput<'_>> {
        self.audio.samples.clear();
        let inputs = inputs_from_pad(pad);
        let mut poller = ConstantInputPoller(&inputs);
        loop {
            match self
                .emu
                .tick(&mut self.frame, &mut self.audio, &mut poller, &mut self.save)
                .map_err(|e| anyhow!("jgenesis tick failed: {e}"))?
            {
                TickEffect::None => {}
                TickEffect::FrameRendered => break,
            }
        }
        let audio = match self.rate {
            Some(sample_rate) => {
                let format = AudioFormat {
                    sample_rate,
                    channels: Channels::Stereo,
                };
                Some(Samples::new(&self.audio.samples, format)?)
            }
            None => None,
        };
        Ok(FrameOutput {
            video: self.frame.as_frame(),
            audio,
        })
    }

    fn frame(&mut self) -> Frame<'_> {
        self.frame.as_frame()
    }

    fn reset(&mut self) {
        self.emu.soft_reset();
    }

    fn emulator(&self) -> String {
        format!("jgenesis {}", GenesisEmulator::save_state_version())
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let state = self.emu.to_save_state();
        bincode::encode_to_vec(&state, bincode::config::standard())
            .context("jgenesis couldn't encode the snapshot")
    }

    fn restore(&mut self, state: &[u8]) -> Result<()> {
        let (decoded, _): (GenesisEmulator, usize) =
            bincode::decode_from_slice(state, bincode::config::standard())
                .map_err(|e| anyhow!("jgenesis refused the snapshot: {e}"))?;
        self.emu.load_state(decoded);
        self.emu_rate = 0;
        self.set_audio(self.rate);
        self.audio.samples.clear();
        let _ = self.emu.force_render(&mut self.frame);
        Ok(())
    }

    fn save(&self) -> Option<SaveInfo> {
        if !self.emu.has_sram() {
            return None;
        }
        let label = if self.save.size > 0 {
            format!("battery RAM {}K", self.save.size.div_ceil(1024))
        } else {
            "battery RAM".to_owned()
        };
        Some(SaveInfo::of(label, &self.save.battery))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saves::Detached;

    /// Build a minimal valid Sega Genesis ROM with a 68000 vector table and
    /// header whose reset handler loops forever (`bra.s *`).
    fn minimal_genesis_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        // Initial SSP = 0x00FF_FE00, initial PC = 0x0000_0200
        rom[0..4].copy_from_slice(&0x00FF_FE00u32.to_be_bytes());
        rom[4..8].copy_from_slice(&0x0000_0200u32.to_be_bytes());
        // Standard Genesis header magic at 0x100
        rom[0x100..0x110].copy_from_slice(b"SEGA GENESIS    ");
        // Region code 'U' (US NTSC) at 0x1F0
        rom[0x1F0] = b'U';
        // 68000 `bra.s -2` (0x60FE) at 0x0200: tight idle loop
        rom[0x200] = 0x60;
        rom[0x201] = 0xFE;
        rom
    }

    #[test]
    fn boots_steps_and_roundtrips_snapshot() {
        let mut core =
            GenesisCore::load(minimal_genesis_rom(), Battery::open(Detached).unwrap()).unwrap();
        // VDP powers on in H32 mode (256x224) until game code switches to H40 (320x224).
        let out = core.step(PadState::default()).unwrap();
        assert_eq!(out.video.width(), 256);
        assert_eq!(out.video.height(), 224);
        assert!(out.audio.is_some());

        let snap = core.snapshot().unwrap();
        assert!(!snap.is_empty());
        core.restore(&snap).unwrap();
        let after = core.step(PadState::default()).unwrap();
        assert_eq!(after.video.width(), 256);
        assert_eq!(after.video.height(), 224);
    }

    #[test]
    fn h40_mode_switch_is_not_cropped_by_startup_video_spec() {
        let mut rom = minimal_genesis_rom();
        // 68000: `move.w #$8C81, ($00C00004).l` (VDP reg 12 = 0x81 -> H40 320px),
        // then `bra.s -2`.
        let code: [u8; 10] = [0x33, 0xFC, 0x8C, 0x81, 0x00, 0xC0, 0x00, 0x04, 0x60, 0xFE];
        rom[0x200..0x200 + code.len()].copy_from_slice(&code);

        let mut core = GenesisCore::load(rom, Battery::open(Detached).unwrap()).unwrap();
        let spec = core.video();
        let out = core.step(PadState::default()).unwrap();
        let shown = spec.crop(out.video);
        assert_eq!((shown.width(), shown.height()), (320, 224));
    }
}

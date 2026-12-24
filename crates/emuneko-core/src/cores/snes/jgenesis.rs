//! [`SnesCore`]: jgenesis's `snes-core` behind the [`Core`] trait.

use std::convert::Infallible;
use std::fmt::{self, Display, Formatter};

use anyhow::{Context, Result, anyhow};
use jgenesis_common::frontend::{
    AudioOutput, Color, ConstantInputPoller, EmulatorTrait, FrameSize, RenderFrameOptions,
    Renderer, SaveWriter, TickEffect,
};
use snes_config::{SnesButton as JgButton, SnesJoypadState};
use snes_core::api::{CoprocessorRoms, SnesEmulator, SnesEmulatorConfig};
use snes_core::input::{SnesController, SnesInputs};

use super::SnesButton;
use crate::cores::{
    AudioFormat, BYTES_PER_PIXEL, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec,
};
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo};

/// Default audio output sample rate (Hz), matching jgenesis's resampler default.
const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const NTSC_FPS: f64 = 60.098814;

/// A Super Nintendo running in jgenesis's `snes-core`.
pub struct SnesCore {
    emu: SnesEmulator,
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
    fn new() -> Self {
        Self {
            rgba: vec![0; 256 * 224 * BYTES_PER_PIXEL],
            width: 256,
            height: 224,
            fps: NTSC_FPS,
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

impl SnesCore {
    /// Load a Super Nintendo ROM image. `battery` is used if the cartridge has
    /// battery-backed SRAM.
    pub fn load(rom: Vec<u8>, battery: Battery) -> Result<Self> {
        let mut save = BatterySave { battery, size: 0 };
        let config = SnesEmulatorConfig::default();
        let mut emu = SnesEmulator::create(rom, config, CoprocessorRoms::default(), &mut save)
            .map_err(|e| anyhow!("initializing jgenesis SNES core: {e}"))?;
        let mut frame = FrameBuf::new();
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

fn inputs_from_pad(pad: PadState<SnesButton>) -> SnesInputs {
    let mut joypad = SnesJoypadState::default();
    joypad.set_button(JgButton::Up, pad.contains(SnesButton::Up));
    joypad.set_button(JgButton::Down, pad.contains(SnesButton::Down));
    joypad.set_button(JgButton::Left, pad.contains(SnesButton::Left));
    joypad.set_button(JgButton::Right, pad.contains(SnesButton::Right));
    joypad.set_button(JgButton::A, pad.contains(SnesButton::A));
    joypad.set_button(JgButton::B, pad.contains(SnesButton::B));
    joypad.set_button(JgButton::X, pad.contains(SnesButton::X));
    joypad.set_button(JgButton::Y, pad.contains(SnesButton::Y));
    joypad.set_button(JgButton::L, pad.contains(SnesButton::L));
    joypad.set_button(JgButton::R, pad.contains(SnesButton::R));
    joypad.set_button(JgButton::Select, pad.contains(SnesButton::Select));
    joypad.set_button(JgButton::Start, pad.contains(SnesButton::Start));
    SnesInputs {
        p1: SnesController::Gamepad(joypad),
        p2: SnesController::None,
    }
}

impl Core for SnesCore {
    type Button = SnesButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            visible: Rect {
                x: 0,
                y: 0,
                w: self.frame.width,
                h: self.frame.height,
            },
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

    fn step(&mut self, pad: PadState<SnesButton>) -> Result<FrameOutput<'_>> {
        self.audio.samples.clear();
        let inputs = inputs_from_pad(pad);
        let mut poller = ConstantInputPoller(&inputs);
        loop {
            match self
                .emu
                .tick(&mut self.frame, &mut self.audio, &mut poller, &mut self.save)
                .map_err(|e| anyhow!("jgenesis SNES tick failed: {e}"))?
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
        format!("jgenesis {}", SnesEmulator::save_state_version())
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let state = self.emu.to_save_state();
        bincode::encode_to_vec(&state, bincode::config::standard())
            .context("jgenesis couldn't encode the SNES snapshot")
    }

    fn restore(&mut self, state: &[u8]) -> Result<()> {
        let (decoded, _): (SnesEmulator, usize) =
            bincode::decode_from_slice(state, bincode::config::standard())
                .map_err(|e| anyhow!("jgenesis refused the SNES snapshot: {e}"))?;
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

    /// Minimal valid 32 KiB LoROM SNES image whose reset handler loops forever
    /// (`bra *` = `0x80 0xFE` at `$8000`).
    fn minimal_snes_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        // Reset handler at $8000 (file offset 0): `bra -2`
        rom[0] = 0x80;
        rom[1] = 0xFE;
        // LoROM header at 0x7FC0..0x7FFF
        rom[0x7FC0..0x7FD5].copy_from_slice(b"MINIMAL TEST ROM     ");
        rom[0x7FD5] = 0x20; // LoROM
        rom[0x7FD6] = 0x00; // ROM only
        rom[0x7FD7] = 0x05; // 32 KiB
        rom[0x7FD8] = 0x00; // no SRAM
        rom[0x7FD9] = 0x01; // North America (NTSC)
        // Checksum complement + checksum (sum of bytes, XOR 0xFFFF)
        rom[0x7FDC] = 0xFF;
        rom[0x7FDD] = 0xFF;
        rom[0x7FDE] = 0x00;
        rom[0x7FDF] = 0x00;
        // Emulation-mode reset vector at 0x7FFC..0x7FFD -> $8000
        rom[0x7FFC] = 0x00;
        rom[0x7FFD] = 0x80;
        rom
    }

    #[test]
    fn boots_steps_and_roundtrips_snapshot() {
        let mut core =
            SnesCore::load(minimal_snes_rom(), Battery::open(Detached).unwrap()).unwrap();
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
}

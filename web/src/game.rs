//! The game being played, whatever the console.
//!
//! [`open`] hands a ROM to `emuneko_core::cores::open`, which picks its
//! core, and wraps whatever comes back in a [`Running`]. The page drives
//! it through [`Game`], which is object safe and says nothing about the
//! console, so nothing in this crate (drawing, sound, keyboard, touch)
//! names a console or a core.

use std::collections::HashSet;

use anyhow::Result;
use emuneko_core::cores::{self, Core, Frame, Options, Samples, VideoSpec, WithCore};
use emuneko_core::named::Named;
use emuneko_core::pad::PadState;
use emuneko_core::rom::{self, Console};
use emuneko_core::saves::{Battery, Detached};

use crate::keys::Keymap;
use crate::touch::{self, Held, Layout};

/// A loaded game, as the page sees it.
pub trait Game {
    /// The ROM's file name.
    fn name(&self) -> &str;
    /// `NES`, `GBA`.
    fn console(&self) -> &'static str;
    /// Emulated frames per second.
    fn frame_rate(&self) -> f64;
    /// The touch controls.
    fn layout(&self) -> &'static Layout;
    /// Which keys do what, in one line.
    fn help(&self) -> String;
    /// `code` (a `KeyboardEvent.code`) presses a button.
    fn uses_key(&self, code: &str) -> bool;
    /// Emulate one frame with these keys (codes) and touch buttons (names)
    /// held, handing its sound to `sound`.
    fn step(
        &mut self,
        keys: &HashSet<String>,
        touch: &Held,
        sound: &mut dyn FnMut(Samples),
    ) -> Result<()>;
    /// The latest frame's visible part.
    fn picture(&mut self) -> Frame<'_>;
    /// Extra state worth showing (the save, ...).
    fn status(&self) -> Option<String>;
}

/// Load a ROM (or a zip holding one) picked in the browser. Sound is asked
/// for at `sample_rate`. Saves aren't kept yet.
pub fn open(name: &str, data: Vec<u8>, sample_rate: u32) -> Result<Box<dyn Game>> {
    let rom = rom::from_bytes(name, data, None)?;
    let wrap = Wrap {
        name: rom.name.clone(),
        console: rom.console,
        sample_rate,
    };
    cores::open(rom, Battery::open(Detached)?, &Options::default(), wrap)
}

/// [`Running::new`], for whichever core the ROM needs.
struct Wrap {
    name: String,
    console: Console,
    sample_rate: u32,
}

impl WithCore for Wrap {
    type Output = Box<dyn Game>;
    fn with<C: Core + 'static>(self, core: C) -> Result<Box<dyn Game>> {
        Ok(Box::new(Running::new(
            self.name,
            self.console,
            core,
            self.sample_rate,
        )))
    }
}

/// Any core, made into a [`Game`].
pub struct Running<C: Core> {
    core: C,
    name: String,
    console: &'static str,
    spec: VideoSpec,
    keys: Keymap<C::Button>,
    layout: &'static Layout,
}

impl<C: Core> Running<C> {
    pub fn new(name: String, console: Console, mut core: C, sample_rate: u32) -> Self {
        core.set_audio(Some(sample_rate));
        Running {
            spec: core.video(),
            core,
            name,
            console: console.label(),
            keys: Keymap::defaults(),
            layout: touch::layout(console),
        }
    }
}

impl<C: Core> Game for Running<C> {
    fn name(&self) -> &str {
        &self.name
    }

    fn console(&self) -> &'static str {
        self.console
    }

    fn frame_rate(&self) -> f64 {
        self.spec.frame_rate
    }

    fn layout(&self) -> &'static Layout {
        self.layout
    }

    fn help(&self) -> String {
        self.keys.help()
    }

    fn uses_key(&self, code: &str) -> bool {
        self.keys.buttons(code).next().is_some()
    }

    fn step(
        &mut self,
        keys: &HashSet<String>,
        touch: &Held,
        sound: &mut dyn FnMut(Samples),
    ) -> Result<()> {
        let mut pad = PadState::default();
        for code in keys {
            for b in self.keys.buttons(code) {
                pad.insert(b);
            }
        }
        for name in touch {
            if let Some(b) = C::Button::from_name(name) {
                pad.insert(b);
            }
        }
        let out = self.core.step(pad)?;
        if let Some(s) = out.audio {
            sound(s);
        }
        Ok(())
    }

    fn picture(&mut self) -> Frame<'_> {
        let spec = self.spec;
        spec.crop(self.core.frame())
    }

    fn status(&self) -> Option<String> {
        cores::status_line(&self.core)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a real ROM if it's around (`roms/` isn't checked in).
    fn smoke(path: &str, console: &str, size: (usize, usize)) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        let Ok(data) = std::fs::read(&path) else {
            eprintln!("skipping: no {}", path.display());
            return;
        };
        let mut g = open("game.bin", data, 48_000).unwrap(); // by header
        assert_eq!(g.console(), console);
        let mut keys = HashSet::new();
        keys.insert("Enter".to_owned());
        let mut samples = 0;
        for _ in 0..30 {
            g.step(&keys, &Held::new(), &mut |s| {
                samples += s.interleaved().len()
            })
            .unwrap();
        }
        assert!(samples > 0);
        let p = g.picture();
        assert_eq!((p.width(), p.height()), size);
    }

    #[cfg(feature = "nes")]
    #[test]
    fn nes_rom() {
        smoke("../roms/nova.nes", "NES", (256, 224));
    }

    #[test]
    fn not_a_rom() {
        let e = open("notes.txt", b"hello".to_vec(), 48_000).err().unwrap();
        assert!(e.to_string().contains("can't tell"), "{e}");
    }
}

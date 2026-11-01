//! The boundary between an emulator core and the frontend.
//!
//! A [`Core`] takes one controller snapshot per frame and hands back a video
//! [`Frame`] plus that frame's audio [`Samples`]. Renderers, audio output and
//! input only see these types, never the emulator behind them, so any core
//! that can produce RGBA8 pixels and f32 PCM can be plugged in.

use anyhow::Result;

use crate::config::{Config, Console};
use crate::input::{Keymap, PadButton, PadState};
use crate::saves::SaveInfo;

pub mod frame;
pub mod gba;
pub mod nes;
pub mod samples;

pub use frame::{BYTES_PER_PIXEL, Frame, Rect};
pub use samples::{AudioFormat, Channels, Samples};

// --------------------------------------------------------------------------
// Console registry
// --------------------------------------------------------------------------

/// Every console the config knows: its `[bind.<name>]` section is accepted
/// and checked even when another console is running. Adding one here is all
/// the config needs.
pub const CONSOLES: &[Console] = &[
    Console::of::<nes::NesButton>(),
    Console::of::<gba::GbaButton>(),
];

/// Resolve `cfg` for console `B`, after rejecting unknown `[bind.*]`
/// sections and checking every known console's bindings.
pub fn keymap<B: PadButton>(cfg: &Config) -> Result<Keymap<B>> {
    cfg.check(CONSOLES)?;
    cfg.keymap::<B>()
}

// --------------------------------------------------------------------------
// The core trait
// --------------------------------------------------------------------------

/// What a core's video looks like, known before the first frame. The frame
/// size itself isn't here: a core may change resolution mid-game, so
/// consumers take it from each [`Frame`].
#[derive(Clone, Copy, Debug)]
pub struct VideoSpec {
    /// The part of the frame normally shown (e.g. without NES overscan).
    pub visible: Rect,
    /// Frames per second.
    pub frame_rate: f64,
}

/// Everything one call to [`Core::step`] produces.
pub struct FrameOutput<'a> {
    pub video: Frame<'a>,
    /// `None` when audio is off (see [`Core::set_audio`]).
    pub audio: Option<Samples<'a>>,
}

/// An emulator, as the frontend sees it.
pub trait Core {
    /// The console's controller buttons (see [`PadButton`]).
    type Button: PadButton;

    fn video(&self) -> VideoSpec;

    /// Ask for audio at `rate` Hz, or `None` to skip audio entirely (muted,
    /// headless). A core that can't resample reports its own rate in the
    /// returned [`Samples::format`].
    fn set_audio(&mut self, rate: Option<u32>);

    /// Emulate one frame with `pad` held for its duration.
    fn step(&mut self, pad: PadState<Self::Button>) -> Result<FrameOutput<'_>>;

    /// The most recent frame again, without emulating (redraw while paused or
    /// after a resize).
    fn frame(&mut self) -> Frame<'_>;

    /// Soft reset (the console's reset button).
    fn reset(&mut self);

    /// The game's battery save (cartridge SRAM, Flash, EEPROM, NES
    /// PRG-RAM), if it has one. A core gets its [`Battery`] at load, reads
    /// the stored save from it, and persists to it whenever the save memory
    /// is consistent and on drop; it never sees files. `None` (the default)
    /// for a game or core without battery saves.
    ///
    /// [`Battery`]: crate::saves::Battery
    fn save(&self) -> Option<SaveInfo> {
        None
    }

    /// Extra status-line text, if the core has any.
    fn status(&self) -> Option<String> {
        None
    }
}

/// The core's status-line text: its battery save first, then
/// [`Core::status`].
pub fn status_line<C: Core>(core: &C) -> Option<String> {
    let save = core.save().map(|s| {
        let mut t = format!("save {}", s.kind);
        if s.failed {
            t.push_str(", WRITE FAILED");
        }
        if !s.kept {
            t.push_str(", not kept");
        }
        t
    });
    match (save, core.status()) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    }
}

/// The part of `frame` to show: `spec.visible` unless `full`, falling back to
/// the whole frame if the core changed resolution and the rect no longer fits.
pub fn visible<'a>(frame: Frame<'a>, spec: &VideoSpec, full: bool) -> Frame<'a> {
    if full {
        return frame;
    }
    frame.crop(spec.visible).unwrap_or(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::keys::PhysKey;
    use crate::input::{Action, Command};
    use nes::NesButton;

    fn nes(toml: &str) -> Result<Keymap<NesButton>> {
        keymap(&Config::parse(toml)?)
    }

    fn err(toml: &str) -> String {
        format!("{:#}", nes(toml).unwrap_err())
    }

    #[test]
    fn defaults_are_valid() {
        assert!(Config::default().problems(CONSOLES).is_empty());
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../../config.example.toml");
        assert_eq!(nes(text).unwrap(), nes("").unwrap());
        let gba = |t: &str| keymap::<gba::GbaButton>(&Config::parse(t).unwrap()).unwrap();
        assert_eq!(gba(text), gba(""));
        let cfg = Config::parse(text).unwrap();
        assert!(cfg.problems(CONSOLES).is_empty());
        for c in CONSOLES {
            assert!(text.contains(&format!("[bind.{}]", c.name)), "{}", c.name);
        }
        assert!(text.contains("[graphics]\n"));
        assert_eq!(cfg.renderer(), Some(crate::graphics::RendererMode::Auto));
        // It's exactly what `emuneko config init` writes.
        assert_eq!(
            text,
            crate::config::doc::default_file(CONSOLES),
            "config.example.toml is stale: regenerate it with \
             `cargo run -- config init --force --config config.example.toml`"
        );
    }

    #[test]
    fn nes_section() {
        let km = nes("[commands]\npause = \"x\"\n[bind.nes]\nstart = \"p\"\n").unwrap();
        assert_eq!(
            km.get(PhysKey::Char('x')),
            Some(Action::Command(Command::Pause))
        );
        assert_eq!(
            km.get(PhysKey::Char('p')),
            Some(Action::Button(NesButton::Start))
        );
        assert_eq!(
            km.get(PhysKey::Char('k')),
            Some(Action::Button(NesButton::A))
        );
    }

    #[test]
    fn gba_section() {
        // The README's example: assigning `q` to L takes it from quit.
        let toml = "[bind.gba]\nl = [\"q\", \"u\"]\nr = \"e\"\n";
        let km = keymap::<gba::GbaButton>(&Config::parse(toml).unwrap()).unwrap();
        let b = |c| km.get(PhysKey::Char(c));
        assert_eq!(b('q'), Some(Action::Button(gba::GbaButton::L)));
        assert_eq!(b('e'), Some(Action::Button(gba::GbaButton::R)));
        assert_eq!(b('c'), None); // L's other default is replaced
        assert_eq!(b('k'), Some(Action::Button(gba::GbaButton::A)));
        // The NES section is still checked, and q stays quit there.
        assert_eq!(
            nes(toml).unwrap().get(PhysKey::Char('q')),
            Some(Action::Command(Command::Quit))
        );
    }

    #[test]
    fn unknown_console() {
        let e = err("[commands]\n[bind.snes]\na = \"x\"\n");
        assert!(
            e.contains("unknown console `snes`")
                && e.contains("line 2")
                && e.contains("`nes`, `gba`"),
            "{e}"
        );
    }

    #[test]
    fn bad_nes_button() {
        let e = err("[bind.nes]\njump = \"x\"\n");
        assert!(
            e.contains("line 2") && e.contains("unknown variant `jump`, expected one of `up`"),
            "{e}"
        );
    }
}

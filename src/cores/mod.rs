//! The boundary between an emulator core and the frontend.
//!
//! A [`Core`] takes one controller snapshot per frame and hands back a video
//! [`Frame`] plus that frame's audio [`Samples`]. Renderers, audio output and
//! input only see these types, never the emulator behind them, so any core
//! that can produce RGBA8 pixels and f32 PCM can be plugged in.

use anyhow::Result;

use crate::input::config::Config;
use crate::input::{Keymap, PadButton, PadState};

pub mod frame;
pub mod gba;
pub mod nes;
pub mod samples;

pub use frame::{BYTES_PER_PIXEL, Frame, Rect};
pub use samples::{AudioFormat, Channels, Samples};

// --------------------------------------------------------------------------
// Console registry
// --------------------------------------------------------------------------

/// A console the config knows about: its `[bind.<name>]` section is
/// accepted and checked even when another console is running.
pub struct Console {
    pub name: &'static str,
    check: fn(&Config) -> Result<()>,
}

impl Console {
    const fn of<B: PadButton>() -> Console {
        fn check<B: PadButton>(cfg: &Config) -> Result<()> {
            cfg.keymap::<B>().map(drop)
        }
        Console {
            name: B::CONSOLE,
            check: check::<B>,
        }
    }
}

/// Every console. Adding one here is all the config needs.
pub const CONSOLES: &[Console] = &[
    Console::of::<nes::NesButton>(),
    Console::of::<gba::GbaButton>(),
];

/// Resolve `cfg` for console `B`, after rejecting unknown `[bind.*]`
/// sections and checking every known console's bindings.
pub fn keymap<B: PadButton>(cfg: &Config) -> Result<Keymap<B>> {
    let names: Vec<&str> = CONSOLES.iter().map(|c| c.name).collect();
    cfg.check_consoles(&names)?;
    for c in CONSOLES {
        (c.check)(cfg)?;
    }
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

    /// Extra status-line text (e.g. the save type), if the core has any.
    fn status(&self) -> Option<String> {
        None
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
        for c in CONSOLES {
            (c.check)(&Config::default()).unwrap();
        }
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../../config.example.toml");
        assert_eq!(nes(text).unwrap(), nes("").unwrap());
        let gba = |t: &str| keymap::<gba::GbaButton>(&Config::parse(t).unwrap()).unwrap();
        assert_eq!(gba(text), gba(""));
        let cfg = Config::parse(text).unwrap();
        for c in CONSOLES {
            assert!(text.contains(&format!("[bind.{}]", c.name)), "{}", c.name);
            (c.check)(&cfg).unwrap();
        }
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

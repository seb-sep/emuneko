//! The boundary between an emulator core and the frontend.
//!
//! A [`Core`] takes one controller snapshot per frame and hands back a video
//! [`Frame`] plus that frame's audio [`Samples`]. Renderers, audio output and
//! input only see these types, never the emulator behind them, so any core
//! that can produce RGBA8 pixels and f32 PCM can be plugged in.

use anyhow::Result;

use crate::pad::{PadButton, PadState};
use crate::saves::SaveInfo;

pub mod frame;
pub mod gba;
pub mod genesis;
#[cfg(feature = "libretro")]
pub(crate) mod libretro;
pub mod nds;
pub mod nes;
mod open;
pub mod ps1;
pub mod samples;
pub mod snes;

pub use frame::{BYTES_PER_PIXEL, Frame, Rect};
pub use open::{Options, WithCore, open, supported};
pub use samples::{AudioFormat, Channels, Samples};

// --------------------------------------------------------------------------
// The core trait
// --------------------------------------------------------------------------

/// What a core's video looks like, known before the first frame. The frame
/// size itself isn't here: a core may change resolution mid-game, so
/// consumers take it from each [`Frame`].
#[derive(Clone, Copy, Debug)]
pub struct VideoSpec {
    /// The part of the frame normally shown (e.g. without NES overscan), or
    /// `None` to show each frame whole regardless of resolution changes.
    pub visible: Option<Rect>,
    /// Frames per second.
    pub frame_rate: f64,
    /// Pixels are always square (e.g. handheld LCDs like NDS's 512x192 or
    /// 256x384 dual-screen layouts); skip CRT non-square pixel stretching.
    pub square_pixels: bool,
}

/// Normalized pointer position in the rendered frame (`0.0..=1.0` on each
/// axis), present while the pointer is pressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
}

impl VideoSpec {
    /// The part of `frame` normally shown ([`visible`](Self::visible)), or
    /// the whole frame if no crop is configured or the rect no longer fits.
    pub fn crop<'a>(&self, frame: Frame<'a>) -> Frame<'a> {
        self.visible
            .and_then(|r| frame.crop(r).ok())
            .unwrap_or(frame)
    }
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

    /// The emulator and its version, e.g. "mGBA 0.10.5": recorded in
    /// snapshots, and in messages about them.
    fn emulator(&self) -> String;

    /// The whole console's state, as the emulator serializes it (game
    /// memory, save memory included, CPU, video, sound). Opaque outside
    /// the core; [`restore`](Self::restore) takes it back. Called between
    /// frames.
    fn snapshot(&mut self) -> Result<Vec<u8>>;

    /// Replace the console's state with one from
    /// [`snapshot`](Self::snapshot). An error, not a panic, for a state
    /// that isn't valid or that this emulator version can't load, and then
    /// the running game is as it was. The save memory comes back too, so
    /// the battery save follows it once it's next written.
    fn restore(&mut self, state: &[u8]) -> Result<()>;

    /// Extra status-line text, if the core has any.
    fn status(&self) -> Option<String> {
        None
    }

    /// The game's discs, if it has more than one to swap between.
    fn discs(&self) -> Option<Discs> {
        None
    }

    /// Swap to disc `i` (0-based, below [`Discs::count`]). The tray opens
    /// now and closes on the new disc a few frames later, so the game sees
    /// a disc change, as on the console. An error for a game with one disc.
    fn set_disc(&mut self, _i: usize) -> Result<()> {
        anyhow::bail!("this game has one disc")
    }

    /// Whether this console has a touchscreen or pointer input.
    fn has_pointer(&self) -> bool {
        false
    }

    /// Update pointer/touch state (`Some` while pressed, `None` when released).
    fn set_pointer(&mut self, _pointer: Option<Pointer>) {}

    /// Cycle between screen layouts (e.g. NDS dual-screen arrangements),
    /// returning the new layout's short label for the status notice.
    fn next_layout(&mut self) -> Option<&'static str> {
        None
    }
}

/// A multi-disc game's discs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Discs {
    pub count: usize,
    /// The disc in the drive (or being put in), from 0.
    pub current: usize,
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

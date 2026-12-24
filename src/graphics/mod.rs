//! Terminal video output. A [`Renderer`] turns RGBA [`Frame`]s into bytes for
//! the terminal; it knows about terminal cells, never about the core that
//! produced the frame.
//!
//! - [`halfblock`]: `▀` characters with truecolor SGR, works anywhere.
//! - [`kitty`]: real pixels over the kitty graphics protocol.

pub mod halfblock;
pub mod kitty;

pub use halfblock::HalfBlock;

use emuneko_core::cores::Frame;
use emuneko_core::named_enum;

// --------------------------------------------------------------------------
// Settings (`[graphics]` in the config, `--renderer` / `--kitty-transmit`)
// --------------------------------------------------------------------------

named_enum! {
    /// Video backend. `--renderer` overrides it.
    pub enum RendererMode {
        /// Kitty graphics if the terminal answers the graphics
        /// query at startup, else half-block.
        Auto = "auto",
        /// Unicode half-block characters in truecolor; works in
        /// any truecolor terminal.
        Halfblock = "halfblock",
        /// Real pixels over the kitty graphics protocol (kitty,
        /// Ghostty, WezTerm, ...), without falling back.
        Kitty = "kitty",
    }
    default = Auto;
}

named_enum! {
    /// Kitty graphics: how frames reach the terminal. `--kitty-transmit`
    /// overrides it.
    pub enum TransmitMode {
        /// Shared memory if the terminal can read our test
        /// object at startup, else direct.
        Auto = "auto",
        /// POSIX shared memory: fastest, but only for a terminal
        /// on the same machine.
        Shm = "shm",
        /// zlib + base64 inline in the escape codes; works over SSH.
        Direct = "direct",
    }
    default = Auto;
}

/// How much to stretch a `w` x `h` frame (horizontally, vertically) to
/// square pixels. Most frames already are; the SNES's hi-res modes are 512
/// wide on a 224-line screen (pixels half as wide as tall) and interlace is
/// 448 lines on a 256 wide one (half as tall as wide), and both cover the
/// same 4:3-ish picture as 256x224. The renderers show them at that
/// aspect: half-block averages the extra pixels away, kitty doubles the
/// other axis.
pub fn stretch(w: usize, h: usize) -> (usize, usize) {
    if w >= 2 * h {
        (1, 2)
    } else if h > w {
        (2, 1)
    } else {
        (1, 1)
    }
}

/// Per-frame encoding stats, for the status line and benchmarks.
#[derive(Default, Clone, Copy)]
pub struct Stats {
    /// Bytes produced for the terminal.
    pub bytes: usize,
    pub cells_changed: usize,
    pub cells_total: usize,
}

/// One encoded frame: the bytes to write to the terminal, unchanged, plus
/// stats. Borrowing the renderer means the bytes must be written (or copied)
/// before the next frame is rendered.
pub struct Rendered<'a> {
    pub bytes: &'a [u8],
    pub stats: Stats,
}

/// Where the rendered frame sits in the terminal, in 0-based cells.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
}

/// A terminal video backend. It only knows about RGBA frames and terminal
/// cells, never about the core that produced the frame.
pub trait Renderer {
    /// Terminal area available for the image, in cells. Cheap to call every
    /// frame; the layout is only recomputed when the area or the frame size
    /// changes.
    fn set_area(&mut self, cols: usize, rows: usize);
    /// Disable non-square CRT pixel stretching when the core's pixels are
    /// always square (e.g. handheld LCDs like NDS).
    fn set_square_pixels(&mut self, _square: bool) {}
    /// Force the next frame to be fully re-sent (e.g. after a screen clear).
    fn invalidate(&mut self);
    /// Encode `frame`, scaled to fit the area. `full` disables diffing/skipping.
    /// Encoding goes to an in-memory buffer and can't fail; writing the
    /// returned bytes to the terminal is the caller's job.
    fn render(&mut self, frame: &Frame<'_>, full: bool) -> Rendered<'_>;
    /// Image size in cells after the last render.
    fn image_cells(&self) -> (usize, usize);
    /// Image position and size in 0-based cells after the last render.
    fn viewport(&self) -> Viewport;
    /// Renderer-specific part of the status line.
    fn detail(&self) -> String;
}

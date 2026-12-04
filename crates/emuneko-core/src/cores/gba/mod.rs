//! The GBA core: mGBA 0.10.5 (built from source by `crates/mgba-sys`) behind
//! the [`Core`] trait, plus the GBA button enum. Nothing else outside the sys
//! crate knows about mGBA.
//!
//! The button enum is always compiled, so `[bind.gba]` stays valid config in
//! NES-only builds; the core itself needs the `gba` cargo feature.
//!
//! Saves: the frontend picks the path (next to the ROM). We read the file
//! and hand mGBA our own `VFile` over a heap buffer ([`vfile`]); mGBA's
//! savedata code maps it, and its sync (~15 frames after the game's last
//! write) and close write the file atomically (temp file, fsync, rename).
//! The save type is chosen in this order (see [`save_type::decide`]): the
//! existing file's size, mGBA's built-in per-game override table (applied by
//! reset), the ROM's library ID string (`FLASH1M_V…` etc.), else mGBA's
//! autodetection on first access.
//!
//! `tests_roms` drives the homebrew ROMs in `tests/roms/saves` through
//! every save type, growth path, crash, write failure and save state.

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "gba")]
pub use gba_core::GbaCore;
#[cfg(feature = "gba")]
pub use link::GbaLink;

/// The C library constants mGBA's VFile calls use: the host libc's, or on
/// wasm wasi-libc's (the libc crate has none for wasm32-unknown-unknown).
#[cfg(feature = "gba")]
mod clib {
    #[cfg(not(target_arch = "wasm32"))]
    pub use libc::{O_RDONLY, SEEK_CUR, SEEK_END, SEEK_SET};

    #[cfg(target_arch = "wasm32")]
    mod wasi {
        // wasi-libc's <fcntl.h>/<stdio.h> (WASI's whence values).
        pub const SEEK_SET: i32 = 0;
        pub const SEEK_CUR: i32 = 1;
        pub const SEEK_END: i32 = 2;
        pub const O_RDONLY: i32 = 0x0400_0000;
    }
    #[cfg(target_arch = "wasm32")]
    pub use wasi::*;
}

named_enum! {
    /// Game Boy Advance buttons.
    pub enum GbaButton {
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
        /// L (left shoulder).
        L = "l",
        /// R (right shoulder).
        R = "r",
        /// Select.
        Select = "select",
        /// Start.
        Start = "start",
    }
}

impl PadButton for GbaButton {
    const CONSOLE: &'static str = "gba";

    fn label(self) -> &'static str {
        match self {
            GbaButton::Up => "↑",
            GbaButton::Down => "↓",
            GbaButton::Left => "←",
            GbaButton::Right => "→",
            GbaButton::A => "A",
            GbaButton::B => "B",
            GbaButton::L => "L",
            GbaButton::R => "R",
            GbaButton::Select => "Sel",
            GbaButton::Start => "St",
        }
    }

    /// Same keys as the NES pad for the shared buttons. L/R: `u`/`i` sit
    /// above `j`/`k` (B/A), and `c`/`v` continue the `z`/`x` row.
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            GbaButton::Up => &["up", "w"],
            GbaButton::Down => &["down", "s"],
            GbaButton::Left => &["left", "a"],
            GbaButton::Right => &["right", "d"],
            GbaButton::A => &["x", "k"],
            GbaButton::B => &["z", "j"],
            GbaButton::L => &["u", "c"],
            GbaButton::R => &["i", "v"],
            GbaButton::Select => &["backspace", "space", "shift"],
            GbaButton::Start => &["enter", "kpenter"],
        }
    }
}

#[cfg(feature = "gba")]
mod gba_core;
#[cfg(feature = "gba")]
mod link;
#[cfg(feature = "gba")]
mod save_type;
#[cfg(all(test, feature = "gba"))]
mod tests_roms;
#[cfg(feature = "gba")]
mod vfile;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named::Named;
    use serde::Deserialize;
    use serde::de::value::{Error, StrDeserializer};

    #[test]
    fn names_match_serde() {
        for &b in GbaButton::ALL {
            let parsed = GbaButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

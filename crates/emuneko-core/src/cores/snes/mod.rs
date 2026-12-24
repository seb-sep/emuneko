//! The SNES: its button enum, the default jgenesis `snes-core` backend
//! (`snes` feature), and the opt-in Snes9x libretro backend (`snes9x` feature,
//! compiled out by default due to Snes9x's non-commercial license).
//!
//! The button enum is always compiled, so `[snes.bind]` stays valid config
//! in builds without SNES support (and in the browser app, which has none).

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "snes")]
pub use jgenesis::SnesCore;
#[cfg(all(feature = "snes9x", not(feature = "snes")))]
pub use snes9x::SnesCore;

#[cfg(feature = "snes")]
mod jgenesis;
#[cfg(feature = "snes9x")]
pub mod snes9x;

named_enum! {
    /// Super Nintendo controller (player 1).
    pub enum SnesButton {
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
        /// B (the bottom face button).
        B = "b",
        /// X (the top face button).
        X = "x",
        /// Y (the left face button).
        Y = "y",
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

impl PadButton for SnesButton {
    const CONSOLE: &'static str = "snes";

    fn label(self) -> &'static str {
        match self {
            SnesButton::Up => "↑",
            SnesButton::Down => "↓",
            SnesButton::Left => "←",
            SnesButton::Right => "→",
            SnesButton::A => "A",
            SnesButton::B => "B",
            SnesButton::X => "X",
            SnesButton::Y => "Y",
            SnesButton::L => "L",
            SnesButton::R => "R",
            SnesButton::Select => "Sel",
            SnesButton::Start => "St",
        }
    }

    /// The GBA's keys for the buttons both have (B and A on `z`/`x` and
    /// `j`/`k`, L and R on `c`/`v`). The top row above `j`/`k` holds the
    /// rest the way the pad does: Y above B and X above A (`u`/`i`), with
    /// the shoulders outside them (`y`/`o`).
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            SnesButton::Up => &["up", "w"],
            SnesButton::Down => &["down", "s"],
            SnesButton::Left => &["left", "a"],
            SnesButton::Right => &["right", "d"],
            SnesButton::A => &["x", "k"],
            SnesButton::B => &["z", "j"],
            SnesButton::X => &["i"],
            SnesButton::Y => &["u"],
            SnesButton::L => &["y", "c"],
            SnesButton::R => &["o", "v"],
            SnesButton::Select => &["backspace", "space", "shift"],
            SnesButton::Start => &["enter", "kpenter"],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named::Named;
    use serde::Deserialize;
    use serde::de::value::{Error, StrDeserializer};

    #[test]
    fn names_match_serde() {
        for &b in SnesButton::ALL {
            let parsed = SnesButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

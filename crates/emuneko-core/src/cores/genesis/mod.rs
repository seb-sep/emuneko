//! The Sega Genesis / Mega Drive: its 6-button controller enum and (with the
//! `genesis` feature) the jgenesis `genesis-core` backend.
//!
//! The button enum is always compiled, so `[genesis.bind]` stays valid config
//! in builds without Genesis support.

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "genesis")]
pub use jgenesis::GenesisCore;

#[cfg(feature = "genesis")]
mod jgenesis;

named_enum! {
    /// Sega Genesis 6-button controller (player 1).
    pub enum GenesisButton {
        /// Up on the D-pad.
        Up = "up",
        /// Down on the D-pad.
        Down = "down",
        /// Left on the D-pad.
        Left = "left",
        /// Right on the D-pad.
        Right = "right",
        /// A (left bottom face button).
        A = "a",
        /// B (middle bottom face button).
        B = "b",
        /// C (right bottom face button).
        C = "c",
        /// X (left top face button, 6-button pad).
        X = "x",
        /// Y (middle top face button, 6-button pad).
        Y = "y",
        /// Z (right top face button, 6-button pad).
        Z = "z",
        /// Mode (6-button pad).
        Mode = "mode",
        /// Start.
        Start = "start",
    }
}

impl PadButton for GenesisButton {
    const CONSOLE: &'static str = "genesis";

    fn label(self) -> &'static str {
        match self {
            GenesisButton::Up => "↑",
            GenesisButton::Down => "↓",
            GenesisButton::Left => "←",
            GenesisButton::Right => "→",
            GenesisButton::A => "A",
            GenesisButton::B => "B",
            GenesisButton::C => "C",
            GenesisButton::X => "X",
            GenesisButton::Y => "Y",
            GenesisButton::Z => "Z",
            GenesisButton::Mode => "Mode",
            GenesisButton::Start => "St",
        }
    }

    /// Bottom row A/B/C on `z`/`x`/`c` and `j`/`k`/`l`; top row X/Y/Z on
    /// `u`/`i`/`o` directly above `j`/`k`/`l`.
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            GenesisButton::Up => &["up", "w"],
            GenesisButton::Down => &["down", "s"],
            GenesisButton::Left => &["left", "a"],
            GenesisButton::Right => &["right", "d"],
            GenesisButton::A => &["z", "j"],
            GenesisButton::B => &["x", "k"],
            GenesisButton::C => &["c", "l"],
            GenesisButton::X => &["u"],
            GenesisButton::Y => &["i"],
            GenesisButton::Z => &["o"],
            GenesisButton::Mode => &["backspace", "space", "shift"],
            GenesisButton::Start => &["enter", "kpenter"],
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
        for &b in GenesisButton::ALL {
            let parsed =
                GenesisButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

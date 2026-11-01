//! The NES: its button enum and (with the `nes` feature) the tetanes core.
//! Nothing outside [`tetanes`] knows about tetanes or NES video/audio specs.
//!
//! The button enum is always compiled, so `[bind.nes]` stays valid config
//! in builds without NES support.

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "nes")]
pub use tetanes::TetanesCore;

#[cfg(feature = "nes")]
mod tetanes;

named_enum! {
    /// NES controller (player 1).
    pub enum NesButton {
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
        /// Select.
        Select = "select",
        /// Start.
        Start = "start",
    }
}

impl PadButton for NesButton {
    const CONSOLE: &'static str = "nes";

    fn label(self) -> &'static str {
        match self {
            NesButton::Up => "↑",
            NesButton::Down => "↓",
            NesButton::Left => "←",
            NesButton::Right => "→",
            NesButton::A => "A",
            NesButton::B => "B",
            NesButton::Select => "Sel",
            NesButton::Start => "St",
        }
    }

    fn default_keys(self) -> &'static [&'static str] {
        match self {
            NesButton::Up => &["up", "w"],
            NesButton::Down => &["down", "s"],
            NesButton::Left => &["left", "a"],
            NesButton::Right => &["right", "d"],
            NesButton::A => &["x", "k"],
            NesButton::B => &["z", "j"],
            NesButton::Select => &["backspace", "space", "shift"],
            NesButton::Start => &["enter", "kpenter"],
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
        for &b in NesButton::ALL {
            let parsed = NesButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

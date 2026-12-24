//! Nintendo DS: its button enum and (with the `nds` feature) the melonDS core.
//! Nothing outside [`melonds`] knows about melonDS.
//!
//! The button enum is always compiled, so `[bind.nds]` stays valid config in
//! builds without NDS support (and in the browser app).

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "nds")]
pub use melonds::NdsCore;

#[cfg(feature = "nds")]
mod melonds;

named_enum! {
    /// Nintendo DS buttons.
    pub enum NdsButton {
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

impl PadButton for NdsButton {
    const CONSOLE: &'static str = "nds";

    fn label(self) -> &'static str {
        match self {
            NdsButton::Up => "↑",
            NdsButton::Down => "↓",
            NdsButton::Left => "←",
            NdsButton::Right => "→",
            NdsButton::A => "A",
            NdsButton::B => "B",
            NdsButton::X => "X",
            NdsButton::Y => "Y",
            NdsButton::L => "L",
            NdsButton::R => "R",
            NdsButton::Select => "Sel",
            NdsButton::Start => "St",
        }
    }

    /// Same physical layout as `[bind.snes]`.
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            NdsButton::Up => &["up", "w"],
            NdsButton::Down => &["down", "s"],
            NdsButton::Left => &["left", "a"],
            NdsButton::Right => &["right", "d"],
            NdsButton::A => &["x", "k"],
            NdsButton::B => &["z", "j"],
            NdsButton::X => &["i"],
            NdsButton::Y => &["u"],
            NdsButton::L => &["y", "c"],
            NdsButton::R => &["o", "v"],
            NdsButton::Select => &["backspace", "space", "shift"],
            NdsButton::Start => &["enter", "kpenter"],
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
        for &b in NdsButton::ALL {
            let parsed = NdsButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

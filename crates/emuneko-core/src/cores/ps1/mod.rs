//! The PlayStation: its button enum and (with the `ps1` feature) the Beetle
//! PSX core. Nothing outside [`beetle`] knows about Beetle or libretro.
//!
//! The pad is the original digital one: no analog sticks, L3/R3 or rumble.
//! The button enum is always compiled, so `[bind.ps1]` stays valid config in
//! builds without PS1 support (and in the browser app, which has none).

use crate::named::named_enum;
use crate::pad::PadButton;

#[cfg(feature = "ps1")]
pub use beetle::{Ps1Core, Ps1Options};

#[cfg(feature = "ps1")]
mod beetle;

pub mod bios;

named_enum! {
    /// PlayStation digital pad (player 1).
    pub enum Ps1Button {
        /// Up on the D-pad.
        Up = "up",
        /// Down on the D-pad.
        Down = "down",
        /// Left on the D-pad.
        Left = "left",
        /// Right on the D-pad.
        Right = "right",
        /// Cross (the bottom face button).
        Cross = "cross",
        /// Circle (the right face button).
        Circle = "circle",
        /// Square (the left face button).
        Square = "square",
        /// Triangle (the top face button).
        Triangle = "triangle",
        /// L1 (left shoulder).
        L1 = "l1",
        /// R1 (right shoulder).
        R1 = "r1",
        /// L2 (left trigger).
        L2 = "l2",
        /// R2 (right trigger).
        R2 = "r2",
        /// Select.
        Select = "select",
        /// Start.
        Start = "start",
    }
}

impl PadButton for Ps1Button {
    const CONSOLE: &'static str = "ps1";

    fn label(self) -> &'static str {
        match self {
            Ps1Button::Up => "↑",
            Ps1Button::Down => "↓",
            Ps1Button::Left => "←",
            Ps1Button::Right => "→",
            Ps1Button::Cross => "✕",
            Ps1Button::Circle => "○",
            Ps1Button::Square => "□",
            Ps1Button::Triangle => "△",
            Ps1Button::L1 => "L1",
            Ps1Button::R1 => "R1",
            Ps1Button::L2 => "L2",
            Ps1Button::R2 => "R2",
            Ps1Button::Select => "Sel",
            Ps1Button::Start => "St",
        }
    }

    /// The SNES's keys by position: the bottom face button on `z`/`j`
    /// (SNES B), the right one on `x`/`k` (A), the left on `u` (Y) and the
    /// top on `i` (X), L1/R1 where the SNES has L/R, and the triggers on
    /// the number row and `f`/`g`, which nothing else uses. The PlayStation
    /// confirms with circle and cancels with cross, like the SNES's A and B.
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            Ps1Button::Up => &["up", "w"],
            Ps1Button::Down => &["down", "s"],
            Ps1Button::Left => &["left", "a"],
            Ps1Button::Right => &["right", "d"],
            Ps1Button::Circle => &["x", "k"],
            Ps1Button::Cross => &["z", "j"],
            Ps1Button::Triangle => &["i"],
            Ps1Button::Square => &["u"],
            Ps1Button::L1 => &["y", "c"],
            Ps1Button::R1 => &["o", "v"],
            Ps1Button::L2 => &["7", "f"],
            Ps1Button::R2 => &["9", "g"],
            Ps1Button::Select => &["backspace", "space", "shift"],
            Ps1Button::Start => &["enter", "kpenter"],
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
        for &b in Ps1Button::ALL {
            let parsed = Ps1Button::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }

    #[test]
    fn no_key_is_bound_twice() {
        let mut seen = std::collections::HashMap::new();
        for &b in Ps1Button::ALL {
            for k in b.default_keys() {
                assert!(seen.insert(*k, b).is_none(), "{k} is bound twice");
            }
        }
    }
}

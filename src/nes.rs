//! NES specifics on the input side: the button enum and how it reaches
//! tetanes. This is the seed of the NES core adapter; nothing else in the
//! input path knows what an NES pad looks like.

use serde::Deserialize;
use tetanes_core::control_deck::ControlDeck;
use tetanes_core::input::{JoypadBtnState, Player};

use crate::config::{Bind, Entry};
use crate::input::{PadButton, PadState};

/// Every button on an NES controller. Serde names are the config names.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NesButton {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    Select,
    Start,
}

impl PadButton for NesButton {
    const ID: &'static str = "nes";
    const ALL: &'static [NesButton] = &[
        NesButton::Up,
        NesButton::Down,
        NesButton::Left,
        NesButton::Right,
        NesButton::A,
        NesButton::B,
        NesButton::Select,
        NesButton::Start,
    ];

    fn name(self) -> &'static str {
        match self {
            NesButton::Up => "up",
            NesButton::Down => "down",
            NesButton::Left => "left",
            NesButton::Right => "right",
            NesButton::A => "a",
            NesButton::B => "b",
            NesButton::Select => "select",
            NesButton::Start => "start",
        }
    }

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

    fn section(bind: &Bind) -> &[Entry<Self>] {
        &bind.nes
    }
}

impl From<NesButton> for JoypadBtnState {
    fn from(b: NesButton) -> Self {
        match b {
            NesButton::Up => JoypadBtnState::UP,
            NesButton::Down => JoypadBtnState::DOWN,
            NesButton::Left => JoypadBtnState::LEFT,
            NesButton::Right => JoypadBtnState::RIGHT,
            NesButton::A => JoypadBtnState::A,
            NesButton::B => JoypadBtnState::B,
            NesButton::Select => JoypadBtnState::SELECT,
            NesButton::Start => JoypadBtnState::START,
        }
    }
}

pub fn set_pad(deck: &mut ControlDeck, pad: PadState<NesButton>) {
    let joypad = deck.joypad_mut(Player::One);
    for &b in NesButton::ALL {
        joypad.set_button(JoypadBtnState::from(b), pad.contains(b));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::value::{Error, StrDeserializer};

    #[test]
    fn names_match_serde() {
        for &b in NesButton::ALL {
            let parsed = NesButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

//! NES specifics on the input side: the pad layout and how a [`PadState`]
//! reaches tetanes. This is the seed of the NES core adapter; nothing else
//! in the input path knows what an NES pad looks like.

use tetanes_core::control_deck::ControlDeck;
use tetanes_core::input::{JoypadBtnState, Player};

use crate::input::{ButtonId, PadSpec, PadState};

/// `(id, status-line label, default keys, tetanes button)`, in pad order.
const BUTTONS: [(&str, &str, &[&str], JoypadBtnState); 8] = [
    ("up", "↑", &["up", "w"], JoypadBtnState::UP),
    ("down", "↓", &["down", "s"], JoypadBtnState::DOWN),
    ("left", "←", &["left", "a"], JoypadBtnState::LEFT),
    ("right", "→", &["right", "d"], JoypadBtnState::RIGHT),
    ("a", "A", &["x", "k"], JoypadBtnState::A),
    ("b", "B", &["z", "j"], JoypadBtnState::B),
    (
        "select",
        "Sel",
        &["backspace", "space", "shift"],
        JoypadBtnState::SELECT,
    ),
    ("start", "St", &["enter", "kpenter"], JoypadBtnState::START),
];

pub fn pad_spec() -> PadSpec {
    let table: Vec<(&str, &str, &[&str])> = BUTTONS
        .iter()
        .map(|(id, label, keys, _)| (*id, *label, *keys))
        .collect();
    PadSpec::from_table("nes", &table)
}

pub fn set_pad(deck: &mut ControlDeck, pad: PadState) {
    let joypad = deck.joypad_mut(Player::One);
    for (i, (.., btn)) in BUTTONS.iter().enumerate() {
        joypad.set_button(*btn, pad.contains(ButtonId(i as u8)));
    }
}

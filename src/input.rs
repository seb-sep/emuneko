//! Key events -> NES controller state and emulator commands.
//!
//! [`InputState`] tracks *physical keys* rather than buttons, so holding
//! `Right` and `D` and releasing one keeps the D-pad held. It's sampled once
//! per emulated frame; a key pressed and released between two samples still
//! counts as held for one frame, so quick taps are never lost.

use std::collections::HashSet;

use tetanes_core::input::JoypadBtnState;

use crate::keys::{Edge, KeyEvent, Mods, PhysKey};

// --------------------------------------------------------------------------
// Buttons + key mapping
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    Select,
    Start,
}

impl Button {
    pub const ALL: [Button; 8] = [
        Button::Up,
        Button::Down,
        Button::Left,
        Button::Right,
        Button::A,
        Button::B,
        Button::Select,
        Button::Start,
    ];

    pub fn nes(self) -> JoypadBtnState {
        match self {
            Button::Up => JoypadBtnState::UP,
            Button::Down => JoypadBtnState::DOWN,
            Button::Left => JoypadBtnState::LEFT,
            Button::Right => JoypadBtnState::RIGHT,
            Button::A => JoypadBtnState::A,
            Button::B => JoypadBtnState::B,
            Button::Select => JoypadBtnState::SELECT,
            Button::Start => JoypadBtnState::START,
        }
    }

    fn bit(self) -> u8 {
        1 << Button::ALL.iter().position(|&b| b == self).unwrap()
    }

    fn glyph(self) -> &'static str {
        match self {
            Button::Up => "↑",
            Button::Down => "↓",
            Button::Left => "←",
            Button::Right => "→",
            Button::A => "A",
            Button::B => "B",
            Button::Select => "Sel",
            Button::Start => "St",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "up" => Button::Up,
            "down" => Button::Down,
            "left" => Button::Left,
            "right" => Button::Right,
            "a" => Button::A,
            "b" => Button::B,
            "select" => Button::Select,
            "start" => Button::Start,
            _ => return None,
        })
    }
}

/// Default keymap, by physical key (US-layout names).
fn map_key(key: PhysKey) -> Option<Button> {
    use PhysKey::*;
    Some(match key {
        Up | Us('w') => Button::Up,
        Down | Us('s') => Button::Down,
        Left | Us('a') => Button::Left,
        Right | Us('d') => Button::Right,
        Us('x' | 'k') => Button::A,
        Us('z' | 'j') => Button::B,
        Enter | KpEnter => Button::Start,
        Backspace | Us(' ') | LeftShift | RightShift => Button::Select,
        _ => return None,
    })
}

/// Set of held NES buttons.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Buttons(u8);

impl Buttons {
    fn insert(&mut self, b: Button) {
        self.0 |= b.bit();
    }

    pub fn contains(self, b: Button) -> bool {
        self.0 & b.bit() != 0
    }

    /// Compact display like `←↑ A B` for the status line.
    pub fn display(self) -> String {
        let s: Vec<&str> = Button::ALL
            .iter()
            .filter(|&&b| self.contains(b))
            .map(|b| b.glyph())
            .collect();
        if s.is_empty() {
            "-".into()
        } else {
            s.join(" ")
        }
    }
}

// --------------------------------------------------------------------------
// Emulator commands
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Quit,
    Pause,
    Reset,
    ToggleStats,
}

/// Hotkeys, on key down only. Keys bound to commands never reach the pad.
pub fn command(ev: &KeyEvent) -> Option<Command> {
    use PhysKey::*;
    let cmd = match ev.key {
        Escape | Us('q') => Command::Quit,
        Us('c') if ev.mods.contains(Mods::CTRL) => Command::Quit,
        Us('p') => Command::Pause,
        Us('r') => Command::Reset,
        Tab => Command::ToggleStats,
        _ => return None,
    };
    Some(cmd)
}

// --------------------------------------------------------------------------
// Per-frame key state
// --------------------------------------------------------------------------

#[derive(Default)]
pub struct InputState {
    held: HashSet<PhysKey>,
    /// Pressed since the last [`sample`](Self::sample), even if released again.
    tapped: HashSet<PhysKey>,
}

impl InputState {
    pub fn apply(&mut self, ev: &KeyEvent) {
        if map_key(ev.key).is_none() {
            return;
        }
        match ev.edge {
            Edge::Down => {
                self.held.insert(ev.key);
                self.tapped.insert(ev.key);
            }
            Edge::Up => {
                self.held.remove(&ev.key);
            }
        }
    }

    /// Drop everything (focus lost: releases elsewhere never arrive).
    pub fn release_all(&mut self) {
        self.held.clear();
        self.tapped.clear();
    }

    /// Buttons for the next emulated frame.
    pub fn sample(&mut self) -> Buttons {
        let mut b = Buttons::default();
        for k in self.held.iter().chain(&self.tapped) {
            if let Some(btn) = map_key(*k) {
                b.insert(btn);
            }
        }
        self.tapped.clear();
        b
    }
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(key: PhysKey, edge: Edge) -> KeyEvent {
        KeyEvent {
            key,
            edge,
            mods: Mods::NONE,
        }
    }

    #[test]
    fn press_hold_release() {
        let mut s = InputState::default();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Us('x'), Edge::Down));
        let b = s.sample();
        assert!(b.contains(Button::Right) && b.contains(Button::A));
        s.apply(&ev(PhysKey::Us('x'), Edge::Up));
        let b = s.sample();
        assert!(b.contains(Button::Right) && !b.contains(Button::A));
        // Held with no further events: still held.
        assert!(s.sample().contains(Button::Right));
    }

    #[test]
    fn two_keys_same_button() {
        let mut s = InputState::default();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Us('d'), Edge::Down));
        s.apply(&ev(PhysKey::Us('d'), Edge::Up));
        assert!(s.sample().contains(Button::Right));
        s.apply(&ev(PhysKey::Right, Edge::Up));
        assert!(!s.sample().contains(Button::Right));
    }

    #[test]
    fn tap_within_one_frame_is_kept() {
        let mut s = InputState::default();
        s.apply(&ev(PhysKey::Us('z'), Edge::Down));
        s.apply(&ev(PhysKey::Us('z'), Edge::Up));
        assert_eq!(s.sample().display(), "B");
        assert_eq!(s.sample().display(), "-");
    }

    #[test]
    fn focus_loss_clears() {
        let mut s = InputState::default();
        s.apply(&ev(PhysKey::Left, Edge::Down));
        s.release_all();
        assert_eq!(s.sample().display(), "-");
    }

    #[test]
    fn commands() {
        let ctrl_c = KeyEvent {
            key: PhysKey::Us('c'),
            edge: Edge::Down,
            mods: Mods::CTRL,
        };
        assert_eq!(command(&ctrl_c), Some(Command::Quit));
        assert_eq!(command(&ev(PhysKey::Us('c'), Edge::Down)), None);
        assert_eq!(
            command(&ev(PhysKey::Tab, Edge::Down)),
            Some(Command::ToggleStats)
        );
        assert_eq!(command(&ev(PhysKey::Us('x'), Edge::Down)), None);
    }
}

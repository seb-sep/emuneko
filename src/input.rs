//! Key events -> NES controller state and emulator commands, via a
//! [`Keymap`] (built from the config file, see [`crate::config`]).
//!
//! [`InputState`] tracks *physical keys* rather than buttons, so holding
//! `Right` and `D` and releasing one keeps the D-pad held. It's sampled once
//! per emulated frame; a key pressed and released between two samples still
//! counts as held for one frame, so quick taps are never lost.

use std::collections::{HashMap, HashSet};

use tetanes_core::input::JoypadBtnState;

use crate::config::{CTRL_C, Config};
use crate::keys::{Chord, Edge, KeyEvent, PhysKey};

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

    /// Name in the config file and `--hold`.
    pub fn name(self) -> &'static str {
        match self {
            Button::Up => "up",
            Button::Down => "down",
            Button::Left => "left",
            Button::Right => "right",
            Button::A => "a",
            Button::B => "b",
            Button::Select => "select",
            Button::Start => "start",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        let s = s.to_ascii_lowercase();
        Button::ALL.into_iter().find(|b| b.name() == s)
    }
}

/// Set of held NES buttons.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Buttons(u8);

impl Buttons {
    fn insert(&mut self, b: Button) {
        self.0 |= b.bit();
    }

    fn union(self, other: Buttons) -> Buttons {
        Buttons(self.0 | other.0)
    }

    fn is_empty(self) -> bool {
        self.0 == 0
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

impl Command {
    /// Name in the config file.
    pub fn name(self) -> &'static str {
        match self {
            Command::Quit => "quit",
            Command::Pause => "pause",
            Command::Reset => "reset",
            Command::ToggleStats => "stats",
        }
    }
}

// --------------------------------------------------------------------------
// Keymap
// --------------------------------------------------------------------------

/// Resolved bindings: physical key -> pad buttons, chord -> command.
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    pad: HashMap<PhysKey, Buttons>,
    commands: Vec<(Chord, Command)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Config::default()
            .keymap()
            .expect("built-in bindings are valid")
    }
}

impl Keymap {
    pub(crate) fn empty() -> Self {
        Keymap {
            pad: HashMap::new(),
            commands: Vec::new(),
        }
    }

    pub(crate) fn bind_button(&mut self, key: PhysKey, b: Button) {
        self.pad.entry(key).or_default().insert(b);
    }

    pub(crate) fn bind_command(&mut self, chord: Chord, c: Command) {
        if !self.commands.contains(&(chord, c)) {
            self.commands.push((chord, c));
        }
    }

    fn buttons(&self, key: PhysKey) -> Buttons {
        self.pad.get(&key).copied().unwrap_or_default()
    }

    pub fn buttons_for(&self, key: PhysKey) -> Vec<Button> {
        let b = self.buttons(key);
        Button::ALL.into_iter().filter(|x| b.contains(*x)).collect()
    }

    pub(crate) fn command_for(&self, chord: Chord) -> Option<Command> {
        self.commands
            .iter()
            .find(|(c, _)| *c == chord)
            .map(|(_, cmd)| *cmd)
    }

    /// The command for a key event, if any. A binding matches when its
    /// modifiers are held (extra ones are fine: `q` also fires on Shift+Q);
    /// the binding with the most modifiers wins. Ctrl+C always quits.
    /// Keys that hit a command never reach the pad.
    pub fn command(&self, ev: &KeyEvent) -> Option<Command> {
        if ev.key == CTRL_C.key && ev.mods.contains(CTRL_C.mods) {
            return Some(Command::Quit);
        }
        self.commands
            .iter()
            .filter(|(c, _)| c.key == ev.key && ev.mods.contains(c.mods))
            .max_by_key(|(c, _)| c.mods.count())
            .map(|(_, cmd)| *cmd)
    }
}

// --------------------------------------------------------------------------
// Per-frame key state
// --------------------------------------------------------------------------

#[derive(Default)]
pub struct InputState {
    keymap: Keymap,
    held: HashSet<PhysKey>,
    /// Pressed since the last [`sample`](Self::sample), even if released again.
    tapped: HashSet<PhysKey>,
}

impl InputState {
    pub fn new(keymap: Keymap) -> Self {
        InputState {
            keymap,
            ..Default::default()
        }
    }

    pub fn command(&self, ev: &KeyEvent) -> Option<Command> {
        self.keymap.command(ev)
    }

    pub fn apply(&mut self, ev: &KeyEvent) {
        if self.keymap.buttons(ev.key).is_empty() {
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
        let b = self
            .held
            .iter()
            .chain(&self.tapped)
            .fold(Buttons::default(), |b, k| b.union(self.keymap.buttons(*k)));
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
    use crate::keys::Mods;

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
        let km = Keymap::default();
        let ctrl_c = KeyEvent {
            key: PhysKey::Us('c'),
            edge: Edge::Down,
            mods: Mods::CTRL,
        };
        assert_eq!(km.command(&ctrl_c), Some(Command::Quit));
        assert_eq!(km.command(&ev(PhysKey::Us('c'), Edge::Down)), None);
        assert_eq!(
            km.command(&ev(PhysKey::Tab, Edge::Down)),
            Some(Command::ToggleStats)
        );
        assert_eq!(km.command(&ev(PhysKey::Us('x'), Edge::Down)), None);
        let shift_q = KeyEvent {
            mods: Mods::SHIFT,
            ..ev(PhysKey::Us('q'), Edge::Down)
        };
        assert_eq!(km.command(&shift_q), Some(Command::Quit));
    }

    #[test]
    fn one_key_two_buttons() {
        let mut km = Keymap::empty();
        km.bind_button(PhysKey::Us('e'), Button::Up);
        km.bind_button(PhysKey::Us('e'), Button::Right);
        let mut s = InputState::new(km);
        s.apply(&ev(PhysKey::Us('e'), Edge::Down));
        assert_eq!(s.sample().display(), "↑ →");
    }
}

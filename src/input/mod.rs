//! Key events -> controller state and emulator commands.
//!
//! Each console has a rigid button enum implementing [`PadButton`], defined
//! next to its core; this module knows none of them. The config deserializes straight into those
//! enums, and is resolved into a [`Keymap<B>`]: a runtime table from each
//! physical key to exactly one [`Action<B>`] (a [`Command`] or a button).
//!
//! [`InputState`] tracks *physical keys* rather than buttons, so holding
//! `Right` and `D` and releasing one keeps the D-pad held. It's sampled once
//! per emulated frame; a key pressed and released between two samples still
//! counts as held for one frame, so quick taps are never lost.

use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::hash::Hash;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::DeserializeOwned;

pub mod config;
pub mod keys;
pub mod kitty;

use keys::{Edge, KeyEvent, Mods, PhysKey};

// --------------------------------------------------------------------------
// Pad buttons
// --------------------------------------------------------------------------

/// One console's buttons. Implemented by a fieldless enum whose serde names
/// are its config names (`#[serde(rename_all = "lowercase")]`).
pub trait PadButton:
    Copy + Eq + Ord + Hash + Debug + DeserializeOwned + Send + Sync + 'static
{
    /// Console name, used for its config section `[bind.<CONSOLE>]`.
    const CONSOLE: &'static str;
    /// Every button, in display order (at most 32).
    const ALL: &'static [Self];

    /// Name in the config file and `--hold`; must match the serde name.
    fn name(self) -> &'static str;
    /// Short label for the status line.
    fn label(self) -> &'static str;
    /// Built-in key names.
    fn default_keys(self) -> &'static [&'static str];

    fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        Self::ALL.iter().copied().find(|b| b.name() == name)
    }

    fn names() -> String {
        let v: Vec<&str> = Self::ALL.iter().map(|b| b.name()).collect();
        v.join(", ")
    }

    fn bit(self) -> u32 {
        let i = Self::ALL.iter().position(|b| *b == self).unwrap();
        1 << i
    }
}

/// Held buttons of one console.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PadState<B> {
    bits: u32,
    _b: PhantomData<B>,
}

impl<B> Default for PadState<B> {
    fn default() -> Self {
        PadState {
            bits: 0,
            _b: PhantomData,
        }
    }
}

impl<B: PadButton> PadState<B> {
    pub fn insert(&mut self, b: B) {
        self.bits |= b.bit();
    }

    pub fn contains(self, b: B) -> bool {
        self.bits & b.bit() != 0
    }

    /// Compact display like `← ↑ A B` for the status line.
    pub fn display(self) -> String {
        let s: Vec<&str> = B::ALL
            .iter()
            .filter(|b| self.contains(**b))
            .map(|b| b.label())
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Quit,
    Pause,
    Reset,
    #[serde(rename = "stats")]
    ToggleStats,
}

impl Command {
    pub const ALL: [Command; 4] = [
        Command::Quit,
        Command::Pause,
        Command::Reset,
        Command::ToggleStats,
    ];

    /// Name in the config file; must match the serde name.
    pub fn name(self) -> &'static str {
        match self {
            Command::Quit => "quit",
            Command::Pause => "pause",
            Command::Reset => "reset",
            Command::ToggleStats => "stats",
        }
    }

    pub fn default_keys(self) -> &'static [&'static str] {
        match self {
            Command::Quit => &["escape", "q"],
            Command::Pause => &["p"],
            Command::Reset => &["r"],
            Command::ToggleStats => &["tab"],
        }
    }
}

// --------------------------------------------------------------------------
// Keymap
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action<B> {
    Command(Command),
    Button(B),
}

/// Resolved bindings: each physical key does at most one thing. Built (and
/// validated) by [`config::Config::keymap`].
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap<B>(HashMap<PhysKey, Action<B>>);

impl<B> Default for Keymap<B> {
    fn default() -> Self {
        Keymap(HashMap::new())
    }
}

impl<B: PadButton> Keymap<B> {
    /// Bind `key`, returning the action it already had, if any.
    pub(crate) fn bind(&mut self, key: PhysKey, action: Action<B>) -> Option<Action<B>> {
        self.0.insert(key, action)
    }

    pub fn get(&self, key: PhysKey) -> Option<Action<B>> {
        self.0.get(&key).copied()
    }

    pub fn button(&self, key: PhysKey) -> Option<B> {
        match self.get(key) {
            Some(Action::Button(b)) => Some(b),
            _ => None,
        }
    }

    /// The command for a key event, if any. Modifiers are ignored, except
    /// that Ctrl+C always quits.
    pub fn command(&self, ev: &KeyEvent) -> Option<Command> {
        if ev.key == PhysKey::Char('c') && ev.mods.contains(Mods::CTRL) {
            return Some(Command::Quit);
        }
        match self.get(ev.key) {
            Some(Action::Command(c)) => Some(c),
            _ => None,
        }
    }
}

// --------------------------------------------------------------------------
// Per-frame key state
// --------------------------------------------------------------------------

pub struct InputState<B> {
    keymap: Keymap<B>,
    held: HashSet<PhysKey>,
    /// Pressed since the last [`sample`](Self::sample), even if released again.
    tapped: HashSet<PhysKey>,
}

impl<B: PadButton> InputState<B> {
    pub fn new(keymap: Keymap<B>) -> Self {
        InputState {
            keymap,
            held: HashSet::new(),
            tapped: HashSet::new(),
        }
    }

    pub fn command(&self, ev: &KeyEvent) -> Option<Command> {
        self.keymap.command(ev)
    }

    pub fn apply(&mut self, ev: &KeyEvent) {
        if self.keymap.button(ev.key).is_none() {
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

    /// Pad state for the next emulated frame.
    pub fn sample(&mut self) -> PadState<B> {
        let mut pad = PadState::default();
        for k in self.held.iter().chain(&self.tapped) {
            if let Some(b) = self.keymap.button(*k) {
                pad.insert(b);
            }
        }
        self.tapped.clear();
        pad
    }
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

/// A made-up console for tests, so this module needs no real core.
#[cfg(test)]
pub(crate) mod test_pad {
    use super::PadButton;
    use serde::Deserialize;

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Btn {
        Up,
        Right,
        A,
        B,
        Select,
    }

    impl PadButton for Btn {
        const CONSOLE: &'static str = "toy";
        const ALL: &'static [Btn] = &[Btn::Up, Btn::Right, Btn::A, Btn::B, Btn::Select];

        fn name(self) -> &'static str {
            match self {
                Btn::Up => "up",
                Btn::Right => "right",
                Btn::A => "a",
                Btn::B => "b",
                Btn::Select => "select",
            }
        }

        fn label(self) -> &'static str {
            match self {
                Btn::Up => "↑",
                Btn::Right => "→",
                Btn::A => "A",
                Btn::B => "B",
                Btn::Select => "Sel",
            }
        }

        fn default_keys(self) -> &'static [&'static str] {
            match self {
                Btn::Up => &["up", "w"],
                Btn::Right => &["right", "d"],
                Btn::A => &["x", "k"],
                Btn::B => &["z", "j"],
                Btn::Select => &["backspace", "space", "shift"],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_pad::Btn;
    use super::*;

    fn state() -> InputState<Btn> {
        let mut km = Keymap::default();
        km.bind(PhysKey::Right, Action::Button(Btn::Right));
        km.bind(PhysKey::Char('d'), Action::Button(Btn::Right));
        km.bind(PhysKey::Char('x'), Action::Button(Btn::A));
        km.bind(PhysKey::Char('z'), Action::Button(Btn::B));
        km.bind(PhysKey::Char('q'), Action::Command(Command::Quit));
        InputState::new(km)
    }

    fn ev(key: PhysKey, edge: Edge) -> KeyEvent {
        KeyEvent {
            key,
            edge,
            mods: Mods::NONE,
        }
    }

    fn shown(s: &mut InputState<Btn>) -> String {
        s.sample().display()
    }

    #[test]
    fn press_hold_release() {
        let mut s = state();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Char('x'), Edge::Down));
        assert_eq!(shown(&mut s), "→ A");
        s.apply(&ev(PhysKey::Char('x'), Edge::Up));
        assert_eq!(shown(&mut s), "→");
        // Held with no further events: still held.
        assert_eq!(shown(&mut s), "→");
    }

    #[test]
    fn two_keys_same_button() {
        let mut s = state();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Char('d'), Edge::Down));
        s.apply(&ev(PhysKey::Char('d'), Edge::Up));
        assert_eq!(shown(&mut s), "→");
        s.apply(&ev(PhysKey::Right, Edge::Up));
        assert_eq!(shown(&mut s), "-");
    }

    #[test]
    fn tap_within_one_frame_is_kept() {
        let mut s = state();
        s.apply(&ev(PhysKey::Char('z'), Edge::Down));
        s.apply(&ev(PhysKey::Char('z'), Edge::Up));
        assert_eq!(shown(&mut s), "B");
        assert_eq!(shown(&mut s), "-");
    }

    #[test]
    fn focus_loss_clears() {
        let mut s = state();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.release_all();
        assert_eq!(shown(&mut s), "-");
    }

    #[test]
    fn commands_ignore_mods_and_ctrl_c_quits() {
        let s = state();
        let with = |key, mods| KeyEvent {
            mods,
            ..ev(key, Edge::Down)
        };
        assert_eq!(
            s.command(&with(PhysKey::Char('q'), Mods::NONE)),
            Some(Command::Quit)
        );
        assert_eq!(
            s.command(&with(PhysKey::Char('q'), Mods::SHIFT)),
            Some(Command::Quit)
        );
        assert_eq!(
            s.command(&with(PhysKey::Char('c'), Mods::CTRL)),
            Some(Command::Quit)
        );
        assert_eq!(s.command(&with(PhysKey::Char('c'), Mods::NONE)), None);
        assert_eq!(s.command(&with(PhysKey::Char('x'), Mods::NONE)), None);
    }

    #[test]
    fn command_names_match_serde() {
        for c in Command::ALL {
            let parsed: Command =
                serde::Deserialize::deserialize(serde::de::value::StrDeserializer::<
                    serde::de::value::Error,
                >::new(c.name()))
                .unwrap();
            assert_eq!(parsed, c);
        }
    }
}

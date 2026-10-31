//! Key events -> controller state and emulator commands.
//!
//! What can be bound is described by an [`InputSpec`]: the frontend's own
//! [`Command`]s plus the running core's [`PadSpec`] (its buttons, labels and
//! default keys). The config file is resolved against it into a [`Keymap`]
//! (see [`crate::config`]), which maps each physical key to exactly one
//! [`Action`].
//!
//! [`InputState`] tracks *physical keys* rather than buttons, so holding
//! `Right` and `D` and releasing one keeps the D-pad held. It's sampled once
//! per emulated frame; a key pressed and released between two samples still
//! counts as held for one frame, so quick taps are never lost.

use std::collections::{HashMap, HashSet};

use crate::keys::{Edge, KeyEvent, Mods, PhysKey};

// --------------------------------------------------------------------------
// Specs
// --------------------------------------------------------------------------

/// Everything bindable in a session: global commands plus one pad.
#[derive(Clone, Debug)]
pub struct InputSpec {
    pub commands: Vec<CommandSpec>,
    pub pad: PadSpec,
}

impl InputSpec {
    /// The built-in commands with `pad`.
    pub fn new(pad: PadSpec) -> Self {
        InputSpec {
            commands: Command::defaults(),
            pad,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CommandSpec {
    pub command: Command,
    pub default_keys: Vec<PhysKey>,
}

/// A core's controller: its buttons, in the core's order. Owned data so a
/// core can build it at runtime (e.g. from libretro input descriptors).
#[derive(Clone, Debug)]
pub struct PadSpec {
    /// Config section name: `[bind.<id>]`.
    pub id: String,
    pub buttons: Vec<ButtonSpec>,
}

#[derive(Clone, Debug)]
pub struct ButtonSpec {
    /// Name in the config file and `--hold`.
    pub id: String,
    /// Short label for the status line.
    pub label: String,
    pub default_keys: Vec<PhysKey>,
}

impl PadSpec {
    /// Build from a static table of `(id, label, default key names)`.
    /// Panics on a bad default key name (a bug in the table).
    pub fn from_table(id: &str, table: &[(&str, &str, &[&str])]) -> Self {
        assert!(table.len() <= PadState::MAX_BUTTONS, "too many buttons");
        PadSpec {
            id: id.into(),
            buttons: table
                .iter()
                .map(|(id, label, keys)| ButtonSpec {
                    id: (*id).into(),
                    label: (*label).into(),
                    default_keys: parse_defaults(keys),
                })
                .collect(),
        }
    }

    pub fn button(&self, id: &str) -> Option<ButtonId> {
        let id = id.to_ascii_lowercase();
        self.buttons
            .iter()
            .position(|b| b.id == id)
            .map(|i| ButtonId(i as u8))
    }

    pub fn button_ids(&self) -> String {
        self.buttons
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn parse_defaults(names: &[&str]) -> Vec<PhysKey> {
    names
        .iter()
        .flat_map(|n| PhysKey::parse_name(n).expect("default key names parse"))
        .collect()
}

/// Index into [`PadSpec::buttons`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ButtonId(pub u8);

/// Held buttons; bit `i` is `PadSpec::buttons[i]`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PadState(u32);

impl PadState {
    pub const MAX_BUTTONS: usize = 32;

    pub fn insert(&mut self, b: ButtonId) {
        self.0 |= 1 << b.0;
    }

    pub fn contains(self, b: ButtonId) -> bool {
        self.0 & (1 << b.0) != 0
    }

    /// Compact display like `← ↑ A B` for the status line.
    pub fn display(self, spec: &PadSpec) -> String {
        let s: Vec<&str> = (0..spec.buttons.len())
            .filter(|&i| self.contains(ButtonId(i as u8)))
            .map(|i| spec.buttons[i].label.as_str())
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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

    fn defaults() -> Vec<CommandSpec> {
        [
            (Command::Quit, &["escape", "q"][..]),
            (Command::Pause, &["p"]),
            (Command::Reset, &["r"]),
            (Command::ToggleStats, &["tab"]),
        ]
        .into_iter()
        .map(|(command, keys)| CommandSpec {
            command,
            default_keys: parse_defaults(keys),
        })
        .collect()
    }
}

// --------------------------------------------------------------------------
// Keymap
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Command(Command),
    Button(ButtonId),
}

/// Resolved bindings: each physical key does at most one thing. Built (and
/// validated) by [`crate::config::Config::keymap`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keymap(HashMap<PhysKey, Action>);

impl Keymap {
    /// Bind `key`, returning the action it already had, if any.
    pub(crate) fn bind(&mut self, key: PhysKey, action: Action) -> Option<Action> {
        self.0.insert(key, action)
    }

    pub fn get(&self, key: PhysKey) -> Option<Action> {
        self.0.get(&key).copied()
    }

    fn button(&self, key: PhysKey) -> Option<ButtonId> {
        match self.get(key) {
            Some(Action::Button(b)) => Some(b),
            _ => None,
        }
    }

    /// The command for a key event, if any. Modifiers are ignored, except
    /// that Ctrl+C always quits.
    pub fn command(&self, ev: &KeyEvent) -> Option<Command> {
        if ev.key == PhysKey::Us('c') && ev.mods.contains(Mods::CTRL) {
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
    pub fn sample(&mut self) -> PadState {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> PadSpec {
        PadSpec::from_table(
            "test",
            &[
                ("right", "→", &["right", "d"]),
                ("a", "A", &["x"]),
                ("b", "B", &["z"]),
            ],
        )
    }

    fn state() -> InputState {
        let s = spec();
        let mut km = Keymap::default();
        for (i, b) in s.buttons.iter().enumerate() {
            for k in &b.default_keys {
                km.bind(*k, Action::Button(ButtonId(i as u8)));
            }
        }
        km.bind(PhysKey::Us('q'), Action::Command(Command::Quit));
        InputState::new(km)
    }

    fn ev(key: PhysKey, edge: Edge) -> KeyEvent {
        KeyEvent {
            key,
            edge,
            mods: Mods::NONE,
        }
    }

    fn shown(s: &mut InputState) -> String {
        s.sample().display(&spec())
    }

    #[test]
    fn press_hold_release() {
        let mut s = state();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Us('x'), Edge::Down));
        assert_eq!(shown(&mut s), "→ A");
        s.apply(&ev(PhysKey::Us('x'), Edge::Up));
        assert_eq!(shown(&mut s), "→");
        // Held with no further events: still held.
        assert_eq!(shown(&mut s), "→");
    }

    #[test]
    fn two_keys_same_button() {
        let mut s = state();
        s.apply(&ev(PhysKey::Right, Edge::Down));
        s.apply(&ev(PhysKey::Us('d'), Edge::Down));
        s.apply(&ev(PhysKey::Us('d'), Edge::Up));
        assert_eq!(shown(&mut s), "→");
        s.apply(&ev(PhysKey::Right, Edge::Up));
        assert_eq!(shown(&mut s), "-");
    }

    #[test]
    fn tap_within_one_frame_is_kept() {
        let mut s = state();
        s.apply(&ev(PhysKey::Us('z'), Edge::Down));
        s.apply(&ev(PhysKey::Us('z'), Edge::Up));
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
            s.command(&with(PhysKey::Us('q'), Mods::NONE)),
            Some(Command::Quit)
        );
        assert_eq!(
            s.command(&with(PhysKey::Us('q'), Mods::SHIFT)),
            Some(Command::Quit)
        );
        assert_eq!(
            s.command(&with(PhysKey::Us('c'), Mods::CTRL)),
            Some(Command::Quit)
        );
        assert_eq!(s.command(&with(PhysKey::Us('c'), Mods::NONE)), None);
        assert_eq!(s.command(&with(PhysKey::Us('x'), Mods::NONE)), None);
    }

    #[test]
    fn pad_spec_lookup() {
        let s = spec();
        assert_eq!(s.button("A"), Some(ButtonId(1)));
        assert_eq!(s.button("start"), None);
        assert_eq!(s.button_ids(), "right, a, b");
    }
}

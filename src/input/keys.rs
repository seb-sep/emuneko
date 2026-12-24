//! Keyboard events in emuneko's own types, independent of any terminal
//! protocol, plus the [`KeyboardProtocol`] trait decoders implement (see
//! `kitty.rs`) and key names for the config file.
//!
//! Keys are identified by *physical position*: [`PhysKey::Char`] is "the key
//! that types this character on a US layout". With the alternate-keys flag,
//! kitty reports that position as the *base layout key*, so bindings keep their
//! shape on AZERTY, Dvorak, etc. (e.g. WASD stays a diamond).
//!
//! The decoder emits only edges ([`Edge::Down`] / [`Edge::Up`]): key repeat is
//! a text-editing concept and is dropped.

use std::time::Instant;

/// A physical key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PhysKey {
    /// A key that types a character, identified by its *position*: the
    /// character it types on a US layout, unshifted. `Char('w')`,
    /// `Char('1')`, `Char(' ')`, `Char('[')`. On AZERTY the key that types
    /// `z` is still `Char('w')`.
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    CapsLock,
    /// F1-F35.
    F(u8),
    /// Keypad digit 0-9.
    Kp(u8),
    KpEnter,
    LeftShift,
    RightShift,
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
    LeftSuper,
    RightSuper,
    /// Anything else, by its kitty key code.
    Other(u32),
}

/// Modifier state at the time of an event.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Mods(u8);

impl Mods {
    pub const CTRL: Mods = Mods(4);
    #[cfg(test)]
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: Mods = Mods(1);

    pub fn contains(self, m: Mods) -> bool {
        self.0 & m.0 == m.0
    }

    /// Only the shift/alt/ctrl/super bits (ignores caps/num lock state).
    pub(super) fn from_kitty(v: u32) -> Self {
        Mods((v.saturating_sub(1) & 0b1111) as u8)
    }
}

// --------------------------------------------------------------------------
// Key names (config files, messages)
// --------------------------------------------------------------------------

/// How key names are written, for `emuneko config guide` and the default
/// config file. [`PhysKey::parse_name`] is what accepts them.
pub const KEY_NAME_HELP: &str = "\
A binding is one physical key (no ctrl+/shift+ combos), named by what it
types on a US layout, so \"w\" is the key left of \"e\" on AZERTY and Dvorak
too. Names are case-insensitive:
  characters   \"x\", \"1\", \"/\", \"space\"  (unshifted: \"=\" not \"+\", \"1\" not \"!\")
  named keys   \"enter\", \"tab\", \"backspace\", \"escape\", \"up\", \"down\", \"left\",
               \"right\", \"home\", \"end\", \"pageup\", \"pagedown\", \"insert\",
               \"delete\", \"capslock\", \"f1\"..\"f35\", \"kp0\"..\"kp9\", \"kpenter\"
  modifiers    \"leftshift\", \"rightshift\", \"leftctrl\", ... or \"shift\" for
               either side
  web names    \"KeyX\", \"Digit1\", \"ArrowUp\", \"ShiftLeft\", \"Numpad0\", ...
";

/// Every key name in the name tables (not counting single characters,
/// `f1`-`f35`, `kp0`-`kp9` and web spellings), for the guide.
pub fn named_keys() -> impl Iterator<Item = &'static str> {
    NAMES
        .iter()
        .map(|(n, _)| *n)
        .chain(EITHER_SIDE.iter().map(|(n, _)| *n))
}

/// Unshifted characters on a US layout that aren't letters or digits.
const US_PUNCT: &str = "`-=[]\\;',./";

/// Named keys. Matched after lowercasing and dropping `_`, `-` and spaces, so
/// `ArrowUp`, `arrow_up` and `arrow-up` are the same. Includes the web
/// `KeyboardEvent.code` names (`ArrowUp`, `ShiftLeft`, `Numpad0`, ...).
const NAMES: &[(&str, PhysKey)] = &[
    ("space", PhysKey::Char(' ')),
    ("enter", PhysKey::Enter),
    ("return", PhysKey::Enter),
    ("tab", PhysKey::Tab),
    ("backspace", PhysKey::Backspace),
    ("escape", PhysKey::Escape),
    ("esc", PhysKey::Escape),
    ("up", PhysKey::Up),
    ("down", PhysKey::Down),
    ("left", PhysKey::Left),
    ("right", PhysKey::Right),
    ("home", PhysKey::Home),
    ("end", PhysKey::End),
    ("pageup", PhysKey::PageUp),
    ("pagedown", PhysKey::PageDown),
    ("insert", PhysKey::Insert),
    ("delete", PhysKey::Delete),
    ("del", PhysKey::Delete),
    ("capslock", PhysKey::CapsLock),
    ("kpenter", PhysKey::KpEnter),
    ("numpadenter", PhysKey::KpEnter),
    ("leftshift", PhysKey::LeftShift),
    ("rightshift", PhysKey::RightShift),
    ("leftctrl", PhysKey::LeftCtrl),
    ("rightctrl", PhysKey::RightCtrl),
    ("leftalt", PhysKey::LeftAlt),
    ("rightalt", PhysKey::RightAlt),
    ("leftsuper", PhysKey::LeftSuper),
    ("rightsuper", PhysKey::RightSuper),
    ("minus", PhysKey::Char('-')),
    ("equal", PhysKey::Char('=')),
    ("bracketleft", PhysKey::Char('[')),
    ("bracketright", PhysKey::Char(']')),
    ("backslash", PhysKey::Char('\\')),
    ("semicolon", PhysKey::Char(';')),
    ("quote", PhysKey::Char('\'')),
    ("backquote", PhysKey::Char('`')),
    ("comma", PhysKey::Char(',')),
    ("period", PhysKey::Char('.')),
    ("slash", PhysKey::Char('/')),
];

/// Modifier names that also work as a bare key, meaning either side.
const EITHER_SIDE: &[(&str, [PhysKey; 2])] = &[
    ("shift", [PhysKey::LeftShift, PhysKey::RightShift]),
    ("ctrl", [PhysKey::LeftCtrl, PhysKey::RightCtrl]),
    ("control", [PhysKey::LeftCtrl, PhysKey::RightCtrl]),
    ("alt", [PhysKey::LeftAlt, PhysKey::RightAlt]),
    ("super", [PhysKey::LeftSuper, PhysKey::RightSuper]),
    ("cmd", [PhysKey::LeftSuper, PhysKey::RightSuper]),
];

impl PhysKey {
    /// Parse a key name: a US-layout character (`x`, `1`, `/`), a named key
    /// (`enter`, `up`, `f5`, `kp0`, `leftshift`, `ArrowUp`, `KeyX`, ...), or
    /// a bare modifier (`shift`), which means both sides. Case-insensitive.
    pub fn parse_name(name: &str) -> Result<Vec<PhysKey>, String> {
        // A lone " " is the space bar; otherwise ignore padding.
        let name = if name.trim().is_empty() {
            name
        } else {
            name.trim()
        };
        if name.is_empty() {
            return Err("empty key name".into());
        }
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Self::from_char(c).map(|k| vec![k]);
        }
        let n: String = name
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        if let Some((_, k)) = NAMES.iter().find(|(s, _)| *s == n) {
            return Ok(vec![*k]);
        }
        if let Some((_, ks)) = EITHER_SIDE.iter().find(|(s, _)| *s == n) {
            return Ok(ks.to_vec());
        }
        // Web `code` spellings: ArrowUp, KeyX, Digit1, ShiftLeft, Numpad0.
        if let Some(rest) = n.strip_prefix("arrow")
            && let Some((_, k)) = NAMES.iter().find(|(s, _)| *s == rest)
        {
            return Ok(vec![*k]);
        }
        for prefix in ["key", "digit"] {
            if let Some(rest) = n.strip_prefix(prefix)
                && rest.len() == 1
                && let Ok(k) = Self::from_char(rest.chars().next().unwrap())
            {
                return Ok(vec![k]);
            }
        }
        for (side, rest) in [
            ("left", n.strip_suffix("left")),
            ("right", n.strip_suffix("right")),
        ] {
            if let Some(m) = rest
                && let Some((_, k)) = NAMES.iter().find(|(s, _)| *s == format!("{side}{m}"))
            {
                return Ok(vec![*k]);
            }
        }
        let num = |p: &str| n.strip_prefix(p).and_then(|d| d.parse::<u8>().ok());
        if let Some(f) = num("f").filter(|f| (1..=35).contains(f)) {
            return Ok(vec![PhysKey::F(f)]);
        }
        if let Some(d) = num("kp").or_else(|| num("numpad")).filter(|d| *d <= 9) {
            return Ok(vec![PhysKey::Kp(d)]);
        }
        if name.contains('+') {
            return Err(format!(
                "`{name}`: bindings are single keys, not combos (modifier keys like \
                 `shift` can be bound on their own)"
            ));
        }
        Err(format!("unknown key `{name}`"))
    }

    fn from_char(c: char) -> Result<PhysKey, String> {
        if c.is_ascii() {
            if c.is_ascii_alphanumeric() || c == ' ' || US_PUNCT.contains(c) {
                return Ok(PhysKey::Char(c.to_ascii_lowercase()));
            }
            return Err(format!(
                "unknown key `{c}` (keys are named by their unshifted US-layout \
                 character: use e.g. `1` rather than `!`, `=` rather than `+`)"
            ));
        }
        if c.is_alphanumeric() {
            return Ok(PhysKey::Char(c.to_lowercase().next().unwrap_or(c)));
        }
        Err(format!("unknown key `{c}`"))
    }

    /// Canonical name, parseable by [`parse_name`](Self::parse_name).
    pub fn name(self) -> String {
        match self {
            PhysKey::Char(' ') => "space".into(),
            PhysKey::Char(c) => c.to_string(),
            PhysKey::F(n) => format!("f{n}"),
            PhysKey::Kp(n) => format!("kp{n}"),
            PhysKey::Other(code) => format!("<key {code}>"),
            k => NAMES
                .iter()
                .find(|(_, v)| *v == k)
                .map(|(s, _)| s.to_string())
                .unwrap_or_else(|| format!("{k:?}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Down,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEvent {
    pub key: PhysKey,
    pub edge: Edge,
    pub mods: Mods,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseKind {
    Down,
    Drag,
    Up,
}

/// Left-button SGR mouse event; coordinates are 1-based cells or pixels
/// depending on whether SGR-pixel mode (`?1016h`) was enabled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    pub x: u16,
    pub y: u16,
    pub kind: MouseKind,
}

/// What the terminal sent, decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TermEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
    /// Focus in (true) / out (false).
    Focus(bool),
}

/// A keyboard protocol: how to turn it on and off, and how to decode the
/// tty byte stream it produces. One protocol is used for a whole session.
pub trait KeyboardProtocol {
    /// Short description for the status line.
    fn label(&self) -> &'static str;
    /// Kitty keyboard flags to push at startup.
    fn flags(&self) -> u32;
    /// Decode tty bytes. Keeps incomplete sequences until more bytes arrive
    /// (or until they go stale).
    fn decode(&mut self, bytes: &[u8], now: Instant, out: &mut Vec<TermEvent>);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(s: &str) -> Vec<String> {
        PhysKey::parse_name(s)
            .unwrap()
            .iter()
            .map(|k| k.name())
            .collect()
    }

    #[test]
    fn key_names() {
        assert_eq!(names("x"), ["x"]);
        assert_eq!(names("X"), ["x"]);
        assert_eq!(names("KeyX"), ["x"]);
        assert_eq!(names("Digit1"), ["1"]);
        assert_eq!(names("/"), ["/"]);
        assert_eq!(names("Space"), ["space"]);
        assert_eq!(names(" "), ["space"]);
        assert_eq!(names("ArrowUp"), ["up"]);
        assert_eq!(names("page_down"), ["pagedown"]);
        assert_eq!(names("ShiftLeft"), ["leftshift"]);
        assert_eq!(names("shift"), ["leftshift", "rightshift"]);
        assert_eq!(names("F12"), ["f12"]);
        assert_eq!(names("Numpad7"), ["kp7"]);
        assert_eq!(names("esc"), ["escape"]);
        for bad in ["", "!", "+", "ctrl+x", "f36", "kp10", "nope"] {
            assert!(PhysKey::parse_name(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn help_examples_parse() {
        // Every quoted name in the help text is a real key name, except the
        // shifted characters it warns against.
        let quoted: Vec<&str> = KEY_NAME_HELP.split('"').skip(1).step_by(2).collect();
        assert!(quoted.len() > 30, "{quoted:?}");
        for name in quoted {
            let ok = PhysKey::parse_name(name).is_ok();
            assert_eq!(ok, !matches!(name, "+" | "!"), "{name}");
        }
        for name in named_keys() {
            PhysKey::parse_name(name).unwrap();
        }
    }

    #[test]
    fn names_round_trip() {
        let keys = [
            PhysKey::Char('q'),
            PhysKey::Char(' '),
            PhysKey::Char('\\'),
            PhysKey::Enter,
            PhysKey::KpEnter,
            PhysKey::F(5),
            PhysKey::Kp(0),
            PhysKey::RightAlt,
        ];
        for k in keys {
            assert_eq!(PhysKey::parse_name(&k.name()).unwrap(), vec![k]);
        }
    }
}

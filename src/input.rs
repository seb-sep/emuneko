//! Keyboard -> NES controller input, with two backends:
//!
//! - [`KittyInput`]: uses the kitty keyboard protocol, which reports real
//!   press / repeat / release events. Exact, no guessing.
//! - [`LegacyInput`]: plain terminal input, which only reports presses (plus OS
//!   auto-repeat). A key counts as held until its events go quiet for a while.
//!
//! Both track *physical keys* rather than buttons, so e.g. holding `Right` and
//! `D` and releasing one keeps the D-pad held.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, ModifierKeyCode};
use tetanes_core::input::JoypadBtnState;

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

/// A physical key we care about, normalized (letters lowercased) so that
/// e.g. `d` and `D` are the same key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Code(KeyCode),
    Char(char),
}

fn normalize(code: KeyCode) -> Key {
    match code {
        KeyCode::Char(c) => Key::Char(c.to_ascii_lowercase()),
        other => Key::Code(other),
    }
}

fn map_key(key: Key) -> Option<Button> {
    Some(match key {
        Key::Code(KeyCode::Up) | Key::Char('w') => Button::Up,
        Key::Code(KeyCode::Down) | Key::Char('s') => Button::Down,
        Key::Code(KeyCode::Left) | Key::Char('a') => Button::Left,
        Key::Code(KeyCode::Right) | Key::Char('d') => Button::Right,
        Key::Char('x' | 'k') => Button::A,
        Key::Char('z' | 'j') => Button::B,
        Key::Code(KeyCode::Enter) => Button::Start,
        Key::Code(KeyCode::Backspace) | Key::Char(' ') => Button::Select,
        // Modifier-only key events exist only with the kitty protocol.
        Key::Code(KeyCode::Modifier(ModifierKeyCode::LeftShift | ModifierKeyCode::RightShift)) => {
            Button::Select
        }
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
// Backend trait
// --------------------------------------------------------------------------

pub trait InputBackend {
    /// Short description for the status line.
    fn label(&self) -> String;
    fn on_key(&mut self, ev: &KeyEvent, now: Instant);
    fn held(&self, now: Instant) -> Buttons;
    /// Drop all held keys (e.g. on focus loss, when release events are lost).
    fn clear(&mut self);
}

// --------------------------------------------------------------------------
// Kitty keyboard protocol backend
// --------------------------------------------------------------------------

/// Exact key state from kitty-protocol press/repeat/release events.
#[derive(Default)]
pub struct KittyInput {
    down: HashSet<Key>,
}

impl InputBackend for KittyInput {
    fn label(&self) -> String {
        "kitty".into()
    }

    fn on_key(&mut self, ev: &KeyEvent, _now: Instant) {
        let key = normalize(ev.code);
        if map_key(key).is_none() {
            return;
        }
        match ev.kind {
            KeyEventKind::Press | KeyEventKind::Repeat => {
                self.down.insert(key);
            }
            KeyEventKind::Release => {
                self.down.remove(&key);
            }
        }
    }

    fn held(&self, _now: Instant) -> Buttons {
        let mut b = Buttons::default();
        for k in &self.down {
            if let Some(btn) = map_key(*k) {
                b.insert(btn);
            }
        }
        b
    }

    fn clear(&mut self) {
        self.down.clear();
    }
}

// --------------------------------------------------------------------------
// Legacy (press-only) backend
// --------------------------------------------------------------------------

/// How long a key stays "held" after its last event.
#[derive(Clone, Copy, Debug)]
pub struct LegacyTiming {
    /// After the first press: must cover the OS delay before auto-repeat starts.
    pub initial: Duration,
    /// Once auto-repeating: a few missed repeats means the key was released.
    pub repeat: Duration,
}

impl LegacyTiming {
    /// Derive from the OS key-repeat settings when possible (macOS), else use
    /// conservative defaults. `initial_ms` / `repeat_ms` override.
    pub fn detect(initial_ms: Option<u64>, repeat_ms: Option<u64>) -> Self {
        let (os_initial, os_repeat) =
            os_key_repeat().unwrap_or((Duration::from_millis(400), Duration::from_millis(50)));
        // Slack for terminal + scheduling latency.
        let initial = os_initial + Duration::from_millis(100);
        let repeat = (os_repeat * 3).max(Duration::from_millis(60)) + Duration::from_millis(30);
        Self {
            initial: initial_ms.map(Duration::from_millis).unwrap_or(initial),
            repeat: repeat_ms.map(Duration::from_millis).unwrap_or(repeat),
        }
    }
}

/// macOS stores key repeat settings in units of 15 ms:
/// `InitialKeyRepeat` (delay before repeating) and `KeyRepeat` (interval).
#[cfg(target_os = "macos")]
fn os_key_repeat() -> Option<(Duration, Duration)> {
    fn read(key: &str) -> Option<u64> {
        let out = std::process::Command::new("defaults")
            .args(["read", "-g", key])
            .output()
            .ok()?;
        String::from_utf8(out.stdout)
            .ok()?
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| (v * 15.0) as u64)
    }
    // If either is unset, fall back to the generic defaults.
    Some((
        Duration::from_millis(read("InitialKeyRepeat")?),
        Duration::from_millis(read("KeyRepeat")?),
    ))
}

#[cfg(not(target_os = "macos"))]
fn os_key_repeat() -> Option<(Duration, Duration)> {
    None
}

#[derive(Clone, Copy)]
struct LegacyKey {
    last_seen: Instant,
    repeating: bool,
}

/// Infers held keys from a stream of press-only events.
///
/// Known limitation: OS auto-repeat only repeats the most recently pressed
/// key, so holding Right then tapping Jump stops Right's repeats and Right
/// will read as released shortly after.
pub struct LegacyInput {
    timing: LegacyTiming,
    keys: HashMap<Key, LegacyKey>,
}

impl LegacyInput {
    pub fn new(timing: LegacyTiming) -> Self {
        Self {
            timing,
            keys: HashMap::new(),
        }
    }

    fn is_held(&self, k: &LegacyKey, now: Instant) -> bool {
        let window = if k.repeating {
            self.timing.repeat
        } else {
            self.timing.initial
        };
        now.saturating_duration_since(k.last_seen) < window
    }
}

impl InputBackend for LegacyInput {
    fn label(&self) -> String {
        format!(
            "legacy {}/{}ms",
            self.timing.initial.as_millis(),
            self.timing.repeat.as_millis()
        )
    }

    fn on_key(&mut self, ev: &KeyEvent, now: Instant) {
        let key = normalize(ev.code);
        if map_key(key).is_none() || ev.kind == KeyEventKind::Release {
            return;
        }
        // A second event while the key is still considered held is OS auto-repeat.
        let repeating = self.keys.get(&key).is_some_and(|k| self.is_held(k, now));
        self.keys.insert(
            key,
            LegacyKey {
                last_seen: now,
                repeating,
            },
        );
    }

    fn held(&self, now: Instant) -> Buttons {
        let mut b = Buttons::default();
        for (key, st) in &self.keys {
            if self.is_held(st, now)
                && let Some(btn) = map_key(*key)
            {
                b.insert(btn);
            }
        }
        b
    }

    fn clear(&mut self) {
        self.keys.clear();
    }
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventState, KeyModifiers};

    fn ev(code: KeyCode, kind: KeyEventKind) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn kitty_press_release() {
        let now = Instant::now();
        let mut k = KittyInput::default();
        k.on_key(&ev(KeyCode::Right, KeyEventKind::Press), now);
        k.on_key(&ev(KeyCode::Char('x'), KeyEventKind::Press), now);
        assert!(k.held(now).contains(Button::Right) && k.held(now).contains(Button::A));
        k.on_key(&ev(KeyCode::Char('x'), KeyEventKind::Release), now);
        assert!(k.held(now).contains(Button::Right) && !k.held(now).contains(Button::A));
        // Held forever without repeats: still held.
        assert!(
            k.held(now + Duration::from_secs(10))
                .contains(Button::Right)
        );
    }

    #[test]
    fn kitty_two_keys_same_button() {
        let now = Instant::now();
        let mut k = KittyInput::default();
        k.on_key(&ev(KeyCode::Right, KeyEventKind::Press), now);
        k.on_key(&ev(KeyCode::Char('d'), KeyEventKind::Press), now);
        k.on_key(&ev(KeyCode::Char('D'), KeyEventKind::Release), now); // case-insensitive
        assert!(k.held(now).contains(Button::Right));
        k.on_key(&ev(KeyCode::Right, KeyEventKind::Release), now);
        assert!(!k.held(now).contains(Button::Right));
    }

    #[test]
    fn legacy_tap_hold_release() {
        let t = LegacyTiming {
            initial: Duration::from_millis(400),
            repeat: Duration::from_millis(100),
        };
        let mut l = LegacyInput::new(t);
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        l.on_key(&ev(KeyCode::Right, KeyEventKind::Press), t0);
        // Before auto-repeat starts the key must stay held.
        assert!(l.held(ms(350)).contains(Button::Right));
        // Tap with no repeats: released after the initial window.
        assert!(!l.held(ms(450)).contains(Button::Right));

        // Hold: press, then repeats every 30 ms from 375 ms on.
        let t1 = ms(1000);
        let at = |n| t1 + Duration::from_millis(n);
        l.on_key(&ev(KeyCode::Right, KeyEventKind::Press), t1);
        for i in 0..10 {
            l.on_key(&ev(KeyCode::Right, KeyEventKind::Press), at(375 + i * 30));
        }
        let last = 375 + 9 * 30;
        assert!(l.held(at(last + 90)).contains(Button::Right));
        // Released: repeats stop, key drops after the short repeat window.
        assert!(!l.held(at(last + 110)).contains(Button::Right));
    }
}

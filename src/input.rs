//! Keyboard -> NES controller mapping.
//!
//! Terminals normally only report key *presses* (plus auto-repeat), never
//! releases, which is a problem for games that care whether a button is held.
//! When the terminal supports the kitty keyboard protocol we get real
//! press/repeat/release events. Otherwise we fall back to a heuristic: a key
//! counts as held until it hasn't been seen for a while, with a longer window
//! before the OS auto-repeat kicks in.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, ModifierKeyCode};
use tetanes_core::input::JoypadBtnState;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

    fn from_key(code: KeyCode) -> Option<Self> {
        Some(match code {
            KeyCode::Up => Button::Up,
            KeyCode::Down => Button::Down,
            KeyCode::Left => Button::Left,
            KeyCode::Right => Button::Right,
            KeyCode::Enter => Button::Start,
            KeyCode::Backspace => Button::Select,
            KeyCode::Modifier(ModifierKeyCode::RightShift | ModifierKeyCode::LeftShift) => {
                Button::Select
            }
            KeyCode::Char(c) => match c.to_ascii_lowercase() {
                'w' => Button::Up,
                's' => Button::Down,
                'a' => Button::Left,
                'd' => Button::Right,
                'x' | 'k' => Button::A,
                'z' | 'j' => Button::B,
                ' ' => Button::Select,
                _ => return None,
            },
            _ => return None,
        })
    }
}

/// Legacy-mode hold windows. Tuned for macOS defaults (InitialKeyRepeat ~225 ms,
/// KeyRepeat ~30 ms) with some slack for terminal latency.
const LEGACY_INITIAL_HOLD: Duration = Duration::from_millis(500);
const LEGACY_REPEAT_HOLD: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Default)]
struct KeyState {
    down: bool,
    last_seen: Option<Instant>,
    repeating: bool,
}

pub struct InputState {
    enhanced: bool,
    keys: [KeyState; 8],
}

impl InputState {
    pub fn new(enhanced: bool) -> Self {
        Self {
            enhanced,
            keys: [KeyState::default(); 8],
        }
    }

    pub fn enhanced(&self) -> bool {
        self.enhanced
    }

    pub fn clear(&mut self) {
        self.keys = [KeyState::default(); 8];
    }

    pub fn on_key(&mut self, k: &KeyEvent) {
        let Some(btn) = Button::from_key(k.code) else {
            return;
        };
        let i = Button::ALL.iter().position(|&b| b == btn).unwrap();
        let st = &mut self.keys[i];
        let now = Instant::now();
        if self.enhanced {
            st.down = !matches!(k.kind, KeyEventKind::Release);
        } else {
            // Legacy: every event is a "press"; detect auto-repeat by a second
            // event arriving while the key is still considered held.
            let still_held = st.last_seen.is_some_and(|t| now - t < LEGACY_INITIAL_HOLD);
            st.repeating = still_held;
            st.last_seen = Some(now);
        }
    }

    pub fn held(&self, now: Instant) -> Vec<Button> {
        Button::ALL
            .iter()
            .zip(self.keys.iter())
            .filter(|(_, st)| {
                if self.enhanced {
                    st.down
                } else {
                    let window = if st.repeating {
                        LEGACY_REPEAT_HOLD
                    } else {
                        LEGACY_INITIAL_HOLD
                    };
                    st.last_seen.is_some_and(|t| now - t < window)
                }
            })
            .map(|(&b, _)| b)
            .collect()
    }
}

//! The keyboard: each console's default keys (`PadButton::default_keys`,
//! the same ones the terminal frontend uses), matched against
//! `KeyboardEvent.code`, so the physical key counts and the layout doesn't.
//!
//! The terminal names keys `x`, `up`, `kpenter`, `shift`, ...; a browser
//! reports `KeyX`, `ArrowUp`, `NumpadEnter`, `ShiftLeft`. [`names`] turns a
//! code into the names it answers to.

use emuneko_core::pad::PadButton;

/// The key names `code` (a `KeyboardEvent.code`) answers to.
pub fn names(code: &str) -> Vec<String> {
    let c = code.to_ascii_lowercase();
    let mut out = Vec::new();
    if let Some(k) = c.strip_prefix("key").filter(|k| k.len() == 1) {
        out.push(k.to_owned());
    } else if let Some(d) = c.strip_prefix("digit") {
        out.push(d.to_owned());
    } else if let Some(a) = c.strip_prefix("arrow") {
        out.push(a.to_owned());
    } else if let Some(n) = c.strip_prefix("numpad") {
        out.push(format!("kp{n}"));
    } else if let Some((side, m)) = ["left", "right"]
        .iter()
        .find_map(|side| Some((*side, c.strip_suffix(side)?)))
    {
        // ShiftLeft: `leftshift`, or plain `shift` for either side.
        let m = match m {
            "control" => "ctrl",
            "meta" | "os" => "super",
            m => m,
        };
        out.push(format!("{side}{m}"));
        out.push(m.to_owned());
    } else {
        out.push(match c.as_str() {
            "escape" => "esc".to_owned(),
            _ => c,
        });
    }
    out
}

/// A config-style key name compared loosely: `KP_Enter` is `kpenter`.
fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Each button with the key names that press it.
pub struct Keymap<B>(Vec<(B, Vec<String>)>);

impl<B: PadButton + Copy> Keymap<B> {
    pub fn defaults() -> Self {
        Keymap(
            B::ALL
                .iter()
                .map(|&b| (b, b.default_keys().iter().map(|k| normalize(k)).collect()))
                .collect(),
        )
    }

    /// The buttons a key presses.
    pub fn buttons(&self, code: &str) -> impl Iterator<Item = B> + '_ {
        let names = names(code);
        self.0
            .iter()
            .filter(move |(_, keys)| keys.iter().any(|k| names.contains(k)))
            .map(|&(b, _)| b)
    }

    /// One line of help: `Up: Up / W · A: X / K · ...`.
    pub fn help(&self) -> String {
        self.0
            .iter()
            .map(|(b, _)| {
                let keys: Vec<String> = b.default_keys().iter().map(|k| pretty(k)).collect();
                format!("{}: {}", pretty(b.name()), keys.join(" / "))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// `x` → `X`, `backspace` → `Backspace`, `kpenter` → `Keypad Enter`.
fn pretty(key: &str) -> String {
    let key = normalize(key);
    let (prefix, rest) = match key.strip_prefix("kp") {
        Some(r) if !r.is_empty() => ("Keypad ", r),
        _ => ("", key.as_str()),
    };
    let mut c = rest.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>());
    format!("{prefix}{}{}", first.unwrap_or_default(), c.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuneko_core::cores::gba::GbaButton;
    use emuneko_core::cores::nes::NesButton;
    use emuneko_core::named::Named;
    use emuneko_core::rom::{Console, WithButtons};

    /// Codes a browser can send (the ones the defaults could need).
    fn codes() -> Vec<String> {
        let mut v: Vec<String> = ('A'..='Z').map(|c| format!("Key{c}")).collect();
        v.extend(('0'..='9').map(|c| format!("Digit{c}")));
        v.extend(('0'..='9').map(|c| format!("Numpad{c}")));
        for c in [
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Enter",
            "NumpadEnter",
            "Space",
            "Backspace",
            "Tab",
            "Escape",
            "ShiftLeft",
            "ShiftRight",
            "ControlLeft",
            "AltRight",
            "MetaLeft",
        ] {
            v.push(c.into());
        }
        v
    }

    fn every_default_key_is_reachable<B: PadButton>() {
        let map = Keymap::<B>::defaults();
        for (b, keys) in &map.0 {
            for k in keys {
                assert!(
                    codes().iter().any(|c| names(c).contains(k)),
                    "{b:?}: no KeyboardEvent.code gives {k:?}"
                );
            }
        }
    }

    #[test]
    fn defaults_reachable() {
        struct Check;
        impl WithButtons for Check {
            type Output = ();
            fn with<B: PadButton>(self, _: Console) {
                every_default_key_is_reachable::<B>();
            }
        }
        for c in Console::ALL {
            c.with_buttons(Check);
        }
    }

    #[test]
    fn codes_to_names() {
        assert_eq!(names("KeyX"), ["x"]);
        assert_eq!(names("ArrowUp"), ["up"]);
        assert_eq!(names("Digit1"), ["1"]);
        assert_eq!(names("NumpadEnter"), ["kpenter"]);
        assert_eq!(names("ShiftRight"), ["rightshift", "shift"]);
        assert_eq!(names("ControlLeft"), ["leftctrl", "ctrl"]);
        assert_eq!(names("Escape"), ["esc"]);
        assert_eq!(names("Backspace"), ["backspace"]);
    }

    #[test]
    fn buttons_for_codes() {
        let map = Keymap::<GbaButton>::defaults();
        let got = |c| map.buttons(c).collect::<Vec<_>>();
        assert_eq!(got("KeyX"), [GbaButton::A]);
        assert_eq!(got("KeyW"), [GbaButton::Up]);
        assert_eq!(got("ShiftLeft"), [GbaButton::Select]);
        assert_eq!(got("NumpadEnter"), [GbaButton::Start]);
        assert_eq!(got("KeyU"), [GbaButton::L]);
        assert!(got("KeyQ").is_empty());
        let nes = Keymap::<NesButton>::defaults();
        assert_eq!(nes.buttons("KeyZ").collect::<Vec<_>>(), [NesButton::B]);
        assert!(nes.buttons("KeyU").next().is_none()); // no L on a NES
    }

    #[test]
    fn help_line() {
        let h = Keymap::<NesButton>::defaults().help();
        assert!(h.contains("Backspace"), "{h}");
        assert!(!h.contains("L:"), "{h}");
        assert_eq!(pretty("kpenter"), "Keypad Enter");
        assert_eq!(pretty("x"), "X");
    }
}

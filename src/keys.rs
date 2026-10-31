//! Keyboard events in emuneko's own types, and the decoder that produces them
//! from the kitty keyboard protocol.
//!
//! Keys are identified by *physical position*: [`PhysKey::Us`] is "the key
//! that types this character on a US layout". With the alternate-keys flag,
//! kitty reports that position as the *base layout key*, so bindings keep their
//! shape on AZERTY, Dvorak, etc. (e.g. WASD stays a diamond).
//!
//! The decoder emits only edges ([`Edge::Down`] / [`Edge::Up`]): key repeat is
//! a text-editing concept and is dropped.

use std::time::{Duration, Instant};

/// A physical key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PhysKey {
    /// A key that types a character, named by what it types on a US layout,
    /// unshifted: `Us('w')`, `Us('1')`, `Us(' ')`, `Us('[')`.
    Us(char),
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

impl PhysKey {
    /// Map a kitty `u`-form key code (a Unicode codepoint, or a private-use
    /// code for keys that don't type text).
    pub fn from_kitty_code(cp: u32) -> Self {
        match cp {
            13 => PhysKey::Enter,
            9 => PhysKey::Tab,
            8 | 127 => PhysKey::Backspace,
            27 => PhysKey::Escape,
            57358 => PhysKey::CapsLock,
            57376..=57398 => PhysKey::F((cp - 57376 + 13) as u8),
            57399..=57408 => PhysKey::Kp((cp - 57399) as u8),
            57414 => PhysKey::KpEnter,
            57441 => PhysKey::LeftShift,
            57442 => PhysKey::LeftCtrl,
            57443 => PhysKey::LeftAlt,
            57444 => PhysKey::LeftSuper,
            57447 => PhysKey::RightShift,
            57448 => PhysKey::RightCtrl,
            57449 => PhysKey::RightAlt,
            57450 => PhysKey::RightSuper,
            _ => match char::from_u32(cp) {
                Some(c) if !c.is_control() && !(0xE000..=0xF8FF).contains(&cp) => {
                    PhysKey::Us(c.to_lowercase().next().unwrap_or(c))
                }
                _ => PhysKey::Other(cp),
            },
        }
    }

    /// Map the `CSI number ~` form.
    fn from_tilde(n: u32) -> Self {
        match n {
            2 => PhysKey::Insert,
            3 => PhysKey::Delete,
            5 => PhysKey::PageUp,
            6 => PhysKey::PageDown,
            7 => PhysKey::Home,
            8 => PhysKey::End,
            11..=15 => PhysKey::F((n - 10) as u8),
            17..=21 => PhysKey::F((n - 11) as u8),
            23 | 24 => PhysKey::F((n - 12) as u8),
            _ => PhysKey::Other(n),
        }
    }

    /// Map the `CSI 1 ; mods <letter>` form.
    fn from_letter(b: u8) -> Option<Self> {
        Some(match b {
            b'A' => PhysKey::Up,
            b'B' => PhysKey::Down,
            b'C' => PhysKey::Right,
            b'D' => PhysKey::Left,
            b'H' => PhysKey::Home,
            b'F' => PhysKey::End,
            b'P' => PhysKey::F(1),
            b'Q' => PhysKey::F(2),
            b'S' => PhysKey::F(4),
            b'E' => PhysKey::Other(57427), // keypad begin
            _ => return None,
        })
    }
}

/// Modifier state at the time of an event.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Mods(u8);

impl Mods {
    pub const CTRL: Mods = Mods(4);
    #[cfg(test)]
    pub const NONE: Mods = Mods(0);
    #[cfg(test)]
    pub const SHIFT: Mods = Mods(1);

    pub fn contains(self, m: Mods) -> bool {
        self.0 & m.0 == m.0
    }

    /// Only the shift/alt/ctrl/super bits (ignores caps/num lock state).
    fn from_kitty(v: u32) -> Self {
        Mods((v.saturating_sub(1) & 0b1111) as u8)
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

/// What the terminal sent, decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TermEvent {
    Key(KeyEvent),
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

/// Kitty keyboard protocol flags.
pub mod flags {
    pub const DISAMBIGUATE: u32 = 1;
    pub const EVENT_TYPES: u32 = 2;
    pub const ALTERNATE_KEYS: u32 = 4;
    pub const ALL_KEYS_AS_ESCAPES: u32 = 8;
}

/// How long a partial escape sequence may sit in the buffer before it's
/// dropped (a terminal never splits a sequence for this long).
const STALE: Duration = Duration::from_millis(250);

/// Decoder for the kitty keyboard protocol with flags 1|2|4|8: every key,
/// including Enter/Tab/Backspace and modifiers, arrives as an escape code
/// with press/repeat/release and its base-layout (physical) key.
#[derive(Default)]
pub struct Kitty {
    buf: Vec<u8>,
    pending_since: Option<Instant>,
}

impl KeyboardProtocol for Kitty {
    fn label(&self) -> &'static str {
        "kitty"
    }

    fn flags(&self) -> u32 {
        flags::DISAMBIGUATE
            | flags::EVENT_TYPES
            | flags::ALTERNATE_KEYS
            | flags::ALL_KEYS_AS_ESCAPES
    }

    fn decode(&mut self, bytes: &[u8], now: Instant, out: &mut Vec<TermEvent>) {
        self.buf.extend_from_slice(bytes);
        let mut i = 0;
        while i < self.buf.len() {
            match parse_one(&self.buf[i..]) {
                Parsed::Event(ev, n) => {
                    out.push(ev);
                    i += n;
                }
                Parsed::Skip(n) => i += n,
                Parsed::Incomplete => break,
            }
        }
        self.buf.drain(..i);
        if self.buf.is_empty() {
            self.pending_since = None;
        } else {
            let since = *self.pending_since.get_or_insert(now);
            if now.duration_since(since) > STALE {
                // Garbage or a truncated sequence: drop the escape byte and
                // resync on the next one.
                self.buf.remove(0);
                self.pending_since = None;
            }
        }
    }
}

enum Parsed {
    Event(TermEvent, usize),
    Skip(usize),
    Incomplete,
}

fn parse_one(b: &[u8]) -> Parsed {
    if b[0] != 0x1b {
        // With flag 8 keys never arrive as plain bytes, but ^C can if the
        // flags haven't been pushed yet: keep it as a way out.
        if b[0] == 0x03 {
            return Parsed::Event(
                TermEvent::Key(KeyEvent {
                    key: PhysKey::Us('c'),
                    edge: Edge::Down,
                    mods: Mods::CTRL,
                }),
                1,
            );
        }
        return Parsed::Skip(1);
    }
    let Some(&kind) = b.get(1) else {
        return Parsed::Incomplete;
    };
    match kind {
        b'[' => parse_csi(b),
        // APC (e.g. a kitty graphics error reply) or OSC: skip to ST / BEL.
        b'_' | b']' | b'P' => {
            let body = &b[2..];
            for (j, w) in body.iter().enumerate() {
                if *w == 0x07 {
                    return Parsed::Skip(2 + j + 1);
                }
                if *w == 0x1b && body.get(j + 1) == Some(&b'\\') {
                    return Parsed::Skip(2 + j + 2);
                }
            }
            Parsed::Incomplete
        }
        _ => Parsed::Skip(1),
    }
}

fn parse_csi(b: &[u8]) -> Parsed {
    let body = &b[2..];
    let mut end = None;
    for (j, &c) in body.iter().enumerate() {
        match c {
            0x20..=0x3f => continue, // parameter / intermediate bytes
            0x40..=0x7e => {
                end = Some(j);
                break;
            }
            _ => return Parsed::Skip(1), // malformed: resync
        }
    }
    let Some(end) = end else {
        return Parsed::Incomplete;
    };
    let total = 2 + end + 1;
    let fin = body[end];
    let params = std::str::from_utf8(&body[..end]).unwrap_or("");

    // Private replies (`CSI ? ...`, `CSI > ...`) are never key events.
    if params.starts_with(['?', '>', '<', '=']) {
        return Parsed::Skip(total);
    }
    let ev = match fin {
        b'I' if params.is_empty() => Some(TermEvent::Focus(true)),
        b'O' if params.is_empty() => Some(TermEvent::Focus(false)),
        b'u' | b'~' | b'A'..=b'Z' => key_event(params, fin).map(TermEvent::Key),
        _ => None,
    };
    match ev {
        Some(ev) => Parsed::Event(ev, total),
        None => Parsed::Skip(total),
    }
}

/// `CSI code[:shifted[:base]] [; mods[:event] [; text]] (u|~|letter)`.
/// Returns None for repeats and anything unrecognized.
fn key_event(params: &str, fin: u8) -> Option<KeyEvent> {
    let mut fields = params.split(';');
    let key_field = fields.next().unwrap_or("");
    let mod_field = fields.next().unwrap_or("");

    let num = |s: &str| -> Option<u32> { if s.is_empty() { None } else { s.parse().ok() } };
    let mut codes = key_field.split(':');
    let code = codes.next().and_then(num);
    let _shifted = codes.next();
    let base = codes.next().and_then(num);

    let mut m = mod_field.split(':');
    let mods = m.next().and_then(num).unwrap_or(1);
    let event = m.next().and_then(num).unwrap_or(1);

    let key = match fin {
        // Prefer the base layout key (physical position) when the terminal
        // sends one; it's omitted when it equals the key code.
        b'u' => PhysKey::from_kitty_code(base.or(code)?),
        b'~' => PhysKey::from_tilde(code?),
        _ => PhysKey::from_letter(fin)?,
    };
    let edge = match event {
        1 => Edge::Down,
        3 => Edge::Up,
        _ => return None, // 2 = repeat
    };
    Some(KeyEvent {
        key,
        edge,
        mods: Mods::from_kitty(mods),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<TermEvent> {
        let mut k = Kitty::default();
        let mut out = Vec::new();
        k.decode(bytes, Instant::now(), &mut out);
        out
    }

    fn key(key: PhysKey, edge: Edge, mods: Mods) -> TermEvent {
        TermEvent::Key(KeyEvent { key, edge, mods })
    }

    #[test]
    fn u_form_press_release() {
        assert_eq!(
            decode(b"\x1b[119u\x1b[119;1:3u"),
            vec![
                key(PhysKey::Us('w'), Edge::Down, Mods::NONE),
                key(PhysKey::Us('w'), Edge::Up, Mods::NONE),
            ]
        );
    }

    #[test]
    fn repeat_is_dropped() {
        assert_eq!(decode(b"\x1b[119;1:2u"), vec![]);
    }

    #[test]
    fn base_layout_key_wins() {
        // AZERTY: the key in the US "w" position types 'z'.
        assert_eq!(
            decode(b"\x1b[122::119u"),
            vec![key(PhysKey::Us('w'), Edge::Down, Mods::NONE)]
        );
        // With shift: code, shifted key, base key.
        assert_eq!(
            decode(b"\x1b[122:90:119;2u"),
            vec![key(PhysKey::Us('w'), Edge::Down, Mods::SHIFT)]
        );
        // Russian layout: 'ц' sits on the US "w" key.
        assert_eq!(
            decode("\x1b[1094::119;1:3u".as_bytes()),
            vec![key(PhysKey::Us('w'), Edge::Up, Mods::NONE)]
        );
    }

    #[test]
    fn functional_keys() {
        assert_eq!(
            decode(b"\x1b[C\x1b[1;1:3C\x1b[1;5A\x1b[13u\x1b[27u\x1b[5~\x1b[15;1:3~\x1b[1P"),
            vec![
                key(PhysKey::Right, Edge::Down, Mods::NONE),
                key(PhysKey::Right, Edge::Up, Mods::NONE),
                key(PhysKey::Up, Edge::Down, Mods::CTRL),
                key(PhysKey::Enter, Edge::Down, Mods::NONE),
                key(PhysKey::Escape, Edge::Down, Mods::NONE),
                key(PhysKey::PageUp, Edge::Down, Mods::NONE),
                key(PhysKey::F(5), Edge::Up, Mods::NONE),
                key(PhysKey::F(1), Edge::Down, Mods::NONE),
            ]
        );
    }

    #[test]
    fn modifier_keys_and_ctrl() {
        assert_eq!(
            decode(b"\x1b[57441;2u\x1b[57441;1:3u\x1b[99;5u"),
            vec![
                key(PhysKey::LeftShift, Edge::Down, Mods::SHIFT),
                key(PhysKey::LeftShift, Edge::Up, Mods::NONE),
                key(PhysKey::Us('c'), Edge::Down, Mods::CTRL),
            ]
        );
        // Caps lock state doesn't leak into mods.
        assert_eq!(
            decode(b"\x1b[97;65u"),
            vec![key(PhysKey::Us('a'), Edge::Down, Mods::NONE)]
        );
    }

    #[test]
    fn focus_and_noise() {
        assert_eq!(
            decode(b"\x1b[O\x1b_Gi=1;EINVAL\x1b\\\x1b[?15u\x1b[?62;22cx\x1b[I"),
            vec![TermEvent::Focus(false), TermEvent::Focus(true)]
        );
    }

    #[test]
    fn split_across_reads() {
        let mut k = Kitty::default();
        let mut out = Vec::new();
        let t = Instant::now();
        k.decode(b"\x1b[1", t, &mut out);
        k.decode(b"20;1", t, &mut out);
        assert!(out.is_empty());
        k.decode(b":3u\x1b", t, &mut out);
        assert_eq!(out, vec![key(PhysKey::Us('x'), Edge::Up, Mods::NONE)]);
        k.decode(b"[120u", t, &mut out);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn stale_partial_is_dropped() {
        let mut k = Kitty::default();
        let mut out = Vec::new();
        let t = Instant::now();
        k.decode(b"\x1b[12", t, &mut out);
        k.decode(b"", t + Duration::from_secs(1), &mut out);
        // Resynced: a following key decodes normally.
        k.decode(b"\x1b[120u", t + Duration::from_secs(1), &mut out);
        assert!(out.contains(&key(PhysKey::Us('x'), Edge::Down, Mods::NONE)));
    }

    #[test]
    fn raw_ctrl_c() {
        assert_eq!(
            decode(b"\x03"),
            vec![key(PhysKey::Us('c'), Edge::Down, Mods::CTRL)]
        );
    }
}

//! User config (TOML): key bindings for the NES pad and emulator commands.
//!
//! ```toml
//! [bind.nes]
//! a = ["x", "k"]      # a list of keys...
//! start = "enter"     # ...or a single key
//! select = []         # unbind
//!
//! [commands]
//! pause = ["p", "ctrl+p"]
//! ```
//!
//! Every field is optional. A field you set replaces that button's (or
//! command's) default keys; keys you assign anywhere are also removed from
//! the defaults you didn't override, so `a = "w"` just works without also
//! having to rebind Up. Ctrl+C always quits.
//!
//! Key names are physical (US-layout positions): see [`PhysKey::parse_name`].

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, de};

use crate::input::{Button, Command, Keymap};
use crate::keys::{Chord, Mods, PhysKey};

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub bind: Bind,
    pub commands: CommandKeys,
}

/// Pad bindings, per console.
#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Bind {
    pub nes: NesKeys,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct NesKeys {
    pub up: Option<Keys>,
    pub down: Option<Keys>,
    pub left: Option<Keys>,
    pub right: Option<Keys>,
    pub a: Option<Keys>,
    pub b: Option<Keys>,
    pub select: Option<Keys>,
    pub start: Option<Keys>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct CommandKeys {
    pub quit: Option<Keys>,
    pub pause: Option<Keys>,
    pub reset: Option<Keys>,
    /// Toggle the status line.
    pub stats: Option<Keys>,
}

/// Keys bound to one action: `"x"` or `["x", "ctrl+k"]`.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Keys(pub Vec<Chord>);

// --------------------------------------------------------------------------
// Defaults
// --------------------------------------------------------------------------

const DEFAULT_PAD: [(Button, &[&str]); 8] = [
    (Button::Up, &["up", "w"]),
    (Button::Down, &["down", "s"]),
    (Button::Left, &["left", "a"]),
    (Button::Right, &["right", "d"]),
    (Button::A, &["x", "k"]),
    (Button::B, &["z", "j"]),
    (Button::Select, &["backspace", "space", "shift"]),
    (Button::Start, &["enter", "kpenter"]),
];

const DEFAULT_COMMANDS: [(Command, &[&str]); 4] = [
    (Command::Quit, &["escape", "q", "ctrl+c"]),
    (Command::Pause, &["p"]),
    (Command::Reset, &["r"]),
    (Command::ToggleStats, &["tab"]),
];

/// The hardwired way out, whatever the config says.
pub const CTRL_C: Chord = Chord {
    key: PhysKey::Us('c'),
    mods: Mods::CTRL,
};

fn defaults(names: &[&str]) -> Vec<Chord> {
    names
        .iter()
        .flat_map(|n| Chord::parse(n).expect("default key names parse"))
        .collect()
}

// --------------------------------------------------------------------------
// Loading
// --------------------------------------------------------------------------

/// `$XDG_CONFIG_HOME/emuneko/config.toml`, else `~/.config/emuneko/config.toml`.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("emuneko").join("config.toml"))
}

impl Config {
    /// Load `explicit` (must exist), or the default path if it exists, or
    /// built-in defaults. Returns the file used, if any.
    pub fn load(explicit: Option<&Path>) -> Result<(Config, Option<PathBuf>)> {
        let path = match explicit {
            Some(p) => p.to_path_buf(),
            None => match default_path() {
                Some(p) if p.exists() => p,
                _ => return Ok((Config::default(), None)),
            },
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let cfg = Config::parse(&text).with_context(|| format!("in config {}", path.display()))?;
        Ok((cfg, Some(path)))
    }

    pub fn parse(text: &str) -> Result<Config> {
        Ok(toml::from_str(text)?)
    }

    /// Resolve against the defaults into a lookup table.
    pub fn keymap(&self) -> Result<Keymap> {
        let pad = |b: Button| -> Option<&Keys> {
            let n = &self.bind.nes;
            match b {
                Button::Up => n.up.as_ref(),
                Button::Down => n.down.as_ref(),
                Button::Left => n.left.as_ref(),
                Button::Right => n.right.as_ref(),
                Button::A => n.a.as_ref(),
                Button::B => n.b.as_ref(),
                Button::Select => n.select.as_ref(),
                Button::Start => n.start.as_ref(),
            }
        };
        let cmd = |c: Command| -> Option<&Keys> {
            let k = &self.commands;
            match c {
                Command::Quit => k.quit.as_ref(),
                Command::Pause => k.pause.as_ref(),
                Command::Reset => k.reset.as_ref(),
                Command::ToggleStats => k.stats.as_ref(),
            }
        };

        // Everything the user assigned explicitly wins over defaults.
        let taken: HashSet<Chord> = DEFAULT_PAD
            .iter()
            .filter_map(|(b, _)| pad(*b))
            .chain(DEFAULT_COMMANDS.iter().filter_map(|(c, _)| cmd(*c)))
            .flat_map(|k| k.0.iter().copied())
            .collect();
        let resolve = |user: Option<&Keys>, default: &[&str]| -> Vec<Chord> {
            match user {
                Some(k) => k.0.clone(),
                None => defaults(default)
                    .into_iter()
                    .filter(|c| !taken.contains(c))
                    .collect(),
            }
        };

        let mut km = Keymap::empty();
        for (b, default) in DEFAULT_PAD {
            for chord in resolve(pad(b), default) {
                if !chord.mods.is_empty() {
                    bail!(
                        "bind.nes.{}: `{chord}`: game buttons can't take modifiers \
                         (bind the key itself, e.g. `{}`)",
                        b.name(),
                        chord.key.name()
                    );
                }
                km.bind_button(chord.key, b);
            }
        }
        for (c, default) in DEFAULT_COMMANDS {
            for chord in resolve(cmd(c), default) {
                if chord == CTRL_C && c != Command::Quit {
                    bail!("commands.{}: ctrl+c always quits", c.name());
                }
                if chord.mods.is_empty()
                    && let Some(b) = km.buttons_for(chord.key).first()
                {
                    bail!(
                        "`{chord}` is bound to both bind.nes.{} and commands.{}",
                        b.name(),
                        c.name()
                    );
                }
                if let Some(other) = km.command_for(chord).filter(|o| *o != c) {
                    bail!(
                        "`{chord}` is bound to both commands.{} and commands.{}",
                        other.name(),
                        c.name()
                    );
                }
                km.bind_command(chord, c);
            }
        }
        Ok(km)
    }
}

// --------------------------------------------------------------------------
// Deserializing key lists
// --------------------------------------------------------------------------

/// One string, parsed. Separate type so serde reports errors per element.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Parsed(Vec<Chord>);

impl TryFrom<String> for Parsed {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Chord::parse(&s).map(Parsed)
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> de::Visitor<'de> for V {
            type Value = Keys;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(r#"a key like "x" or "ctrl+p", or a list of them"#)
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Keys, E> {
                Chord::parse(s).map(Keys).map_err(E::custom)
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Keys, A::Error> {
                let mut out = Vec::new();
                while let Some(Parsed(chords)) = seq.next_element()? {
                    out.extend(chords);
                }
                Ok(Keys(out))
            }
        }
        d.deserialize_any(V)
    }
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{Edge, KeyEvent};

    fn keymap(toml: &str) -> Result<Keymap> {
        Config::parse(toml)?.keymap()
    }

    fn err(toml: &str) -> String {
        format!("{:#}", keymap(toml).unwrap_err())
    }

    fn down(key: PhysKey, mods: Mods) -> KeyEvent {
        KeyEvent {
            key,
            edge: Edge::Down,
            mods,
        }
    }

    #[test]
    fn empty_is_defaults() {
        assert_eq!(keymap("").unwrap(), Keymap::default());
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../config.example.toml");
        assert_eq!(keymap(text).unwrap(), Keymap::default());
    }

    #[test]
    fn override_replaces_and_steals() {
        let km = keymap("[bind.nes]\na = \"w\"\n").unwrap();
        assert_eq!(km.buttons_for(PhysKey::Us('w')), [Button::A]);
        assert!(km.buttons_for(PhysKey::Us('x')).is_empty());
        assert!(km.buttons_for(PhysKey::Us('k')).is_empty());
        // Up keeps its other default.
        assert_eq!(km.buttons_for(PhysKey::Up), [Button::Up]);
    }

    #[test]
    fn unbind_and_list() {
        let km = keymap("[bind.nes]\nselect = []\nb = [\"z\", \"KeyN\"]\n").unwrap();
        assert!(km.buttons_for(PhysKey::Us(' ')).is_empty());
        assert_eq!(km.buttons_for(PhysKey::Us('n')), [Button::B]);
    }

    #[test]
    fn commands_with_mods() {
        let km = keymap("[commands]\npause = \"ctrl+p\"\nquit = \"f10\"\n").unwrap();
        assert_eq!(
            km.command(&down(PhysKey::Us('p'), Mods::CTRL)),
            Some(Command::Pause)
        );
        assert_eq!(km.command(&down(PhysKey::Us('p'), Mods::NONE)), None);
        assert_eq!(km.command(&down(PhysKey::Us('q'), Mods::NONE)), None);
        assert_eq!(
            km.command(&down(PhysKey::F(10), Mods::NONE)),
            Some(Command::Quit)
        );
        // Ctrl+C survives rebinding quit.
        assert_eq!(
            km.command(&down(PhysKey::Us('c'), Mods::CTRL)),
            Some(Command::Quit)
        );
    }

    #[test]
    fn errors() {
        assert!(err("[bind.nes]\njump = \"x\"\n").contains("unknown field `jump`"));
        assert!(err("[bind.snes]\n").contains("unknown field `snes`"));
        assert!(err("[bind.nes]\na = \"!\"\n").contains("unshifted"));
        assert!(err("[bind.nes]\na = [\"x\", \"bogus\"]\n").contains("unknown key `bogus`"));
        assert!(err("[bind.nes]\na = 5\n").contains("a key like"));
        assert!(err("[bind.nes]\na = \"ctrl+x\"\n").contains("can't take modifiers"));
        assert!(
            err("[bind.nes]\na = \"m\"\n[commands]\nreset = \"m\"\n")
                .contains("`m` is bound to both bind.nes.a and commands.reset")
        );
        assert!(
            err("[commands]\nreset = \"m\"\npause = \"m\"\n")
                .contains("`m` is bound to both commands.pause and commands.reset")
        );
        assert!(err("[commands]\npause = \"ctrl+c\"\n").contains("always quits"));
    }

    #[test]
    fn error_points_at_the_line() {
        let e = err("[bind.nes]\nup = \"w\"\nb = \"nope\"\n");
        assert!(e.contains("line 3"), "{e}");
    }
}

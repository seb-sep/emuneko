//! User config (TOML): key bindings for emulator commands and each console's
//! pad.
//!
//! ```toml
//! [commands]
//! pause = ["p", "f2"]
//!
//! [bind.nes]
//! a = ["x", "k"]      # a list of keys...
//! start = "enter"     # ...or a single key
//! select = []         # unbind
//! ```
//!
//! Every entry is optional. Setting a command or button replaces its
//! defaults, and keys you assign anywhere are also removed from the defaults
//! you didn't override, so `a = "w"` just works without rebinding Up.
//!
//! Sections deserialize straight into typed enums ([`Command`], and each
//! console's [`PadButton`] enum, e.g. [`NesButton`]), so unknown consoles,
//! buttons and commands are serde errors with line numbers. After parsing,
//! the file is resolved for a console into a [`Keymap`] and validated: any
//! key bound twice is an error. Every console's section is checked, not just
//! the running one's. Bindings are single physical keys (no modifier
//! combos); Ctrl+C always quits.
//!
//! Key names: see [`PhysKey::parse_name`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, de};
use toml::Spanned;

use crate::input::{Action, Command, Keymap, PadButton};
use crate::keys::PhysKey;
use crate::nes::NesButton;

/// A parsed config file. Names are already typed; key conflicts are
/// checked by [`Config::keymap`].
#[derive(Default, Debug)]
pub struct Config {
    commands: Vec<Entry<Command>>,
    bind: Bind,
}

/// `[bind.*]`: one field per console.
#[derive(Default, Debug)]
pub struct Bind {
    pub(crate) nes: Vec<Entry<NesButton>>,
}

/// `name = keys`, with its line in the file.
#[derive(Debug)]
pub struct Entry<T> {
    what: T,
    line: usize,
    keys: Vec<PhysKey>,
}

/// The file as serde sees it.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Raw {
    commands: BTreeMap<Spanned<Command>, Keys>,
    bind: RawBind,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawBind {
    nes: BTreeMap<Spanned<NesButton>, Keys>,
}

/// Keys bound to one action: `"x"` or `["x", "k"]`.
#[derive(Clone, Default, Debug, PartialEq)]
struct Keys(Vec<PhysKey>);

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
    /// nothing (all defaults). Returns the file used, if any.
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
        let raw: Raw = toml::from_str(text)?;
        let line = |start: usize| text[..start].matches('\n').count() + 1;
        fn entries<T: Copy + Ord>(
            m: BTreeMap<Spanned<T>, Keys>,
            line: impl Fn(usize) -> usize,
        ) -> Vec<Entry<T>> {
            let mut v: Vec<Entry<T>> = m
                .into_iter()
                .map(|(k, keys)| Entry {
                    line: line(k.span().start),
                    what: k.into_inner(),
                    keys: keys.0,
                })
                .collect();
            v.sort_by_key(|e| e.line);
            v
        }
        Ok(Config {
            commands: entries(raw.commands, line),
            bind: Bind {
                nes: entries(raw.bind.nes, line),
            },
        })
    }

    /// Check every console's bindings, then resolve them for `B`.
    pub fn keymap<B: PadButton>(&self) -> Result<Keymap<B>> {
        // One line per console in `Bind`.
        self.resolve::<NesButton>()?;
        self.resolve::<B>()
    }

    /// Defaults + this file for console `B`, with every key bound at most
    /// once across the commands and the pad.
    fn resolve<B: PadButton>(&self) -> Result<Keymap<B>> {
        let commands = Command::ALL.iter().map(|&c| Slot {
            action: Action::Command(c),
            name: format!("commands.{}", c.name()),
            user: self.commands.iter().find(|e| e.what == c).map(Entry::erase),
            defaults: c.default_keys(),
        });
        let buttons = B::ALL.iter().map(|&b| Slot {
            action: Action::Button(b),
            name: format!("bind.{}.{}", B::ID, b.name()),
            user: B::section(&self.bind)
                .iter()
                .find(|e| e.what == b)
                .map(Entry::erase),
            defaults: b.default_keys(),
        });
        let slots: Vec<Slot<B>> = commands.chain(buttons).collect();

        // Keys the user assigned anywhere are dropped from untouched defaults.
        let taken: HashSet<PhysKey> = slots
            .iter()
            .filter_map(|s| s.user.map(|(_, keys)| keys))
            .flatten()
            .copied()
            .collect();

        let mut km = Keymap::default();
        let mut origin: HashMap<PhysKey, String> = HashMap::new();
        for Slot {
            action,
            name,
            user,
            defaults,
        } in slots
        {
            let (keys, from): (Vec<PhysKey>, String) = match user {
                Some((line, keys)) => (keys.to_vec(), format!("{name} (line {line})")),
                None => (
                    defaults
                        .iter()
                        .flat_map(|n| PhysKey::parse_name(n).expect("default key names parse"))
                        .filter(|k| !taken.contains(k))
                        .collect(),
                    format!("{name} (default)"),
                ),
            };
            for k in keys {
                if let Some(prev) = origin.insert(k, from.clone()) {
                    if prev == from {
                        bail!("`{}` is listed twice in {from}", k.name());
                    }
                    bail!("`{}` is bound to both {prev} and {from}", k.name());
                }
                km.bind(k, action);
            }
        }
        Ok(km)
    }
}

/// One bindable action while resolving: its config path, the user's entry
/// (line, keys) if any, and its default key names.
struct Slot<'a, B> {
    action: Action<B>,
    name: String,
    user: Option<(usize, &'a [PhysKey])>,
    defaults: &'static [&'static str],
}

impl<T> Entry<T> {
    fn erase(&self) -> (usize, &[PhysKey]) {
        (self.line, &self.keys)
    }
}

// --------------------------------------------------------------------------
// Deserializing key lists
// --------------------------------------------------------------------------

/// One key name, parsed. Separate type so serde reports errors per element.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Parsed(Vec<PhysKey>);

impl TryFrom<String> for Parsed {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        PhysKey::parse_name(&s).map(Parsed)
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> de::Visitor<'de> for V {
            type Value = Keys;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(r#"a key like "x", or a list of them"#)
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Keys, E> {
                PhysKey::parse_name(s).map(Keys).map_err(E::custom)
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Keys, A::Error> {
                let mut out = Vec::new();
                while let Some(Parsed(keys)) = seq.next_element()? {
                    out.extend(keys);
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

    fn keymap(toml: &str) -> Result<Keymap<NesButton>> {
        Config::parse(toml)?.keymap()
    }

    fn err(toml: &str) -> String {
        format!("{:#}", keymap(toml).unwrap_err())
    }

    fn btn(b: NesButton) -> Option<Action<NesButton>> {
        Some(Action::Button(b))
    }

    #[test]
    fn defaults_are_valid() {
        Config::default().keymap::<NesButton>().unwrap();
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../config.example.toml");
        assert_eq!(keymap(text).unwrap(), keymap("").unwrap());
    }

    #[test]
    fn override_replaces_and_steals() {
        let km = keymap("[bind.nes]\na = \"w\"\n").unwrap();
        assert_eq!(km.get(PhysKey::Char('w')), btn(NesButton::A));
        assert_eq!(km.get(PhysKey::Char('x')), None);
        assert_eq!(km.get(PhysKey::Char('k')), None);
        // Up keeps its other default.
        assert_eq!(km.get(PhysKey::Up), btn(NesButton::Up));
    }

    #[test]
    fn commands_steal_from_buttons() {
        let km = keymap("[commands]\npause = \"x\"\n").unwrap();
        assert_eq!(
            km.get(PhysKey::Char('x')),
            Some(Action::Command(Command::Pause))
        );
        assert_eq!(km.get(PhysKey::Char('p')), None);
        assert_eq!(km.get(PhysKey::Char('k')), btn(NesButton::A));
    }

    #[test]
    fn unbind_and_list() {
        let km = keymap("[bind.nes]\nselect = []\nb = [\"z\", \"KeyN\"]\n").unwrap();
        assert_eq!(km.get(PhysKey::Char(' ')), None);
        assert_eq!(km.get(PhysKey::Char('n')), btn(NesButton::B));
    }

    #[test]
    fn errors() {
        let e = err("[bind.nes]\njump = \"x\"\n");
        assert!(e.contains("line 2"), "{e}");
        assert!(
            e.contains("unknown variant `jump`, expected one of `up`, `down`"),
            "{e}"
        );
        let e = err("[bind.snes]\n");
        assert!(
            e.contains("line 1") && e.contains("unknown field `snes`, expected `nes`"),
            "{e}"
        );
        let e = err("\n[commands]\npasue = \"x\"\n");
        assert!(
            e.contains("line 3") && e.contains("unknown variant `pasue`"),
            "{e}"
        );
        assert!(err("[bind.nes]\na = \"!\"\n").contains("unshifted"));
        assert!(err("[bind.nes]\na = [\"x\", \"bogus\"]\n").contains("unknown key `bogus`"));
        assert!(err("[bind.nes]\na = 5\n").contains("a key like"));
        assert!(err("[bind.nes]\na = \"ctrl+x\"\n").contains("single keys"));
        assert!(err("[bind.nes]\nup = \"w\"\nb = \"nope\"\n").contains("line 3"));
    }

    #[test]
    fn duplicate_keys() {
        let e = err("[commands]\nreset = \"m\"\n[bind.nes]\na = \"m\"\n");
        assert_eq!(
            e,
            "`m` is bound to both commands.reset (line 2) and bind.nes.a (line 4)"
        );
        let e = err("[bind.nes]\na = \"m\"\nb = \"m\"\n");
        assert!(
            e.contains("bind.nes.a (line 2) and bind.nes.b (line 3)"),
            "{e}"
        );
        let e = err("[bind.nes]\na = [\"m\", \"m\"]\n");
        assert_eq!(e, "`m` is listed twice in bind.nes.a (line 2)");
        // `shift` is both sides, so it collides with an explicit side.
        assert!(err("[bind.nes]\nselect = [\"shift\", \"leftshift\"]\n").contains("listed twice"));
    }
}

//! User config (TOML): key bindings for emulator commands and each console's
//! pad. Read from `~/.emuneko/config.toml` (or `--config PATH`); with no
//! file, every console uses its built-in defaults.
//!
//! ```toml
//! [commands]
//! pause = ["p", "f2"]
//!
//! [bind.<console>]   # one per console
//! a = ["x", "k"]      # a list of keys...
//! start = "enter"     # ...or a single key
//! select = []         # unbind
//! ```
//!
//! Every entry is optional. Setting a command or button replaces its
//! defaults, and keys you assign anywhere are also removed from the defaults
//! you didn't override, so `a = "w"` just works without rebinding Up.
//!
//! Sections deserialize straight into typed enums: [`Command`], and for
//! `[bind.<console>]` the [`PadButton`] enum whose `CONSOLE` is that name.
//! This module knows no consoles; [`Config::keymap`] parses just `B`'s
//! section, so unknown buttons and commands are serde errors with line
//! numbers. The file is then resolved into a [`Keymap`] and validated: any
//! key bound twice is an error. The cores side (`cores::keymap`) runs this
//! for every console it knows and rejects unknown section names with
//! [`Config::check_consoles`]. Bindings are single physical keys (no
//! modifier combos); Ctrl+C always quits.
//!
//! Key names: see [`PhysKey::parse_name`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, de};
use toml::Spanned;

use super::keys::PhysKey;
use super::{Action, Command, Keymap, PadButton};

/// A parsed config file. `[commands]` is typed already; each `[bind.*]`
/// section is parsed when it's asked for by [`Config::keymap`], since only
/// the console's [`PadButton`] type knows its buttons.
#[derive(Default, Debug)]
pub struct Config {
    /// The file, re-read for each console's section (keeps line numbers).
    text: String,
    commands: Vec<Entry<Command>>,
    /// `[bind.<console>]` section names, each with its line.
    consoles: Vec<(String, usize)>,
}

/// `name = keys`, with its line in the file.
#[derive(Debug)]
struct Entry<T> {
    what: T,
    line: usize,
    keys: Vec<PhysKey>,
}

/// The file as serde sees it, minus the pads.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Raw {
    commands: BTreeMap<Spanned<Command>, Keys>,
    bind: BTreeMap<Spanned<String>, IgnoredAny>,
}

/// The file again, keeping only `[bind.<B::CONSOLE>]`.
#[derive(Deserialize)]
#[serde(bound = "")]
struct RawPad<B: PadButton> {
    #[serde(default)]
    bind: Section<B>,
}

/// One console's `[bind.*]` entries.
struct Section<B>(BTreeMap<Spanned<B>, Keys>);

/// Keys bound to one action: `"x"` or `["x", "k"]`.
#[derive(Clone, Default, Debug, PartialEq)]
struct Keys(Vec<PhysKey>);

// --------------------------------------------------------------------------
// Loading
// --------------------------------------------------------------------------

/// `~/.emuneko/config.toml`.
pub fn default_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".emuneko").join("config.toml"))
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
        let mut consoles: Vec<(String, usize)> = raw
            .bind
            .into_keys()
            .map(|k| (k.get_ref().clone(), line(text, k.span().start)))
            .collect();
        consoles.sort_by_key(|c| c.1);
        Ok(Config {
            text: text.to_owned(),
            commands: entries(text, raw.commands),
            consoles,
        })
    }

    /// Fail on any `[bind.<console>]` section not in `known`.
    pub fn check_consoles(&self, known: &[&str]) -> Result<()> {
        for (name, line) in &self.consoles {
            if !known.contains(&name.as_str()) {
                let known: Vec<String> = known.iter().map(|k| format!("`{k}`")).collect();
                bail!(
                    "unknown console `{name}` in [bind.{name}] (line {line}), expected one of {}",
                    known.join(", ")
                );
            }
        }
        Ok(())
    }

    /// The `[bind.<B::CONSOLE>]` entries, typed.
    fn section<B: PadButton>(&self) -> Result<Vec<Entry<B>>> {
        if self.text.is_empty() {
            return Ok(Vec::new());
        }
        let raw: RawPad<B> = toml::from_str(&self.text)?;
        Ok(entries(&self.text, raw.bind.0))
    }

    /// Defaults + this file for console `B`, with every key bound at most
    /// once across the commands and the pad. Only checks `B`'s section; see
    /// `cores::keymap` for checking every console's.
    pub fn keymap<B: PadButton>(&self) -> Result<Keymap<B>> {
        let pad = self.section::<B>()?;
        let commands = Command::ALL.iter().map(|&c| Slot {
            action: Action::Command(c),
            name: format!("commands.{}", c.name()),
            user: self.commands.iter().find(|e| e.what == c).map(Entry::erase),
            defaults: c.default_keys(),
        });
        let buttons = B::ALL.iter().map(|&b| Slot {
            action: Action::Button(b),
            name: format!("bind.{}.{}", B::CONSOLE, b.name()),
            user: pad.iter().find(|e| e.what == b).map(Entry::erase),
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

/// 1-based line of byte offset `start`.
fn line(text: &str, start: usize) -> usize {
    text[..start].matches('\n').count() + 1
}

/// A section's entries in file order.
fn entries<T: Ord>(text: &str, m: BTreeMap<Spanned<T>, Keys>) -> Vec<Entry<T>> {
    let mut v: Vec<Entry<T>> = m
        .into_iter()
        .map(|(k, keys)| Entry {
            line: line(text, k.span().start),
            what: k.into_inner(),
            keys: keys.0,
        })
        .collect();
    v.sort_by_key(|e| e.line);
    v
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

impl<B> Default for Section<B> {
    fn default() -> Self {
        Section(BTreeMap::new())
    }
}

/// `[bind]`: deserializes `B`'s table and skips the others (they're checked
/// by their own consoles, and their names by [`Config::check_consoles`]).
impl<'de, B: PadButton> Deserialize<'de> for Section<B> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<B>(PhantomData<B>);
        impl<'de, B: PadButton> de::Visitor<'de> for V<B> {
            type Value = Section<B>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table of consoles")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Section<B>, A::Error> {
                let mut out = Section::default();
                while let Some(console) = map.next_key::<String>()? {
                    if console == B::CONSOLE {
                        out = Section(map.next_value()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(out)
            }
        }
        d.deserialize_map(V(PhantomData))
    }
}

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
    use crate::input::test_pad::Btn;

    fn keymap(toml: &str) -> Result<Keymap<Btn>> {
        Config::parse(toml)?.keymap()
    }

    fn err(toml: &str) -> String {
        format!("{:#}", keymap(toml).unwrap_err())
    }

    fn btn(b: Btn) -> Option<Action<Btn>> {
        Some(Action::Button(b))
    }

    #[test]
    fn defaults_are_valid() {
        Config::default().keymap::<Btn>().unwrap();
        assert_eq!(keymap("").unwrap(), Config::default().keymap().unwrap());
    }

    #[test]
    fn override_replaces_and_steals() {
        let km = keymap("[bind.toy]\na = \"w\"\n").unwrap();
        assert_eq!(km.get(PhysKey::Char('w')), btn(Btn::A));
        assert_eq!(km.get(PhysKey::Char('x')), None);
        assert_eq!(km.get(PhysKey::Char('k')), None);
        // Up keeps its other default.
        assert_eq!(km.get(PhysKey::Up), btn(Btn::Up));
    }

    #[test]
    fn commands_steal_from_buttons() {
        let km = keymap("[commands]\npause = \"x\"\n").unwrap();
        assert_eq!(
            km.get(PhysKey::Char('x')),
            Some(Action::Command(Command::Pause))
        );
        assert_eq!(km.get(PhysKey::Char('p')), None);
        assert_eq!(km.get(PhysKey::Char('k')), btn(Btn::A));
    }

    #[test]
    fn unbind_and_list() {
        let km = keymap("[bind.toy]\nselect = []\nb = [\"z\", \"KeyN\"]\n").unwrap();
        assert_eq!(km.get(PhysKey::Char(' ')), None);
        assert_eq!(km.get(PhysKey::Char('n')), btn(Btn::B));
    }

    #[test]
    fn other_consoles_are_skipped() {
        // Another console's section, even one this pad can't parse, and its
        // keys don't affect this console.
        let km = keymap("[bind.other]\njump = \"x\"\n[bind.toy]\nb = \"m\"\n").unwrap();
        assert_eq!(km.get(PhysKey::Char('x')), btn(Btn::A));
        assert_eq!(km.get(PhysKey::Char('m')), btn(Btn::B));
    }

    #[test]
    fn check_consoles() {
        let cfg = Config::parse("[commands]\n\n[bind.toy]\n[bind.zap]\n").unwrap();
        cfg.check_consoles(&["zap", "toy"]).unwrap();
        let e = cfg.check_consoles(&["toy", "zip"]).unwrap_err().to_string();
        assert_eq!(
            e,
            "unknown console `zap` in [bind.zap] (line 4), expected one of `toy`, `zip`"
        );
    }

    #[test]
    fn errors() {
        let e = err("[bind.toy]\njump = \"x\"\n");
        assert!(e.contains("line 2"), "{e}");
        assert!(
            e.contains("unknown variant `jump`, expected one of `up`, `right`"),
            "{e}"
        );
        let e = err("\n[commands]\npasue = \"x\"\n");
        assert!(
            e.contains("line 3") && e.contains("unknown variant `pasue`"),
            "{e}"
        );
        let e = err("[bind]\ntoy = 5\n");
        assert!(e.contains("line 2") && e.contains("invalid type"), "{e}");
        assert!(err("[bind.toy]\na = \"!\"\n").contains("unshifted"));
        assert!(err("[bind.toy]\na = [\"x\", \"bogus\"]\n").contains("unknown key `bogus`"));
        assert!(err("[bind.toy]\na = 5\n").contains("a key like"));
        assert!(err("[bind.toy]\na = \"ctrl+x\"\n").contains("single keys"));
        assert!(err("[bind.toy]\nup = \"w\"\nb = \"nope\"\n").contains("line 3"));
        assert!(err("[other]\n").contains("unknown field `other`"));
    }

    #[test]
    fn duplicate_keys() {
        let e = err("[commands]\nreset = \"m\"\n[bind.toy]\na = \"m\"\n");
        assert_eq!(
            e,
            "`m` is bound to both commands.reset (line 2) and bind.toy.a (line 4)"
        );
        let e = err("[bind.toy]\na = \"m\"\nb = \"m\"\n");
        assert!(
            e.contains("bind.toy.a (line 2) and bind.toy.b (line 3)"),
            "{e}"
        );
        let e = err("[bind.toy]\na = [\"m\", \"m\"]\n");
        assert_eq!(e, "`m` is listed twice in bind.toy.a (line 2)");
        // `shift` is both sides, so it collides with an explicit side.
        assert!(err("[bind.toy]\nselect = [\"shift\", \"leftshift\"]\n").contains("listed twice"));
    }
}

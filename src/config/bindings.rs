//! Resolving the file's `[commands]` and `[bind.<console>]` entries into a
//! [`Keymap`] for one console.
//!
//! `[commands]` deserializes straight into [`Command`], and `[bind.<console>]`
//! into the [`PadButton`] enum whose `CONSOLE` is that name. This module
//! knows no consoles: [`Config::bindings`] parses just `B`'s section, so
//! unknown buttons and commands are serde errors with line numbers. The
//! entries are then merged over the defaults: setting a command or button
//! replaces its defaults, and keys assigned anywhere are dropped from the
//! defaults that weren't overridden, so `a = "w"` works without rebinding Up.
//! Any key bound twice is an error. Bindings are single physical keys (no
//! modifier combos); Ctrl+C always quits.
//!
//! Key names: see [`PhysKey::parse_name`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;

use anyhow::{Result, bail};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, de};
use toml::Spanned;

use super::{Config, line};
use crate::input::keys::PhysKey;
use crate::input::{Action, Command, Keymap};
use emuneko_core::named::Named;
use emuneko_core::pad::PadButton;

/// `name = keys`, with its line in the file.
#[derive(Debug)]
pub(super) struct Entry<T> {
    what: T,
    line: usize,
    keys: Keys,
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

/// Keys bound to one action: `"x"` or `["x", "k"]`, with the names as
/// written (for `config show`).
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Keys {
    keys: Vec<PhysKey>,
    names: Vec<String>,
}

/// One resolved command or button of one console, for `config show`.
#[derive(Clone, Debug)]
pub struct Binding {
    /// `commands.quit`, `bind.nes.a`.
    pub path: String,
    /// `quit`, `a`.
    pub name: &'static str,
    /// Its line in the file, or `None` for the defaults.
    pub line: Option<usize>,
    /// Key names: as written in the file, or the defaults that are left.
    pub names: Vec<String>,
    pub keys: Vec<PhysKey>,
    /// Default keys dropped because the file binds them elsewhere: the key
    /// and where (`bind.gba.l, line 3`).
    pub dropped: Vec<(String, String)>,
}

impl Config {
    /// The `[bind.<B::CONSOLE>]` entries, typed.
    fn section<B: PadButton>(&self) -> Result<Vec<Entry<B>>> {
        if self.text.is_empty() {
            return Ok(Vec::new());
        }
        let raw: RawPad<B> = toml::from_str(&self.text)?;
        Ok(entries(&self.text, raw.bind.0))
    }

    /// Defaults + this file for console `B`: the keymap, and every command
    /// and button with where its keys came from. Every key is bound at most
    /// once across the commands and the pad.
    pub fn bindings<B: PadButton>(&self) -> Result<(Keymap<B>, Vec<Binding>)> {
        let pad = self.section::<B>()?;
        let commands = Command::ALL.iter().map(|&c| Slot {
            action: Action::Command(c),
            path: format!("commands.{}", c.name()),
            name: c.name(),
            user: self.commands.iter().find(|e| e.what == c).map(Entry::erase),
            defaults: c.default_keys(),
        });
        let buttons = B::ALL.iter().map(|&b| Slot {
            action: Action::Button(b),
            path: format!("bind.{}.{}", B::CONSOLE, b.name()),
            name: b.name(),
            user: pad.iter().find(|e| e.what == b).map(Entry::erase),
            defaults: b.default_keys(),
        });
        let slots: Vec<Slot<B>> = commands.chain(buttons).collect();

        // Keys the user assigned anywhere are dropped from untouched defaults.
        let mut taken: HashMap<PhysKey, String> = HashMap::new();
        for s in &slots {
            if let Some((line, keys)) = s.user {
                for &k in &keys.keys {
                    taken
                        .entry(k)
                        .or_insert_with(|| format!("{}, line {line}", s.path));
                }
            }
        }

        let mut km = Keymap::default();
        let mut out = Vec::new();
        let mut origin: HashMap<PhysKey, String> = HashMap::new();
        for s in slots {
            let (b, from) = match s.user {
                Some((line, keys)) => (
                    Binding {
                        path: s.path.clone(),
                        name: s.name,
                        line: Some(line),
                        names: keys.names.clone(),
                        keys: keys.keys.clone(),
                        dropped: Vec::new(),
                    },
                    format!("{} (line {line})", s.path),
                ),
                None => {
                    let d = defaults_minus(s.defaults, &taken);
                    (
                        Binding {
                            path: s.path.clone(),
                            name: s.name,
                            line: None,
                            names: d.names,
                            keys: d.keys,
                            dropped: d.dropped,
                        },
                        format!("{} (default)", s.path),
                    )
                }
            };
            for &k in &b.keys {
                if let Some(prev) = origin.insert(k, from.clone()) {
                    if prev == from {
                        bail!("`{}` is listed twice in {from}", k.name());
                    }
                    bail!("`{}` is bound to both {prev} and {from}", k.name());
                }
                km.bind(k, s.action);
            }
            out.push(b);
        }
        Ok((km, out))
    }
}

/// Default keys minus the ones in `taken` (key -> who took it).
pub struct Remaining {
    /// The default names whose keys are all left, and the names of the keys
    /// left of the others (`shift` minus `leftshift` is `rightshift`).
    pub names: Vec<String>,
    pub keys: Vec<PhysKey>,
    pub dropped: Vec<(String, String)>,
}

pub fn defaults_minus(defaults: &[&str], taken: &HashMap<PhysKey, String>) -> Remaining {
    let mut r = Remaining {
        names: Vec::new(),
        keys: Vec::new(),
        dropped: Vec::new(),
    };
    for name in defaults {
        let keys = PhysKey::parse_name(name).expect("default key names parse");
        let left: Vec<PhysKey> = keys
            .iter()
            .filter(|k| !taken.contains_key(k))
            .copied()
            .collect();
        for k in &keys {
            if let Some(by) = taken.get(k) {
                r.dropped.push((k.name(), by.clone()));
            }
        }
        if left.len() == keys.len() {
            r.names.push((*name).to_owned());
        } else {
            r.names.extend(left.iter().map(|k| k.name()));
        }
        r.keys.extend(left);
    }
    r
}

/// A section's entries in file order.
pub(super) fn entries<T: Ord>(text: &str, m: BTreeMap<Spanned<T>, Keys>) -> Vec<Entry<T>> {
    let mut v: Vec<Entry<T>> = m
        .into_iter()
        .map(|(k, keys)| Entry {
            line: line(text, k.span().start),
            what: k.into_inner(),
            keys,
        })
        .collect();
    v.sort_by_key(|e| e.line);
    v
}

/// One bindable action while resolving: its config path, the user's entry
/// (line, keys) if any, and its default key names.
struct Slot<'a, B> {
    action: Action<B>,
    path: String,
    name: &'static str,
    user: Option<(usize, &'a Keys)>,
    defaults: &'static [&'static str],
}

impl<T> Entry<T> {
    fn erase(&self) -> (usize, &Keys) {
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
/// by their own consoles, and their names by [`Config::check`]).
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
struct Parsed(String, Vec<PhysKey>);

impl TryFrom<String> for Parsed {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let keys = PhysKey::parse_name(&s)?;
        Ok(Parsed(s, keys))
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
                let keys = PhysKey::parse_name(s).map_err(E::custom)?;
                Ok(Keys {
                    keys,
                    names: vec![s.to_owned()],
                })
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Keys, A::Error> {
                let mut out = Keys::default();
                while let Some(Parsed(name, keys)) = seq.next_element()? {
                    out.keys.extend(keys);
                    out.names.push(name);
                }
                Ok(out)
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
    fn bindings_report_sources() {
        let cfg = Config::parse("[commands]\nquit = \"KeyQ\"\n[bind.toy]\nselect = [\"leftshift\"]\nup = [\"escape\"]\n").unwrap();
        let (_, b) = cfg.bindings::<Btn>().unwrap();
        let get = |p: &str| b.iter().find(|b| b.path == p).unwrap().clone();
        let quit = get("commands.quit");
        assert_eq!((quit.line, quit.names), (Some(2), vec!["KeyQ".to_owned()]));
        let a = get("bind.toy.a");
        assert_eq!(
            (a.line, a.names, a.dropped.len()),
            (None, vec!["x".into(), "k".into()], 0)
        );
        let up = get("bind.toy.up");
        assert_eq!(up.names, ["escape"]);
        // Select's own entry; Right keeps its defaults.
        assert_eq!(get("bind.toy.select").names, ["leftshift"]);
        assert_eq!(get("bind.toy.right").names, ["right", "d"]);
        assert_eq!(b.len(), Command::ALL.len() + 5);

        // `shift` partly taken leaves the other side, and says by whom.
        let cfg = Config::parse("[bind.toy]\nup = \"leftshift\"\n").unwrap();
        let (_, b) = cfg.bindings::<Btn>().unwrap();
        let sel = b.iter().find(|b| b.path == "bind.toy.select").unwrap();
        assert_eq!(sel.names, ["backspace", "space", "rightshift"]);
        assert_eq!(
            sel.dropped,
            [("leftshift".to_owned(), "bind.toy.up, line 2".to_owned())]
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
        assert!(err("[commands]\nquit = [\"q\", 1]\n").contains("line 2"));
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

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
//! After parsing, the file is resolved against an [`InputSpec`] (the
//! commands plus the running core's [`PadSpec`]) and validated: unknown
//! consoles, buttons or commands and any key bound twice are errors. Every
//! known console's section is checked, not just the running one's. Bindings
//! are single physical keys (no modifier combos); Ctrl+C always quits.
//!
//! Key names: see [`PhysKey::parse_name`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, de};
use toml::Spanned;

use crate::input::{Action, ButtonId, InputSpec, Keymap, PadSpec};
use crate::keys::PhysKey;

/// A parsed (not yet validated) config file.
#[derive(Default, Debug)]
pub struct Config {
    commands: Vec<Entry>,
    bind: Vec<Section>,
}

/// `[bind.<pad>]`
#[derive(Debug)]
struct Section {
    pad: String,
    line: usize,
    entries: Vec<Entry>,
}

/// `name = keys`
#[derive(Debug)]
struct Entry {
    name: String,
    line: usize,
    keys: Vec<PhysKey>,
}

/// The file as serde sees it; names are checked later against a spec.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Raw {
    commands: BTreeMap<Spanned<String>, Keys>,
    bind: BTreeMap<Spanned<String>, BTreeMap<Spanned<String>, Keys>>,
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
        let line = |s: &Spanned<String>| text[..s.span().start].matches('\n').count() + 1;
        let entries = |m: BTreeMap<Spanned<String>, Keys>| {
            let mut v: Vec<Entry> = m
                .into_iter()
                .map(|(k, keys)| Entry {
                    line: line(&k),
                    name: k.into_inner(),
                    keys: keys.0,
                })
                .collect();
            v.sort_by_key(|e| e.line);
            v
        };
        let mut bind: Vec<Section> = raw
            .bind
            .into_iter()
            .map(|(pad, m)| Section {
                line: line(&pad),
                pad: pad.into_inner(),
                entries: entries(m),
            })
            .collect();
        bind.sort_by_key(|s| s.line);
        Ok(Config {
            commands: entries(raw.commands),
            bind,
        })
    }

    /// Validate the whole file against every pad in `known`, then resolve it
    /// for `active` (whose pad must be among `known`).
    pub fn keymap(&self, active: &InputSpec, known: &[PadSpec]) -> Result<Keymap> {
        for s in &self.bind {
            if !known.iter().any(|p| p.id == s.pad) {
                let ids: Vec<&str> = known.iter().map(|p| p.id.as_str()).collect();
                bail!(
                    "line {}: [bind.{}]: unknown console (known: {})",
                    s.line,
                    s.pad,
                    ids.join(", ")
                );
            }
        }
        for pad in known.iter().filter(|p| p.id != active.pad.id) {
            self.resolve(&InputSpec {
                commands: active.commands.clone(),
                pad: pad.clone(),
            })?;
        }
        self.resolve(active)
    }

    /// Defaults + this file for one spec, with every key bound at most once.
    fn resolve(&self, spec: &InputSpec) -> Result<Keymap> {
        let pad_id = &spec.pad.id;
        let section = self.bind.iter().find(|s| &s.pad == pad_id);
        let mut user: HashMap<Action, &Entry> = HashMap::new();
        for e in &self.commands {
            let Some(c) = spec.commands.iter().find(|c| c.command.name() == e.name) else {
                let names: Vec<&str> = spec.commands.iter().map(|c| c.command.name()).collect();
                bail!(
                    "line {}: commands.{}: unknown command (commands: {})",
                    e.line,
                    e.name,
                    names.join(", ")
                );
            };
            user.insert(Action::Command(c.command), e);
        }
        for e in section.iter().flat_map(|s| &s.entries) {
            let Some(b) = spec.pad.button(&e.name) else {
                bail!(
                    "line {}: bind.{pad_id}.{}: unknown {pad_id} button (buttons: {})",
                    e.line,
                    e.name,
                    spec.pad.button_ids()
                );
            };
            user.insert(Action::Button(b), e);
        }
        let taken: HashSet<PhysKey> = user.values().flat_map(|e| e.keys.iter().copied()).collect();

        // (action, config path, default keys), commands first.
        let actions = spec
            .commands
            .iter()
            .map(|c| {
                let name = format!("commands.{}", c.command.name());
                (Action::Command(c.command), name, &c.default_keys)
            })
            .chain(spec.pad.buttons.iter().enumerate().map(|(i, b)| {
                let name = format!("bind.{pad_id}.{}", b.id);
                (Action::Button(ButtonId(i as u8)), name, &b.default_keys)
            }));

        let mut km = Keymap::default();
        let mut origin: HashMap<PhysKey, String> = HashMap::new();
        for (action, name, defaults) in actions {
            let (keys, from): (Vec<PhysKey>, String) = match user.get(&action) {
                Some(e) => (e.keys.clone(), format!("{name} (line {})", e.line)),
                None => (
                    defaults
                        .iter()
                        .copied()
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
    use crate::input::Command;
    use crate::nes;

    /// A second console, to exercise multi-pad validation.
    fn mini() -> PadSpec {
        PadSpec::from_table("mini", &[("fire", "F", &["x"]), ("jump", "J", &["c"])])
    }

    fn known() -> Vec<PadSpec> {
        vec![nes::pad_spec(), mini()]
    }

    fn keymap(toml: &str) -> Result<Keymap> {
        Config::parse(toml)?.keymap(&InputSpec::new(nes::pad_spec()), &known())
    }

    fn err(toml: &str) -> String {
        format!("{:#}", keymap(toml).unwrap_err())
    }

    fn btn(id: &str) -> Option<Action> {
        nes::pad_spec().button(id).map(Action::Button)
    }

    #[test]
    fn defaults_are_valid_for_every_pad() {
        let cfg = Config::default();
        for pad in known() {
            cfg.keymap(&InputSpec::new(pad), &known()).unwrap();
        }
    }

    #[test]
    fn example_file_is_defaults() {
        let text = include_str!("../config.example.toml");
        assert_eq!(keymap(text).unwrap(), keymap("").unwrap());
    }

    #[test]
    fn override_replaces_and_steals() {
        let km = keymap("[bind.nes]\na = \"w\"\n").unwrap();
        assert_eq!(km.get(PhysKey::Us('w')), btn("a"));
        assert_eq!(km.get(PhysKey::Us('x')), None);
        assert_eq!(km.get(PhysKey::Us('k')), None);
        // Up keeps its other default.
        assert_eq!(km.get(PhysKey::Up), btn("up"));
    }

    #[test]
    fn commands_steal_from_buttons() {
        let km = keymap("[commands]\npause = \"x\"\n").unwrap();
        assert_eq!(
            km.get(PhysKey::Us('x')),
            Some(Action::Command(Command::Pause))
        );
        assert_eq!(km.get(PhysKey::Us('p')), None);
        assert_eq!(km.get(PhysKey::Us('k')), btn("a"));
    }

    #[test]
    fn unbind_and_list() {
        let km = keymap("[bind.nes]\nselect = []\nb = [\"z\", \"KeyN\"]\n").unwrap();
        assert_eq!(km.get(PhysKey::Us(' ')), None);
        assert_eq!(km.get(PhysKey::Us('n')), btn("b"));
    }

    #[test]
    fn active_pad_only() {
        // [bind.mini] is validated but doesn't affect an NES session.
        let km = keymap("[bind.mini]\nfire = \"m\"\n").unwrap();
        assert_eq!(km.get(PhysKey::Us('m')), None);
        let cfg = Config::parse("[bind.mini]\nfire = \"m\"\n").unwrap();
        let km = cfg.keymap(&InputSpec::new(mini()), &known()).unwrap();
        assert_eq!(
            km.get(PhysKey::Us('m')),
            mini().button("fire").map(Action::Button)
        );
    }

    #[test]
    fn errors() {
        let e = err("[bind.nes]\njump = \"x\"\n");
        assert!(
            e.contains("line 2: bind.nes.jump: unknown nes button (buttons: up, down"),
            "{e}"
        );
        let e = err("[bind.snes]\n");
        assert!(
            e.contains("line 1: [bind.snes]: unknown console (known: nes, mini)"),
            "{e}"
        );
        let e = err("\n[commands]\npasue = \"x\"\n");
        assert!(e.contains("line 3: commands.pasue: unknown command"), "{e}");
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
        // Checked in the inactive console's section too.
        let e = err("[bind.mini]\nfire = \"m\"\njump = \"m\"\n");
        assert!(
            e.contains("bind.mini.fire (line 2) and bind.mini.jump (line 3)"),
            "{e}"
        );
    }
}

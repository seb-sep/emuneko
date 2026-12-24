//! The user config (TOML): key bindings for emulator commands and each
//! console's pad, plus graphics settings. Read from `~/.emuneko/config.toml`
//! (or `--config PATH`); with no file, everything has its built-in default.
//!
//! ```toml
//! [commands]
//! pause = ["p", "f2"]
//!
//! [graphics]
//! renderer = "halfblock"   # auto | halfblock | kitty
//!
//! [sync]            # `emuneko sync`, off until endpoint and bucket are set
//! endpoint = "https://<account-id>.r2.cloudflarestorage.com"
//! bucket = "emuneko"
//!
//! [nes]             # console-specific settings (e.g. NES)
//! crop = true
//!
//! [nes.bind]        # pad bindings, one `[<console>.bind]` per console
//! a = ["x", "k"]      # a list of keys...
//! start = "enter"     # ...or a single key
//! select = []         # unbind
//! ```
//!
//! This module sits above `input/` and `graphics/`: it deserializes straight
//! into their types ([`Command`], each console's [`PadButton`] enum,
//! [`RendererMode`], [`TransmitMode`]) and neither of them knows it exists.
//! Unknown sections, keys and values are serde errors with line numbers.
//! It knows no consoles either: callers pass the list (`cores::consoles()`) as
//! [`Console`]s, built with [`Console::of`].
//!
//! - [`bindings`]: resolving the file into a [`Keymap`] for one console.
//! - [`doc`]: `config guide`, `config show` and the default file, generated
//!   from the doc comments of the types above.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Deserializer, de};
use serde::de::IgnoredAny;
use toml::Spanned;

use crate::graphics::{RendererMode, TransmitMode};
use crate::input::Command;
#[cfg(test)]
use crate::input::Keymap;
use emuneko_core::named::Named;
use emuneko_core::pad::PadButton;

mod bindings;
pub mod doc;

pub use bindings::Binding;
use bindings::{Entry, Keys};

/// The rules for bindings, for the guide and the default file.
pub const RULES: &str = "\
A value is one key or a list; [] unbinds. Setting something replaces its
defaults, and any key you assign is also dropped from the defaults you
didn't touch, so `a = \"w\"` works without rebinding Up. Otherwise every key
may be bound once across [commands] and the console's pad; a key bound
twice is an error.
";

/// `[graphics]`'s doc.
const GRAPHICS_DOC: &str = "\
Video output. The matching command-line flags override these.
";

/// `[nes]`'s doc.
const NES_DOC: &str = "\
NES-specific video settings.
";

/// `[snapshots]`'s doc.
const SNAPSHOTS_DOC: &str = "\
Automatic snapshots of library games, named <UTC time>-auto.ens. Only the
newest `keep` of them are kept; snapshots taken with the snapshot key are
never deleted.
";

/// `[sync]`'s doc.
const SYNC_DOC: &str = "\
Library sync with a bucket on Cloudflare R2 (or any S3-compatible store),
for `emuneko sync`. It's off until endpoint and bucket are set. The access
key itself never goes here: `credentials` says where it comes from (see
`emuneko sync --help`).
";

/// Console sections doc.
pub const CONSOLES_DOC: &str = "\
Console-specific settings and pad bindings (`[<console>]` and `[<console>.bind]`).
Only the running console's section is used, but all of them are checked.
";

/// Every top-level section with its doc, in file order.
pub const SECTIONS: &[(&str, &str)] = &[
    ("commands", Command::DOC),
    ("graphics", GRAPHICS_DOC),
    ("snapshots", SNAPSHOTS_DOC),
    ("sync", SYNC_DOC),
    ("nes", NES_DOC),
];

/// The doc of top-level section `name` (from [`SECTIONS`]).
pub fn section_doc(name: &str) -> &'static str {
    SECTIONS.iter().find(|s| s.0 == name).map_or("", |s| s.1)
}

/// A parsed config file. `[commands]` and `[graphics]` are typed already;
/// each `[bind.*]` section is parsed when it's asked for (see
/// [`Config::keymap`]), since only the console's [`PadButton`] type knows its
/// buttons.
#[derive(Default, Debug)]
pub struct Config {
    /// The file, re-read for each console's section (keeps line numbers).
    text: String,
    commands: Vec<Entry<Command>>,
    /// `[bind.<console>]` section names, each with its line.
    consoles: Vec<(String, usize)>,
    graphics: Graphics,
    nes: Nes,
    snapshots: Snapshots,
    sync: Sync,
}

/// `[nes]`: each value the file sets, with its line.
#[derive(Default, Debug, Clone, Copy)]
pub struct Nes {
    pub crop: Option<(bool, usize)>,
    pub ntsc: Option<(bool, usize)>,
}

impl Nes {
    /// Crop 8 lines of overscan from top and bottom (default: `true`).
    pub fn crop(&self) -> bool {
        self.crop.map_or(true, |v| v.0)
    }
    /// Use tetanes' NTSC composite filter instead of raw palette colors (default: `false`).
    pub fn ntsc(&self) -> bool {
        self.ntsc.is_some_and(|v| v.0)
    }
}

/// `[snapshots]`: each value the file sets, with its line.
#[derive(Default, Debug, Clone, Copy)]
pub struct Snapshots {
    pub on_quit: Option<(bool, usize)>,
    pub keep: Option<(u32, usize)>,
}

impl Snapshots {
    pub fn on_quit(&self) -> bool {
        self.on_quit.is_some_and(|v| v.0)
    }
    pub fn keep(&self) -> usize {
        self.keep.map_or(3, |v| v.0 as usize)
    }
}

/// `[graphics]`: each value the file sets, with its line.
#[derive(Default, Debug, Clone, Copy)]
pub struct Graphics {
    pub renderer: Option<(RendererMode, usize)>,
    pub kitty_transmit: Option<(TransmitMode, usize)>,
    pub integer_scale: Option<(bool, usize)>,
}

/// `[sync]`: each value the file sets, with its line.
#[derive(Default, Debug, Clone)]
pub struct Sync {
    pub endpoint: Option<(String, usize)>,
    pub bucket: Option<(String, usize)>,
    pub prefix: Option<(String, usize)>,
    pub region: Option<(String, usize)>,
    pub credentials: Option<(String, usize)>,
    pub credentials_command: Option<(String, usize)>,
    pub r2_token_id: Option<(String, usize)>,
    pub wrangler: Option<(String, usize)>,
}

/// Where `emuneko sync` gets its access key (`sync.credentials`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    /// `"file"`: ~/.emuneko/credentials.toml.
    File,
    /// `"command"`: what the command prints, AWS `credential_process` JSON.
    Command(String),
    /// `"wrangler"`: an hour's R2 key, from Cloudflare for wrangler's login.
    Wrangler {
        /// How to run wrangler (a shell command).
        wrangler: String,
        /// The Cloudflare account, from the endpoint.
        account: String,
        /// The access key ID of the R2 token the hour's key derives from.
        parent: String,
    },
}

/// The account in an R2 endpoint, `https://<account>[.<jurisdiction>].r2.cloudflarestorage.com`.
pub fn r2_account(endpoint: &str) -> Option<String> {
    let host = url::Url::parse(endpoint).ok()?.host_str()?.to_owned();
    let rest = host.strip_suffix(".r2.cloudflarestorage.com")?;
    let account = rest.split('.').next()?;
    (!account.is_empty()).then(|| account.to_owned())
}

/// The file as serde sees it, minus the pads.
#[derive(Default)]
struct Raw {
    commands: BTreeMap<Spanned<Command>, Keys>,
    graphics: RawGraphics,
    nes: RawNes,
    snapshots: RawSnapshots,
    sync: RawSync,
    /// Top-level console sections (`[nes]`, `[gba]`, ...), with their spans.
    consoles: Vec<Spanned<String>>,
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> de::Visitor<'de> for V {
            type Value = Raw;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a config table")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Raw, A::Error> {
                let mut raw = Raw::default();
                while let Some(key) = map.next_key::<Spanned<String>>()? {
                    match key.get_ref().as_str() {
                        "commands" => raw.commands = map.next_value()?,
                        "graphics" => raw.graphics = map.next_value()?,
                        "snapshots" => raw.snapshots = map.next_value()?,
                        "sync" => raw.sync = map.next_value()?,
                        "nes" => {
                            raw.consoles.push(key);
                            raw.nes = map.next_value()?;
                        }
                        _ => {
                            let _: RawBindOnly = map.next_value()?;
                            raw.consoles.push(key);
                        }
                    }
                }
                Ok(raw)
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawBindOnly {
    bind: Option<IgnoredAny>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawNes {
    crop: Option<Spanned<bool>>,
    ntsc: Option<Spanned<bool>>,
    bind: Option<IgnoredAny>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawSnapshots {
    on_quit: Option<Spanned<bool>>,
    keep: Option<Spanned<u32>>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawSync {
    endpoint: Option<Spanned<String>>,
    bucket: Option<Spanned<String>>,
    prefix: Option<Spanned<String>>,
    region: Option<Spanned<String>>,
    credentials: Option<Spanned<String>>,
    credentials_command: Option<Spanned<String>>,
    r2_token_id: Option<Spanned<String>>,
    wrangler: Option<Spanned<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawGraphics {
    renderer: Option<Spanned<RendererMode>>,
    kitty_transmit: Option<Spanned<TransmitMode>>,
    integer_scale: Option<Spanned<bool>>,
}

/// One `[graphics]` key: its name, its value type's docs and default, and
/// how to read it from a [`Graphics`].
pub struct Setting {
    pub key: &'static str,
    /// The value type's doc comment.
    pub doc: &'static str,
    /// Every value with its doc comment (empty for booleans).
    pub values: fn() -> Vec<(&'static str, &'static str)>,
    pub default: fn() -> &'static str,
    /// The file's value and its line, if set.
    pub get: fn(&Graphics) -> Option<(&'static str, usize)>,
    pub is_bool: bool,
}

impl Setting {
    const fn of<T: Named + Default>(
        key: &'static str,
        get: fn(&Graphics) -> Option<(&'static str, usize)>,
    ) -> Setting {
        fn values<T: Named>() -> Vec<(&'static str, &'static str)> {
            T::ALL.iter().map(|v| (v.name(), v.doc())).collect()
        }
        fn default<T: Named + Default>() -> &'static str {
            T::default().name()
        }
        Setting {
            key,
            doc: T::DOC,
            values: values::<T>,
            default: default::<T>,
            get,
            is_bool: false,
        }
    }

    const fn flag(
        key: &'static str,
        doc: &'static str,
        get: fn(&Graphics) -> Option<(&'static str, usize)>,
    ) -> Setting {
        fn empty() -> Vec<(&'static str, &'static str)> {
            Vec::new()
        }
        fn default_false() -> &'static str {
            "false"
        }
        Setting {
            key,
            doc,
            values: empty,
            default: default_false,
            get,
            is_bool: true,
        }
    }
}

fn named<T: Named>(v: Option<(T, usize)>) -> Option<(&'static str, usize)> {
    v.map(|(v, line)| (v.name(), line))
}

fn bool_str(v: Option<(bool, usize)>) -> Option<(&'static str, usize)> {
    v.map(|(v, line)| (if v { "true" } else { "false" }, line))
}

/// Every `[graphics]` key, in file order.
pub const GRAPHICS: &[Setting] = &[
    Setting::of::<RendererMode>("renderer", |g| named(g.renderer)),
    Setting::of::<TransmitMode>("kitty_transmit", |g| named(g.kitty_transmit)),
    Setting::flag(
        "integer_scale",
        "Only scale by whole-number factors when upscaling.",
        |g| bool_str(g.integer_scale),
    ),
];

/// One `[nes]` key, with its default as TOML.
pub struct NesKey {
    pub key: &'static str,
    pub doc: &'static str,
    pub default: &'static str,
    pub get: fn(&Nes) -> Option<(String, usize)>,
}

/// Every `[nes]` key, in file order.
pub const NES: &[NesKey] = &[
    NesKey {
        key: "crop",
        doc: "Crop 8 lines of overscan from the top and bottom (most TVs hid them).",
        default: "true",
        get: |n| toml_get(n.crop),
    },
    NesKey {
        key: "ntsc",
        doc: "Use tetanes' NTSC composite filter instead of raw palette colors (looks more like a CRT, changes pixels every frame).",
        default: "false",
        get: |n| toml_get(n.ntsc),
    },
];

/// One `[snapshots]` key, with its default as TOML.
pub struct SnapshotKey {
    pub key: &'static str,
    pub doc: &'static str,
    pub default: &'static str,
    /// The file's value as TOML, and its line, if set.
    pub get: fn(&Snapshots) -> Option<(String, usize)>,
}

fn toml_get<T: ToString>(v: Option<(T, usize)>) -> Option<(String, usize)> {
    v.map(|(v, l)| (v.to_string(), l))
}

/// Every `[snapshots]` key, in file order.
pub const SNAPSHOTS: &[SnapshotKey] = &[
    SnapshotKey {
        key: "on_quit",
        doc: "Take one when quitting the game, including by closing the terminal.",
        default: "false",
        get: |s| toml_get(s.on_quit),
    },
    SnapshotKey {
        key: "keep",
        doc: "How many automatic snapshots to keep per game, at least 1.",
        default: "3",
        get: |s| toml_get(s.keep),
    },
];

/// One `[sync]` key. Its values are free-form strings, so unlike
/// [`Setting`] it has an example instead of a list of values.
pub struct SyncKey {
    pub key: &'static str,
    pub doc: &'static str,
    /// `None`: no default; sync is off until it's set.
    pub default: Option<&'static str>,
    /// What a value looks like, for keys without a default.
    pub example: &'static str,
    /// What leaving a key without a default unset means.
    pub unset: &'static str,
    /// The file's value and its line, if set.
    pub get: fn(&Sync) -> Option<(&str, usize)>,
}

fn sync_get(v: &Option<(String, usize)>) -> Option<(&str, usize)> {
    v.as_ref().map(|(s, l)| (s.as_str(), *l))
}

/// Every `[sync]` key, in file order.
pub const SYNC: &[SyncKey] = &[
    SyncKey {
        key: "endpoint",
        doc: "\
The bucket's S3 API endpoint. For R2 it's
https://<account-id>.r2.cloudflarestorage.com, with the account ID from
the R2 overview page in the Cloudflare dashboard.",
        default: None,
        example: "https://<account-id>.r2.cloudflarestorage.com",
        unset: "unset, so sync is off",
        get: |s| sync_get(&s.endpoint),
    },
    SyncKey {
        key: "bucket",
        doc: "The bucket's name.",
        default: None,
        example: "emuneko",
        unset: "unset, so sync is off",
        get: |s| sync_get(&s.bucket),
    },
    SyncKey {
        key: "prefix",
        doc: "\
Where in the bucket the library goes: objects are named
<prefix>/roms/<console>/<game>/<file>. Empty puts roms/ at the top.",
        default: Some(""),
        example: "",
        unset: "",
        get: |s| sync_get(&s.prefix),
    },
    SyncKey {
        key: "region",
        doc: "\
The region requests are signed for. R2 takes \"auto\"; other stores want
their own, such as \"us-east-1\".",
        default: Some("auto"),
        example: "",
        unset: "",
        get: |s| sync_get(&s.region),
    },
    SyncKey {
        key: "credentials",
        doc: "\
Where the access key comes from. EMUNEKO_SYNC_ACCESS_KEY_ID and
EMUNEKO_SYNC_SECRET_ACCESS_KEY in the environment win over all of these.
  \"file\": ~/.emuneko/credentials.toml, with access_key_id and
    secret_access_key under [sync].
  \"command\": run credentials_command and read the key from what it
    prints, JSON as for the AWS CLI's credential_process. Short-lived keys
    (with an Expiration) are fetched again when they run out.
  \"wrangler\": for R2, with no key stored anywhere. emuneko asks wrangler
    for your Cloudflare login (`wrangler login` once) and trades it with
    Cloudflare for a key to just this bucket and prefix, good for an hour.
    It needs r2_token_id.",
        default: Some("file"),
        example: "",
        unset: "",
        get: |s| sync_get(&s.credentials),
    },
    SyncKey {
        key: "credentials_command",
        doc: "\
For credentials = \"command\": a shell command printing
{\"Version\": 1, \"AccessKeyId\": ..., \"SecretAccessKey\": ...} and optionally
\"SessionToken\" and \"Expiration\" (RFC 3339).",
        default: None,
        example: "aws configure export-credentials --profile r2 --format process",
        unset: "unset; only for credentials = \"command\"",
        get: |s| sync_get(&s.credentials_command),
    },
    SyncKey {
        key: "r2_token_id",
        doc: "\
For credentials = \"wrangler\": the Access Key ID of an R2 API token with
Object Read & Write on the bucket (R2 > Manage API tokens in the Cloudflare
dashboard). The hour's keys are cut from it. Only the ID is needed: the
token's secret can be thrown away.",
        default: None,
        example: "<access-key-id>",
        unset: "unset; only for credentials = \"wrangler\"",
        get: |s| sync_get(&s.r2_token_id),
    },
    SyncKey {
        key: "wrangler",
        doc: "\
For credentials = \"wrangler\": how to run wrangler, as a shell command
(\"npx wrangler\" works too).",
        default: Some("wrangler"),
        example: "",
        unset: "",
        get: |s| sync_get(&s.wrangler),
    },
];

// --------------------------------------------------------------------------
// Consoles
// --------------------------------------------------------------------------

/// A console the config knows about: its `[bind.<name>]` section is accepted
/// and checked even when another console is running.
pub struct Console {
    pub name: &'static str,
    /// The button enum's doc comment.
    pub doc: &'static str,
    /// Every button with its doc and default keys.
    pub buttons: fn() -> Vec<Knob>,
    /// This console's bindings ([`Config::bindings`]).
    pub bindings: fn(&Config) -> Result<Vec<Binding>>,
}

/// One bindable action, for the guide.
pub struct Knob {
    pub name: &'static str,
    pub doc: &'static str,
    pub defaults: &'static [&'static str],
}

impl Console {
    pub const fn of<B: PadButton>() -> Console {
        fn buttons<B: PadButton>() -> Vec<Knob> {
            B::ALL
                .iter()
                .map(|&b| Knob {
                    name: b.name(),
                    doc: b.doc(),
                    defaults: b.default_keys(),
                })
                .collect()
        }
        fn bindings<B: PadButton>(cfg: &Config) -> Result<Vec<Binding>> {
            cfg.bindings::<B>().map(|(_, b)| b)
        }
        Console {
            name: B::CONSOLE,
            doc: B::DOC,
            buttons: buttons::<B>,
            bindings: bindings::<B>,
        }
    }
}

/// Every command with its doc and default keys, for the guide.
pub fn commands() -> Vec<Knob> {
    Command::ALL
        .iter()
        .map(|&c| Knob {
            name: c.name(),
            doc: c.doc(),
            defaults: c.default_keys(),
        })
        .collect()
}

// --------------------------------------------------------------------------
// Loading
// --------------------------------------------------------------------------

/// `~/.emuneko/config.toml`.
pub fn default_path() -> Option<PathBuf> {
    Some(home_dir()?.join("config.toml"))
}

/// `~/.emuneko`: the config file and the game library (`roms/`).
pub fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".emuneko"))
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
            .consoles
            .into_iter()
            .map(|k| (k.get_ref().clone(), line(text, k.span().start)))
            .collect();
        consoles.sort_by_key(|c| c.1);
        let g = raw.graphics;
        let n = raw.nes;
        let sn = raw.snapshots;
        let s = raw.sync;
        Ok(Config {
            text: text.to_owned(),
            commands: bindings::entries(text, raw.commands),
            consoles,
            graphics: Graphics {
                renderer: g.renderer.map(|s| at(text, s)),
                kitty_transmit: g.kitty_transmit.map(|s| at(text, s)),
                integer_scale: g.integer_scale.map(|s| at(text, s)),
            },
            nes: Nes {
                crop: n.crop.map(|v| at(text, v)),
                ntsc: n.ntsc.map(|v| at(text, v)),
            },
            snapshots: Snapshots {
                on_quit: sn.on_quit.map(|v| at(text, v)),
                keep: sn.keep.map(|v| at(text, v)),
            },
            sync: Sync {
                endpoint: s.endpoint.map(|v| at(text, v)),
                bucket: s.bucket.map(|v| at(text, v)),
                prefix: s.prefix.map(|v| at(text, v)),
                region: s.region.map(|v| at(text, v)),
                credentials: s.credentials.map(|v| at(text, v)),
                credentials_command: s.credentials_command.map(|v| at(text, v)),
                r2_token_id: s.r2_token_id.map(|v| at(text, v)),
                wrangler: s.wrangler.map(|v| at(text, v)),
            },
        })
    }

    pub fn graphics(&self) -> &Graphics {
        &self.graphics
    }

    /// `[graphics] renderer`, if set.
    pub fn renderer(&self) -> Option<RendererMode> {
        self.graphics.renderer.map(|(v, _)| v)
    }

    /// `[graphics] integer_scale` (default: `false`).
    pub fn integer_scale(&self) -> bool {
        self.graphics.integer_scale.is_some_and(|(v, _)| v)
    }

    /// `[nes]`, as the file has it.
    pub fn nes(&self) -> &Nes {
        &self.nes
    }

    /// `[snapshots]`, as the file has it.
    pub fn snapshots(&self) -> &Snapshots {
        &self.snapshots
    }

    /// `[sync]`, as the file has it.
    pub fn sync(&self) -> &Sync {
        &self.sync
    }

    /// Where sync's access key comes from (`sync.credentials` and the keys
    /// it needs); an error if they don't fit together.
    pub fn sync_credentials(&self) -> Result<Credentials> {
        let s = &self.sync;
        let v = |o: &Option<(String, usize)>| o.as_ref().map(|(v, _)| v.clone());
        let line = |o: &Option<(String, usize)>| o.as_ref().map_or(0, |(_, l)| *l);
        let only = |key: &str, o: &Option<(String, usize)>, mode: &str| -> Result<()> {
            match o {
                Some((_, l)) => {
                    bail!("sync.{key} (line {l}) is only for credentials = {mode:?}")
                }
                None => Ok(()),
            }
        };
        let mode = v(&s.credentials).unwrap_or_else(|| "file".into());
        let at = line(&s.credentials);
        match mode.as_str() {
            "file" => {
                only("credentials_command", &s.credentials_command, "command")?;
                only("r2_token_id", &s.r2_token_id, "wrangler")?;
                only("wrangler", &s.wrangler, "wrangler")?;
                Ok(Credentials::File)
            }
            "command" => {
                only("r2_token_id", &s.r2_token_id, "wrangler")?;
                only("wrangler", &s.wrangler, "wrangler")?;
                match v(&s.credentials_command) {
                    Some(c) if !c.trim().is_empty() => Ok(Credentials::Command(c)),
                    _ => bail!(
                        "sync.credentials is \"command\" (line {at}) but sync.credentials_command \
                         isn't set"
                    ),
                }
            }
            "wrangler" => {
                only("credentials_command", &s.credentials_command, "command")?;
                let parent = match v(&s.r2_token_id) {
                    Some(t) if !t.trim().is_empty() => t.trim().to_owned(),
                    _ => bail!(
                        "sync.credentials is \"wrangler\" (line {at}) but sync.r2_token_id isn't \
                         set (the Access Key ID of an R2 API token for the bucket)"
                    ),
                };
                let account = match &s.endpoint {
                    Some((e, l)) => r2_account(e).with_context(|| {
                        format!(
                            "sync.credentials is \"wrangler\" (line {at}), which is only for R2, \
                             but sync.endpoint (line {l}) isn't an R2 endpoint \
                             (https://<account-id>.r2.cloudflarestorage.com)"
                        )
                    })?,
                    None => bail!("sync.credentials is \"wrangler\" but sync.endpoint isn't set"),
                };
                Ok(Credentials::Wrangler {
                    wrangler: v(&s.wrangler).unwrap_or_else(|| "wrangler".into()),
                    account,
                    parent,
                })
            }
            other => bail!(
                "sync.credentials (line {at}) must be \"file\", \"command\" or \"wrangler\", not \
                 {other:?}"
            ),
        }
    }

    /// `[graphics] kitty_transmit`, if set.
    pub fn kitty_transmit(&self) -> Option<TransmitMode> {
        self.graphics.kitty_transmit.map(|(v, _)| v)
    }

    /// Every problem besides parse errors (which [`parse`](Self::parse)
    /// reports): `[bind.*]` sections not in `consoles`, then each console's
    /// bindings.
    pub fn problems(&self, consoles: &[Console]) -> Vec<anyhow::Error> {
        let names: Vec<&str> = consoles.iter().map(|c| c.name).collect();
        let mut out = self.unknown_consoles(&names);
        if let Some((0, line)) = self.snapshots.keep {
            out.push(anyhow!("snapshots.keep (line {line}) must be at least 1"));
        }
        out.extend(self.sync_problems());
        for c in consoles {
            if let Err(e) = (c.bindings)(self) {
                out.push(e);
            }
        }
        out
    }

    /// The first of [`problems`](Self::problems), if any.
    pub fn check(&self, consoles: &[Console]) -> Result<()> {
        match self.problems(consoles).into_iter().next() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// `[sync]` values that can't work: an endpoint that isn't an http(s)
    /// URL, an empty bucket, or only one of the two.
    fn sync_problems(&self) -> Vec<anyhow::Error> {
        let s = &self.sync;
        let mut out = Vec::new();
        if let Some((e, line)) = &s.endpoint
            && !(e.starts_with("https://") || e.starts_with("http://"))
        {
            out.push(anyhow!(
                "sync.endpoint (line {line}) must be an http:// or https:// URL, not {e:?}"
            ));
        }
        if let Some((b, line)) = &s.bucket
            && (b.is_empty() || b.contains('/'))
        {
            out.push(anyhow!(
                "sync.bucket (line {line}) must be a bucket name, not {b:?}"
            ));
        }
        match (&s.endpoint, &s.bucket) {
            (Some((_, line)), None) => out.push(anyhow!(
                "sync.endpoint is set (line {line}) but sync.bucket isn't; sync needs both"
            )),
            (None, Some((_, line))) => out.push(anyhow!(
                "sync.bucket is set (line {line}) but sync.endpoint isn't; sync needs both"
            )),
            _ => {}
        }
        // How sync would authenticate only matters once it's on.
        if s.endpoint.is_some()
            && let Err(e) = self.sync_credentials()
        {
            out.push(e);
        }
        out
    }

    /// One error per `[<console>]` section not in `known`.
    fn unknown_consoles(&self, known: &[&str]) -> Vec<anyhow::Error> {
        let expected: Vec<String> = known.iter().map(|k| format!("`{k}`")).collect();
        self.consoles
            .iter()
            .filter(|(name, _)| !known.contains(&name.as_str()))
            .map(|(name, line)| {
                anyhow!(
                    "unknown console `{name}` in [{name}] (line {line}), expected one of {}",
                    expected.join(", ")
                )
            })
            .collect()
    }

    /// Defaults + this file for console `B`, with every key bound at most
    /// once across the commands and the pad. Only checks `B`'s section; see
    /// [`check`](Self::check) for every console's.
    #[cfg(test)]
    pub fn keymap<B: PadButton>(&self) -> Result<Keymap<B>> {
        self.bindings::<B>().map(|(km, _)| km)
    }
}

/// A value and its line.
fn at<T>(text: &str, s: Spanned<T>) -> (T, usize) {
    let l = line(text, s.span().start);
    (s.into_inner(), l)
}

/// 1-based line of byte offset `start`.
fn line(text: &str, start: usize) -> usize {
    text[..start].matches('\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::test_pad::Btn;

    const TOY: &[Console] = &[Console::of::<Btn>()];

    #[test]
    fn graphics() {
        let cfg = Config::parse("[graphics]\n\nrenderer = \"halfblock\"\n").unwrap();
        assert_eq!(cfg.renderer(), Some(RendererMode::Halfblock));
        assert_eq!(cfg.graphics().renderer, Some((RendererMode::Halfblock, 3)));
        assert_eq!(cfg.kitty_transmit(), None);
        let cfg = Config::parse("graphics.kitty_transmit = \"direct\"\n").unwrap();
        assert_eq!(cfg.kitty_transmit(), Some(TransmitMode::Direct));
        assert_eq!(Config::default().renderer(), None);

        let err = |t: &str| format!("{:#}", Config::parse(t).unwrap_err());
        let e = err("[graphics]\nrenderer = \"fancy\"\n");
        assert!(
            e.contains("line 2")
                && e.contains(
                    "unknown variant `fancy`, expected one of `auto`, `halfblock`, `kitty`"
                ),
            "{e}"
        );
        let e = err("[graphics]\nrenderer = \"kitty\"\nscale = 2\n");
        assert!(
            e.contains("line 3") && e.contains("unknown field `scale`"),
            "{e}"
        );
        let e = err("[graphics]\nkitty_transmit = 1\n");
        assert!(e.contains("line 2") && e.contains("wanted string"), "{e}");
    }

    #[test]
    fn problems_lists_every_error() {
        let cfg = Config::parse("[zap.bind]\n[toy.bind]\na = \"q\"\nb = \"q\"\n[zip.bind]\n")
            .unwrap();
        let p: Vec<String> = cfg.problems(TOY).iter().map(|e| e.to_string()).collect();
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(p[0].contains("`zap`") && p[0].contains("line 1"), "{p:?}");
        assert!(p[1].contains("`zip`") && p[1].contains("line 5"), "{p:?}");
        assert!(
            p[2].contains("toy.bind.a (line 3) and toy.bind.b (line 4)"),
            "{p:?}"
        );
        assert!(cfg.check(TOY).is_err());
        Config::default().check(TOY).unwrap();
    }

    #[test]
    fn sync_settings() {
        let cfg = Config::parse(
            "[sync]\nendpoint = \"https://a.r2.cloudflarestorage.com\"\nbucket = \"emu\"\n",
        )
        .unwrap();
        assert_eq!(cfg.sync().bucket, Some(("emu".into(), 3)));
        assert!(cfg.problems(TOY).is_empty());
        let problems = |t: &str| -> Vec<String> {
            let cfg = Config::parse(t).unwrap();
            cfg.problems(TOY).iter().map(|e| e.to_string()).collect()
        };
        let p = problems("[sync]\nendpoint = \"a.r2.cloudflarestorage.com\"\nbucket = \"a/b\"\n");
        assert!(
            p[0].contains("http:// or https://") && p[0].contains("line 2"),
            "{p:?}"
        );
        assert!(p[1].contains("sync.bucket (line 3)"), "{p:?}");
        let p = problems("[sync]\nbucket = \"emu\"\n");
        assert!(p[0].contains("sync.endpoint isn't"), "{p:?}");
        let e = format!(
            "{:#}",
            Config::parse("[sync]\nsecret = \"x\"\n").unwrap_err()
        );
        assert!(e.contains("unknown field `secret`"), "{e}");
    }

    #[test]
    fn sync_credentials() {
        const R2: &str =
            "[sync]\nendpoint = \"https://acct.r2.cloudflarestorage.com\"\nbucket = \"emu\"\n";
        let creds = |extra: &str| {
            Config::parse(&format!("{R2}{extra}"))
                .unwrap()
                .sync_credentials()
        };
        assert_eq!(creds("").unwrap(), Credentials::File);
        assert_eq!(
            creds("credentials = \"command\"\ncredentials_command = \"op read x\"\n").unwrap(),
            Credentials::Command("op read x".into())
        );
        assert_eq!(
            creds("credentials = \"wrangler\"\nr2_token_id = \"tok\"\n").unwrap(),
            Credentials::Wrangler {
                wrangler: "wrangler".into(),
                account: "acct".into(),
                parent: "tok".into()
            }
        );
        let err = |extra: &str| format!("{:#}", creds(extra).unwrap_err());
        assert!(err("credentials = \"command\"\n").contains("credentials_command isn't set"));
        assert!(err("credentials = \"wrangler\"\n").contains("r2_token_id isn't set"));
        assert!(err("credentials = \"keychain\"\n").contains("must be \"file\""));
        assert!(err("r2_token_id = \"tok\"\n").contains("only for credentials = \"wrangler\""));
        assert!(
            err("credentials = \"wrangler\"\ncredentials_command = \"x\"\nr2_token_id = \"t\"\n")
                .contains("only for credentials = \"command\"")
        );
        // wrangler needs an R2 endpoint, for the account in it.
        let cfg = Config::parse(
            "[sync]\nendpoint = \"http://127.0.0.1:8014\"\nbucket = \"b\"\ncredentials = \"wrangler\"\n\
             r2_token_id = \"t\"\n",
        )
        .unwrap();
        let p = cfg.problems(TOY);
        assert!(p[0].to_string().contains("isn't an R2 endpoint"), "{p:?}");
        assert_eq!(
            r2_account("https://abc.eu.r2.cloudflarestorage.com"),
            Some("abc".into())
        );
        assert_eq!(r2_account("https://s3.amazonaws.com"), None);
        // Sync off: credentials aren't checked.
        assert!(
            Config::parse("[sync]\ncredentials = \"wrangler\"\n")
                .unwrap()
                .problems(TOY)
                .is_empty()
        );
    }

    #[test]
    fn check_consoles() {
        let cfg = Config::parse("[commands]\n\n[toy.bind]\n[zap.bind]\n").unwrap();
        assert!(cfg.unknown_consoles(&["zap", "toy"]).is_empty());
        let e = cfg.unknown_consoles(&["toy", "zip"]);
        assert_eq!(
            e[0].to_string(),
            "unknown console `zap` in [zap] (line 4), expected one of `toy`, `zip`"
        );
    }

    /// The field names serde's derive gives `T`, read back by asking it to
    /// deserialize from a deserializer that only records them.
    fn serde_fields<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
        use serde::de::{Error as _, Visitor, value::Error};
        struct Fields<'a>(&'a mut &'static [&'static str]);
        impl<'de> serde::Deserializer<'de> for Fields<'_> {
            type Error = Error;
            fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
                Err(Error::custom("not a struct"))
            }
            fn deserialize_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                fields: &'static [&'static str],
                _: V,
            ) -> Result<V::Value, Error> {
                *self.0 = fields;
                Err(Error::custom("recorded"))
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
                bytes byte_buf option unit unit_struct newtype_struct seq tuple
                tuple_struct map enum identifier ignored_any
            }
        }
        let mut fields: &'static [&'static str] = &[];
        let _ = T::deserialize(Fields(&mut fields));
        fields
    }

    #[test]
    fn every_section_and_setting_is_documented() {
        for (name, doc) in SECTIONS {
            assert!(!doc.trim().is_empty(), "[{name}]");
        }

        let keys: Vec<&str> = GRAPHICS.iter().map(|s| s.key).collect();
        assert_eq!(serde_fields::<RawGraphics>(), keys);
        let keys: Vec<&str> = SYNC.iter().map(|s| s.key).collect();
        assert_eq!(serde_fields::<RawSync>(), keys);
        for k in SYNC {
            assert!(!k.doc.trim().is_empty(), "sync.{}", k.key);
            assert!(
                k.default.is_some() || !k.example.is_empty(),
                "sync.{}",
                k.key
            );
            let cfg = Config::parse(&format!("[sync]\n{} = \"x\"\n", k.key)).unwrap();
            assert_eq!((k.get)(cfg.sync()), Some(("x", 2)));
        }
        let mut nes_keys: Vec<&str> = NES.iter().map(|k| k.key).collect();
        nes_keys.push("bind");
        assert_eq!(serde_fields::<RawNes>(), nes_keys);
        for k in NES {
            assert!(!k.doc.trim().is_empty(), "nes.{}", k.key);
            for v in ["true", "false"] {
                let cfg = Config::parse(&format!("[nes]\n{} = {v}\n", k.key)).unwrap();
                assert_eq!((k.get)(cfg.nes()), Some((v.to_owned(), 2)));
            }
        }
        for s in GRAPHICS {
            assert!(!s.doc.trim().is_empty(), "graphics.{}", s.key);
            if s.is_bool {
                for v in ["true", "false"] {
                    let cfg = Config::parse(&format!("[graphics]\n{} = {v}\n", s.key)).unwrap();
                    assert_eq!((s.get)(cfg.graphics()), Some((v, 2)));
                }
            } else {
                let values = (s.values)();
                assert!(values.iter().any(|v| v.0 == (s.default)()), "{}", s.key);
                for (v, doc) in values {
                    assert!(!doc.trim().is_empty(), "graphics.{} = {v:?}", s.key);
                    // Each value parses under its key and reads back as itself.
                    let cfg = Config::parse(&format!("[graphics]\n{} = \"{v}\"\n", s.key)).unwrap();
                    assert_eq!((s.get)(cfg.graphics()), Some((v, 2)));
                }
            }
        }
        for c in commands() {
            assert!(!c.doc.trim().is_empty(), "commands.{}", c.name);
        }
    }
}

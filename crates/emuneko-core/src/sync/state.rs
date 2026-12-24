//! The base: every file as it was after the last sync, and its JSON form.
//!
//! ```json
//! {
//!   "version": 1,
//!   "remote": "https://<account>.r2.cloudflarestorage.com/emuneko/roms",
//!   "roms": {
//!     "gba": {
//!       "Legend of Zelda - The Minish Cap": {
//!         "minish_cap.gba": { "md5": "3f2a…", "size": 16777216 },
//!         "minish_cap.sav": { "md5": "9e10…", "size": 65536 }
//!       }
//!     }
//!   }
//! }
//! ```
//!
//! Nested by console, then game; inside a game, files are keyed by their
//! path in the game's folder (`checkpoints/1.sav` for a subfolder). `etag`
//! is only there when it isn't the MD5 (a multipart upload).

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{Md5, TOMBSTONE, bare_etag, tombstone_md5};

/// The JSON format's version.
const VERSION: u32 = 1;

/// One file as of the last sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub md5: Md5,
    pub size: u64,
    /// The object's ETag, when it isn't `md5`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

impl Entry {
    pub fn new(md5: Md5, size: u64, etag: &str) -> Entry {
        let etag = bare_etag(etag);
        Entry {
            md5,
            size,
            etag: (Md5::from_etag(etag) != Some(md5)).then(|| etag.to_owned()),
        }
    }

    /// A base entry recording a synced deletion tombstone.
    pub fn tombstone(etag: &str) -> Entry {
        Entry::new(tombstone_md5(), TOMBSTONE.len() as u64, etag)
    }

    /// Whether this entry records a deletion tombstone.
    pub fn is_tombstone(&self) -> bool {
        self.size == TOMBSTONE.len() as u64 && self.md5 == tombstone_md5()
    }

    /// The ETag the object had (bare).
    pub fn version(&self) -> String {
        self.etag.clone().unwrap_or_else(|| self.md5.hex())
    }
}

/// Every file as of the last sync, by path relative to `roms/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Base {
    files: BTreeMap<String, Entry>,
}

/// The file format.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub version: u32,
    /// [`Remote::location`](super::Remote::location) of the bucket this is
    /// the base for.
    pub remote: String,
    /// Console → game → path in the game's folder → entry.
    pub roms: BTreeMap<String, BTreeMap<String, BTreeMap<String, Entry>>>,
}

/// What [`Base::load`] found.
#[derive(Debug)]
pub struct Loaded {
    pub base: Base,
    /// Set when the file was for another remote, and so was ignored.
    pub other_remote: Option<String>,
}

impl Base {
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.files.get(path)
    }

    pub fn insert(&mut self, path: &str, entry: Entry) {
        self.files.insert(path.to_owned(), entry);
    }

    pub fn remove(&mut self, path: &str) {
        self.files.remove(path);
    }

    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.files.keys()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The base for `location` from a state file's text (`None`: no file
    /// yet). A file made for another remote says nothing about this one,
    /// so it's set aside and the base starts empty.
    pub fn load(json: Option<&str>, location: &str) -> Result<Loaded> {
        let Some(json) = json else {
            return Ok(Loaded {
                base: Base::default(),
                other_remote: None,
            });
        };
        // Check the version before the rest, which a later one may change.
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let v: Version = serde_json::from_str(json).context("not a sync state file")?;
        if v.version != VERSION {
            bail!(
                "it's version {}, and this emuneko only reads version {VERSION}",
                v.version
            );
        }
        let state: State = serde_json::from_str(json)?;
        if state.remote != location {
            return Ok(Loaded {
                base: Base::default(),
                other_remote: Some(state.remote),
            });
        }
        let mut base = Base::default();
        for (console, games) in state.roms {
            for (game, files) in games {
                for (file, entry) in files {
                    base.insert(&format!("{console}/{game}/{file}"), entry);
                }
            }
        }
        Ok(Loaded {
            base,
            other_remote: None,
        })
    }

    /// The state file for `location`, pretty-printed.
    pub fn to_json(&self, location: &str) -> String {
        let mut roms: BTreeMap<String, BTreeMap<String, BTreeMap<String, Entry>>> = BTreeMap::new();
        for (path, entry) in &self.files {
            let mut parts = path.splitn(3, '/');
            let (Some(console), Some(game), Some(file)) =
                (parts.next(), parts.next(), parts.next())
            else {
                // Only syncing paths get in, and they all have three parts.
                continue;
            };
            roms.entry(console.into())
                .or_default()
                .entry(game.into())
                .or_default()
                .insert(file.into(), entry.clone());
        }
        let state = State {
            version: VERSION,
            remote: location.into(),
            roms,
        };
        let mut s = serde_json::to_string_pretty(&state).expect("plain data");
        s.push('\n');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_nested_by_console_and_game() {
        let mut b = Base::default();
        let a = Md5::of(b"a");
        b.insert(
            "gba/Zelda/zelda.sav",
            Entry::new(a, 1, &format!("\"{}\"", a.hex())),
        );
        b.insert("gba/Zelda/checkpoints/1.sav", Entry::new(a, 1, "x-3"));
        b.insert("nes/Nova/nova.nes", Entry::new(a, 1, &a.hex()));
        let json = b.to_json("mem://r");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["roms"]["gba"]["Zelda"]["zelda.sav"]["md5"], a.hex());
        // The ETag is only kept when it isn't the MD5.
        assert!(v["roms"]["gba"]["Zelda"]["zelda.sav"].get("etag").is_none());
        assert_eq!(
            v["roms"]["gba"]["Zelda"]["checkpoints/1.sav"]["etag"],
            "x-3"
        );
        let back = Base::load(Some(&json), "mem://r").unwrap();
        assert_eq!(back.base, b);
        assert!(back.other_remote.is_none());
    }

    #[test]
    fn another_remotes_base_is_set_aside() {
        let mut b = Base::default();
        b.insert("gba/Zelda/zelda.sav", Entry::new(Md5::of(b"a"), 1, "e"));
        let loaded = Base::load(Some(&b.to_json("mem://old")), "mem://new").unwrap();
        assert!(loaded.base.is_empty());
        assert_eq!(loaded.other_remote.as_deref(), Some("mem://old"));
        assert!(Base::load(None, "mem://new").unwrap().base.is_empty());
    }

    #[test]
    fn rejects_other_versions_and_bad_hashes() {
        let e = Base::load(Some(r#"{"version": 2, "remote": "x"}"#), "x").unwrap_err();
        assert!(e.to_string().contains("version 2"), "{e}");
        let bad = r#"{"version": 1, "remote": "x", "roms": {"gba": {"Z": {"z.sav": {"md5": "nope", "size": 1}}}}}"#;
        let e = format!("{:#}", Base::load(Some(bad), "x").unwrap_err());
        assert!(e.contains("not an MD5"), "{e}");
        assert!(Base::load(Some("[]"), "x").is_err());
    }
}

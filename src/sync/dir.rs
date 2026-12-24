//! [`Dir`]: the library folder as sync's [`Files`].

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

use emuneko_core::saves::file::write_atomic;
use emuneko_core::sync::{Files, Local, Md5};
use serde::{Deserialize, Serialize};

/// `~/.emuneko/roms`, or another folder (tests).
pub struct Dir {
    root: PathBuf,
    cache: Option<Cache>,
}

/// What a file was when it was last hashed.
#[derive(Clone, Serialize, Deserialize)]
struct Seen {
    size: u64,
    /// Modified time, as nanoseconds since the epoch.
    mtime: u128,
    md5: Md5,
}

/// MD5s remembered by size and modified time, so a sync doesn't read
/// gigabytes of unchanged discs again. A file modified within the last
/// [`SETTLED`] isn't remembered: a write in the same clock tick as the hash
/// could leave the same time on different contents.
struct Cache {
    file: PathBuf,
    seen: Mutex<(HashMap<String, Seen>, bool)>,
}

const SETTLED: Duration = Duration::from_secs(5);

impl Dir {
    #[cfg(test)]
    pub fn new(root: impl Into<PathBuf>) -> Dir {
        Dir {
            root: root.into(),
            cache: None,
        }
    }

    /// Like [`Dir::new`], remembering MD5s in `file` (JSON; a missing or
    /// unreadable one is an empty cache).
    pub fn with_cache(root: impl Into<PathBuf>, file: PathBuf) -> Dir {
        let seen = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Dir {
            root: root.into(),
            cache: Some(Cache {
                file,
                seen: Mutex::new((seen, false)),
            }),
        }
    }

    /// The file for a `/`-separated relative path. Sync only passes paths
    /// it checked (`sync::syncs`: no `..`, nothing hidden), so this stays
    /// inside the folder.
    pub fn path(&self, rel: &str) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(rel.split('/'));
        p
    }
}

impl Files for Dir {
    fn list(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        walk(&self.root, "", &mut out)?;
        Ok(out)
    }

    fn read(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        let p = self.path(rel);
        match fs::read(&p) {
            Ok(d) => Ok(Some(d)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
        }
    }

    fn write(&self, rel: &str, data: &[u8]) -> Result<()> {
        let p = self.path(rel);
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        write_atomic(&p, data).with_context(|| format!("writing {}", p.display()))
    }

    fn delete(&self, rel: &str) -> Result<()> {
        let p = self.path(rel);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("deleting {}", p.display())),
        }
        // Clean up empty subfolders (e.g. an emptied `snapshots/`), stopping at `self.root`.
        let mut dir = p.parent();
        while let Some(d) = dir
            && d != self.root
        {
            if fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
        Ok(())
    }

    fn stat(&self, rel: &str) -> Result<Option<Local>> {
        let p = self.path(rel);
        let file = match fs::File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        let meta = file
            .metadata()
            .with_context(|| format!("reading {}", p.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        let settled = mtime.is_some_and(|m| {
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .is_ok_and(|now| now.saturating_sub(m) > SETTLED)
        });
        let key = mtime.map(|m| m.as_nanos());
        if let (Some(c), Some(key)) = (&self.cache, key) {
            let g = c.seen.lock().unwrap();
            if let Some(s) = g.0.get(rel)
                && s.size == meta.len()
                && s.mtime == key
            {
                return Ok(Some(Local {
                    md5: s.md5,
                    size: s.size,
                }));
            }
        }
        let (md5, size) =
            Md5::of_reader(file).with_context(|| format!("reading {}", p.display()))?;
        if let (Some(c), Some(key), true) = (&self.cache, key, settled) {
            let mut g = c.seen.lock().unwrap();
            g.0.insert(
                rel.to_owned(),
                Seen {
                    size,
                    mtime: key,
                    md5,
                },
            );
            g.1 = true;
        }
        Ok(Some(Local { md5, size }))
    }

    fn scanned(&self) {
        let Some(c) = &self.cache else { return };
        let mut g = c.seen.lock().unwrap();
        if !g.1 {
            return;
        }
        g.1 = false;
        // Only a cache: failing to save it just means hashing again.
        if let Ok(json) = serde_json::to_vec(&g.0) {
            let _ = write_atomic(&c.file, &json);
        }
    }
}

/// Every file under `dir`, as paths relative to the root (`rel` is
/// `dir`'s). Hidden folders are skipped, since nothing in them syncs. No
/// library yet means no files.
fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound && rel.is_empty() => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let entry = entry.with_context(|| format!("reading {}", dir.display()))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            // Not UTF-8: can't be an object key.
            continue;
        };
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        // Follows symlinks, like the rest of the library code.
        let path = entry.path();
        if path.is_dir() {
            if !name.starts_with('.') {
                walk(&path, &child, out)?;
            }
        } else if path.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_reads_and_writes_relative_paths() {
        let root = std::env::temp_dir().join(format!("emuneko-sync-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let d = Dir::new(&root);
        assert!(d.list().unwrap().is_empty(), "no library yet");
        d.write("gba/Zelda/zelda.sav", b"save").unwrap();
        d.write("gba/Zelda/checkpoints/1.sav", b"one").unwrap();
        fs::create_dir_all(root.join("gba/.trash")).unwrap();
        fs::write(root.join("gba/.trash/x"), b"x").unwrap();
        let mut l = d.list().unwrap();
        l.sort();
        assert_eq!(l, ["gba/Zelda/checkpoints/1.sav", "gba/Zelda/zelda.sav"]);
        assert_eq!(
            d.read("gba/Zelda/zelda.sav").unwrap().as_deref(),
            Some(&b"save"[..])
        );
        assert_eq!(d.read("gba/Zelda/none.sav").unwrap(), None);
        // No temp file left behind.
        assert!(!root.join("gba/Zelda/zelda.sav.tmp").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stat_streams_and_remembers_settled_files() {
        let root = std::env::temp_dir().join(format!("emuneko-sync-stat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache = root.join("cache.json");
        let old = SystemTime::now() - Duration::from_secs(3600);
        let set_old = |rel: &str| {
            let f = fs::File::options()
                .write(true)
                .open(root.join("lib").join(rel))
                .unwrap();
            f.set_modified(old).unwrap();
        };
        let d = Dir::with_cache(root.join("lib"), cache.clone());
        assert!(d.stat("ps1/g/rom.cue").unwrap().is_none());
        // Bigger than one read, so it is hashed in pieces.
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        d.write("ps1/g/disc.bin", &big).unwrap();
        d.write("ps1/g/new.bin", b"fresh").unwrap();
        set_old("ps1/g/disc.bin");
        let a = d.stat("ps1/g/disc.bin").unwrap().unwrap();
        assert_eq!((a.md5, a.size), (Md5::of(&big), big.len() as u64));
        d.stat("ps1/g/new.bin").unwrap();
        d.scanned();

        // Same size and time: the remembered MD5 is used, without reading.
        let mut other = big.clone();
        other[0] ^= 1;
        d.write("ps1/g/disc.bin", &other).unwrap();
        set_old("ps1/g/disc.bin");
        let d = Dir::with_cache(root.join("lib"), cache.clone());
        assert_eq!(d.stat("ps1/g/disc.bin").unwrap().unwrap().md5, a.md5);
        // A different size is hashed again; so is a file changed just now.
        other.push(0);
        d.write("ps1/g/disc.bin", &other).unwrap();
        set_old("ps1/g/disc.bin");
        assert_eq!(
            d.stat("ps1/g/disc.bin").unwrap().unwrap().md5,
            Md5::of(&other)
        );
        d.write("ps1/g/new.bin", b"fresh!").unwrap();
        assert_eq!(
            d.stat("ps1/g/new.bin").unwrap().unwrap().md5,
            Md5::of(b"fresh!")
        );
        // An unreadable cache is just an empty one.
        fs::write(&cache, b"not json").unwrap();
        let d = Dir::with_cache(root.join("lib"), cache);
        assert_eq!(d.stat("ps1/g/new.bin").unwrap().unwrap().size, 6);
        fs::remove_dir_all(&root).unwrap();
    }
}

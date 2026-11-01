//! [`Dir`]: the library folder as sync's [`Files`].

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use emuneko_core::saves::file::write_atomic;
use emuneko_core::sync::Files;

/// `~/.emuneko/roms`, or another folder (tests).
pub struct Dir {
    root: PathBuf,
}

impl Dir {
    pub fn new(root: impl Into<PathBuf>) -> Dir {
        Dir { root: root.into() }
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
}

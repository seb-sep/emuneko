//! [`FileStore`]: a battery save in a file, replaced atomically.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::SaveStore;

#[cfg(test)]
thread_local! {
    /// Fail the next store after the temp file is written, before the
    /// rename (atomicity tests).
    pub static FAIL_BEFORE_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A save file at `path`. Nothing is created until the first store; a store
/// writes `<path>.tmp`, fsyncs it, renames it over `path` and fsyncs the
/// directory, so a crash leaves the old or the new save, never a mix.
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(path: impl Into<PathBuf>) -> FileStore {
        FileStore { path: path.into() }
    }
}

impl SaveStore for FileStore {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(d) => Ok(Some(d)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn store(&self, data: &[u8]) -> io::Result<()> {
        write_atomic(&self.path, data)
    }

    fn name(&self) -> String {
        self.path.display().to_string()
    }
}

/// `<path>.tmp` with exactly `data`, fsynced, then renamed over `path`,
/// then the directory fsynced so the rename itself is durable.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        {
            // Closed before the rename.
            let mut f = fs::File::create(&tmp)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
        #[cfg(test)]
        if FAIL_BEFORE_RENAME.with(|f| f.replace(false)) {
            return Err(io::Error::other("injected failure before rename"));
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    // Best effort: the data is already safely in place under its name.
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saves::Battery;

    fn tmpdir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("emuneko-filestore-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_file_is_no_save_and_isnt_created() {
        let d = tmpdir("missing");
        let p = d.join("g.sav");
        let b = Battery::open(FileStore::new(&p)).unwrap();
        assert!(!b.exists());
        drop(b);
        assert!(!p.exists());
    }

    #[test]
    fn store_replaces_atomically() {
        let d = tmpdir("atomic");
        let p = d.join("g.sav");
        fs::write(&p, [1, 2, 3]).unwrap();
        let b = Battery::open(FileStore::new(&p)).unwrap();
        assert_eq!(b.stored(), Some(vec![1, 2, 3]));
        FAIL_BEFORE_RENAME.with(|f| f.set(true));
        assert!(!b.persist(&[9; 8]));
        assert_eq!(fs::read(&p).unwrap(), [1, 2, 3], "old save intact");
        assert!(!d.join("g.sav.tmp").exists());
        assert!(b.persist(&[9; 8]));
        assert_eq!(fs::read(&p).unwrap(), [9; 8]);
        assert!(!d.join("g.sav.tmp").exists());
    }

    #[test]
    fn unreadable_file_is_an_error() {
        let d = tmpdir("dir");
        // A directory where the save should be.
        let e = Battery::open(FileStore::new(&d)).err().unwrap();
        assert!(format!("{e:#}").contains("reading save file"), "{e:#}");
    }
}

//! Battery saves: the cartridge memory a game writes to keep its progress
//! (GBA SRAM/Flash/EEPROM, NES battery-backed PRG-RAM), not emulator
//! snapshots.
//!
//! The split: a core decides *when* its save memory is consistent (mGBA
//! says so itself; for emulators that don't, [`Settle`] waits until the
//! memory stops changing) and hands the bytes to its [`Battery`]. The
//! battery decides *whether* to write (only when the bytes differ from what's
//! stored) and records the outcome. A [`SaveStore`] decides *where and how*
//! (a file with atomic writes, see [`FileStore`]). Cores never see paths,
//! and nothing here knows which console is running.

use std::cell::{Cell, RefCell};
use std::io;

use anyhow::{Context, Result};

pub mod file;

pub use file::FileStore;

/// Where a battery save is kept.
pub trait SaveStore {
    /// The stored save, or `None` if there isn't one yet.
    fn load(&self) -> io::Result<Option<Vec<u8>>>;
    /// Replace the stored save with exactly `data`. Either the old or the
    /// new contents must survive a crash, never a mix.
    fn store(&self, data: &[u8]) -> io::Result<()>;
    /// For messages, e.g. the file's path.
    fn name(&self) -> String;
    /// Whether stored saves outlive the process.
    fn is_kept(&self) -> bool {
        true
    }
}

/// No store: the game starts without a save, and what it saves lasts only
/// until emuneko exits. For playing a ROM detached from the library.
pub struct Detached;

impl SaveStore for Detached {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn store(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn name(&self) -> String {
        "nowhere (detached)".into()
    }
    fn is_kept(&self) -> bool {
        false
    }
}

/// One game's battery save: the store, what's in it, and how writing it
/// went. Methods take `&self` so a core can share it (e.g. with C callbacks
/// through an `Rc`).
pub struct Battery {
    store: Box<dyn SaveStore>,
    /// What's in the store (`None`: nothing stored yet).
    stored: RefCell<Option<Vec<u8>>>,
    writes: Cell<u64>,
    error: RefCell<Option<String>>,
}

impl Battery {
    /// Open `store` and read what's in it.
    pub fn open(store: impl SaveStore + 'static) -> Result<Battery> {
        let stored = store
            .load()
            .with_context(|| format!("reading save file {}", store.name()))?;
        Ok(Battery {
            store: Box::new(store),
            stored: RefCell::new(stored),
            writes: Cell::new(0),
            error: RefCell::new(None),
        })
    }

    /// The stored save, as loaded or last written.
    pub fn stored(&self) -> Option<Vec<u8>> {
        self.stored.borrow().clone()
    }

    /// Whether anything is stored yet.
    pub fn exists(&self) -> bool {
        self.stored.borrow().is_some()
    }

    /// Store `data` if it differs from what's stored. `false` if writing
    /// failed (the error is kept, see [`Battery::error`]).
    pub fn persist(&self, data: &[u8]) -> bool {
        if self.stored.borrow().as_deref() == Some(data) {
            return true;
        }
        match self.store.store(data) {
            Ok(()) => {
                *self.stored.borrow_mut() = Some(data.to_vec());
                self.writes.set(self.writes.get() + 1);
                *self.error.borrow_mut() = None;
                true
            }
            Err(e) => {
                self.fail(format!("writing {}: {e}", self.store.name()));
                false
            }
        }
    }

    /// Record a failure that isn't a store error (e.g. a core-side problem
    /// that means the save can't be trusted to reach the store).
    pub fn fail(&self, msg: String) {
        if std::env::var_os("EMUNEKO_SAVE_LOG").is_some() {
            eprintln!("[save] {msg}");
        }
        *self.error.borrow_mut() = Some(msg);
    }

    /// Whether saves outlive the process (see [`SaveStore::is_kept`]).
    pub fn kept(&self) -> bool {
        self.store.is_kept()
    }

    /// The last failure, cleared by the next successful write.
    pub fn error(&self) -> Option<String> {
        self.error.borrow().clone()
    }

    /// Successful writes so far.
    #[cfg(test)]
    pub fn writes(&self) -> u64 {
        self.writes.get()
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        if let Some(e) = self.error.get_mut() {
            eprintln!("emuneko: save not written: {e}");
        }
    }
}

/// What the frontend shows about a game's battery save.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveInfo {
    /// What the save is, e.g. "flash 128K (from ROM ID)".
    pub kind: String,
    /// The last write failed.
    pub failed: bool,
    /// `false`: saves are dropped on exit ([`Detached`]).
    pub kept: bool,
}

impl SaveInfo {
    pub fn of(kind: String, battery: &Battery) -> SaveInfo {
        SaveInfo {
            kind,
            failed: battery.error().is_some(),
            kept: battery.kept(),
        }
    }
}

/// Frames the save memory must stay unchanged before [`Settle`] reports it
/// consistent (mGBA uses the same 15 frames, about ¼ s).
pub const SETTLE_FRAMES: u32 = 15;

/// For cores whose emulator doesn't say when a save is complete: feed it
/// the save memory every frame, and persist when it says so. A game writes
/// its save over several frames; this waits until the writes stop so a
/// half-written save is never stored.
pub struct Settle {
    last: Vec<u8>,
    /// Frames since the last change, while a change is pending.
    quiet: Option<u32>,
}

impl Settle {
    /// Start from the save memory as loaded.
    pub fn new(data: &[u8]) -> Settle {
        Settle {
            last: data.to_vec(),
            quiet: None,
        }
    }

    /// `true` once, when `data` has been unchanged for [`SETTLE_FRAMES`]
    /// frames after changing.
    pub fn tick(&mut self, data: &[u8]) -> bool {
        if data != self.last.as_slice() {
            self.last.clear();
            self.last.extend_from_slice(data);
            self.quiet = Some(0);
            return false;
        }
        match &mut self.quiet {
            Some(n) => {
                *n += 1;
                let done = *n >= SETTLE_FRAMES;
                if done {
                    self.quiet = None;
                }
                done
            }
            None => false,
        }
    }
}

/// A store in memory, for tests: clones share the same contents.
#[cfg(test)]
#[derive(Clone, Default)]
pub struct MemStore {
    pub data: std::rc::Rc<RefCell<Option<Vec<u8>>>>,
    /// Fail every store with this message.
    pub fail: std::rc::Rc<RefCell<Option<String>>>,
}

#[cfg(test)]
impl MemStore {
    pub fn with(data: &[u8]) -> MemStore {
        let s = MemStore::default();
        *s.data.borrow_mut() = Some(data.to_vec());
        s
    }
}

#[cfg(test)]
impl SaveStore for MemStore {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.data.borrow().clone())
    }
    fn store(&self, data: &[u8]) -> io::Result<()> {
        if let Some(m) = self.fail.borrow().as_deref() {
            return Err(io::Error::other(m.to_string()));
        }
        *self.data.borrow_mut() = Some(data.to_vec());
        Ok(())
    }
    fn name(&self) -> String {
        "memory".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_only_changes() {
        let mem = MemStore::with(&[1, 2]);
        let b = Battery::open(mem.clone()).unwrap();
        assert_eq!(b.stored(), Some(vec![1, 2]));
        assert!(b.persist(&[1, 2]));
        assert_eq!(b.writes(), 0);
        assert!(b.persist(&[3]));
        assert_eq!((b.writes(), mem.data.borrow().clone()), (1, Some(vec![3])));
        assert_eq!(b.stored(), Some(vec![3]));
    }

    #[test]
    fn failures_are_kept_until_a_write_succeeds() {
        let mem = MemStore::default();
        let b = Battery::open(mem.clone()).unwrap();
        assert!(!b.exists());
        *mem.fail.borrow_mut() = Some("disk full".into());
        assert!(!b.persist(&[1]));
        assert!(b.error().unwrap().contains("disk full"));
        assert!(SaveInfo::of("x".into(), &b).failed);
        assert!(!b.exists(), "a failed write stores nothing");
        *mem.fail.borrow_mut() = None;
        assert!(b.persist(&[1]));
        assert_eq!(b.error(), None);
    }

    #[test]
    fn detached_keeps_nothing() {
        let b = Battery::open(Detached).unwrap();
        assert!(!b.exists());
        assert!(b.persist(&[1]));
        assert!(!SaveInfo::of("x".into(), &b).kept);
    }

    #[test]
    fn settle_waits_for_quiet() {
        let mut s = Settle::new(&[0]);
        assert!(!s.tick(&[0]), "no change, nothing to do");
        assert!(!s.tick(&[1]));
        for _ in 1..SETTLE_FRAMES {
            assert!(!s.tick(&[1]));
        }
        assert!(!s.tick(&[2]), "a change restarts the wait");
        for _ in 1..SETTLE_FRAMES {
            assert!(!s.tick(&[2]));
        }
        assert!(s.tick(&[2]));
        assert!(!s.tick(&[2]), "reported once");
    }
}

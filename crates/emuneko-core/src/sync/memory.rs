//! In-memory [`Files`] and [`Remote`], for tests (here and in frontends).

use std::cell::RefCell;
use std::collections::BTreeMap;

use anyhow::{Result, bail};

use super::{Cond, Files, Md5, Object, Put, Remote};

/// A library in memory.
#[derive(Default)]
pub struct MemoryFiles {
    pub files: RefCell<BTreeMap<String, Vec<u8>>>,
}

impl MemoryFiles {
    pub fn with(files: &[(&str, &str)]) -> MemoryFiles {
        let m = MemoryFiles::default();
        for (p, d) in files {
            m.set(p, d);
        }
        m
    }

    pub fn set(&self, path: &str, data: &str) {
        self.files.borrow_mut().insert(path.into(), data.into());
    }

    pub fn get(&self, path: &str) -> Option<String> {
        let files = self.files.borrow();
        files
            .get(path)
            .map(|d| String::from_utf8_lossy(d).into_owned())
    }
}

impl Files for MemoryFiles {
    fn list(&self) -> Result<Vec<String>> {
        Ok(self.files.borrow().keys().cloned().collect())
    }
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.files.borrow().get(path).cloned())
    }
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.files.borrow_mut().insert(path.into(), data.into());
        Ok(())
    }
    fn delete(&self, path: &str) -> Result<()> {
        self.files.borrow_mut().remove(path);
        Ok(())
    }
}

/// A bucket in memory, with S3's conditional writes and `Content-MD5`
/// check. ETags are the MD5, like a single-part upload, or with `opaque`, a
/// counter, like multipart ones (so nothing can be matched by content). The
/// `ignores_*` and `refuses_deletes` switches make it a lesser store, for
/// [`check`](super::check).
#[derive(Default)]
pub struct MemoryRemote {
    /// Path → (contents, ETag, modified Unix seconds).
    pub objects: BTreeMap<String, (Vec<u8>, String, Option<i64>)>,
    /// Simulated clock (Unix seconds) stamped on writes when set.
    pub now: Option<i64>,
    pub opaque: bool,
    /// Store regardless of [`Cond`].
    pub ignores_conditions: bool,
    /// Store data that doesn't match its MD5.
    pub ignores_md5: bool,
    /// Fail every delete.
    pub refuses_deletes: bool,
    writes: u64,
    /// Runs before each put, e.g. to race another machine's write.
    #[allow(clippy::type_complexity)]
    pub before_put: Option<Box<dyn FnMut(&mut BTreeMap<String, (Vec<u8>, String, Option<i64>)>)>>,
}

impl MemoryRemote {
    pub fn opaque() -> MemoryRemote {
        MemoryRemote {
            opaque: true,
            ..Default::default()
        }
    }

    /// Store `data` unconditionally (another machine's upload).
    pub fn set(&mut self, path: &str, data: &str) {
        let etag = self.etag(data.as_bytes());
        self.objects
            .insert(path.into(), (data.into(), etag, self.now));
    }

    pub fn get_str(&self, path: &str) -> Option<String> {
        self.objects
            .get(path)
            .map(|(d, _, _)| String::from_utf8_lossy(d).into_owned())
    }

    fn etag(&mut self, data: &[u8]) -> String {
        self.writes += 1;
        if self.opaque {
            format!("{:032x}-1", self.writes)
        } else {
            Md5::of(data).hex()
        }
    }
}

impl Remote for MemoryRemote {
    fn location(&self) -> String {
        "memory".into()
    }

    fn list(&mut self) -> Result<Vec<(String, Object)>> {
        Ok(self
            .objects
            .iter()
            .map(|(p, (d, e, m))| {
                (
                    p.clone(),
                    Object {
                        etag: e.clone(),
                        size: d.len() as u64,
                        modified: *m,
                    },
                )
            })
            .collect())
    }

    fn get(&mut self, path: &str) -> Result<(Vec<u8>, String)> {
        match self.objects.get(path) {
            Some((d, e, _)) => Ok((d.clone(), e.clone())),
            None => bail!("{path}: no such object"),
        }
    }

    fn put(&mut self, path: &str, data: &[u8], md5: Md5, cond: &Cond) -> Result<Put> {
        if let Some(f) = &mut self.before_put {
            f(&mut self.objects);
        }
        if Md5::of(data) != md5 && !self.ignores_md5 {
            return Ok(Put::Corrupt);
        }
        let current = self.objects.get(path).map(|(_, e, _)| e.as_str());
        let ok = match cond {
            Cond::Absent => current.is_none(),
            Cond::Matches(e) => current == Some(e.as_str()),
        };
        if !ok && !self.ignores_conditions {
            return Ok(Put::Changed);
        }
        let etag = self.etag(data);
        self.objects
            .insert(path.into(), (data.into(), etag.clone(), self.now));
        Ok(Put::Stored { etag })
    }

    fn delete(&mut self, path: &str) -> Result<()> {
        if self.refuses_deletes {
            bail!("{path}: AccessDenied");
        }
        self.objects.remove(path);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    const SAV: &str = "gba/Zelda/zelda.sav";
    const ROM: &str = "gba/Zelda/zelda.gba";

    /// One machine: its library and its base.
    struct Machine {
        files: MemoryFiles,
        base: Base,
    }

    impl Machine {
        fn new(files: &[(&str, &str)]) -> Machine {
            Machine {
                files: MemoryFiles::with(files),
                base: Base::default(),
            }
        }

        fn plan(&self, remote: &mut MemoryRemote) -> Plan {
            let now = remote.now.unwrap_or(0);
            plan(
                &scan(&self.files).unwrap(),
                &listing(remote).unwrap(),
                &self.base,
                now,
            )
        }

        /// A whole `emuneko sync`: the paths it transferred, or the
        /// conflicts that stopped it.
        fn sync(
            &mut self,
            remote: &mut MemoryRemote,
            prefer: Option<Prefer>,
        ) -> Result<Vec<String>, Vec<String>> {
            let mut p = self.plan(remote);
            if let Some(prefer) = prefer {
                p = p.resolve(prefer);
            }
            let conflicts: Vec<String> = p.conflicts().map(|s| s.path.clone()).collect();
            if !conflicts.is_empty() {
                return Err(conflicts);
            }
            let mut moved = Vec::new();
            let failed = apply(&p, &self.files, remote, &mut self.base, |s, o| {
                if let Outcome::Failed(e) = o {
                    moved.push(format!("FAILED {}: {e}", s.path));
                } else if !matches!(s.action, Action::Record { .. }) {
                    moved.push(s.path.clone());
                }
            })
            .unwrap();
            assert_eq!(
                failed,
                moved.iter().filter(|m| m.starts_with("FAILED")).count()
            );
            // Round-trips through the file every time.
            self.base = Base::load(Some(&self.base.to_json("memory")), "memory")
                .unwrap()
                .base;
            Ok(moved)
        }
    }

    #[test]
    fn two_machines_take_turns() {
        let mut r = MemoryRemote::default();
        let mut laptop =
            Machine::new(&[(ROM, "rom"), (SAV, "day 1"), ("gba/Zelda/.DS_Store", "x")]);
        let mut desk = Machine::new(&[]);

        // The laptop uploads everything but the hidden file.
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![ROM.into(), SAV.into()]));
        assert_eq!(r.objects.len(), 2);
        // The desktop gets it all.
        assert_eq!(desk.sync(&mut r, None), Ok(vec![ROM.into(), SAV.into()]));
        assert_eq!(desk.files.get(SAV).as_deref(), Some("day 1"));
        // Nothing to do on either now.
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![]));
        assert_eq!(desk.sync(&mut r, None), Ok(vec![]));

        // Play on the desktop, sync, then the laptop picks it up.
        desk.files.set(SAV, "day 2");
        assert_eq!(desk.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(r.get_str(SAV).as_deref(), Some("day 2"));
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(laptop.files.get(SAV).as_deref(), Some("day 2"));
    }

    #[test]
    fn playing_on_both_stops_until_a_side_is_picked() {
        let mut r = MemoryRemote::default();
        let mut laptop = Machine::new(&[(SAV, "day 1")]);
        let mut desk = Machine::new(&[]);
        laptop.sync(&mut r, None).unwrap();
        desk.sync(&mut r, None).unwrap();

        laptop.files.set(SAV, "laptop");
        desk.files.set(SAV, "desk");
        desk.sync(&mut r, None).unwrap();
        // The laptop's save and the bucket's both moved on from "day 1".
        assert_eq!(laptop.sync(&mut r, None), Err(vec![SAV.into()]));
        assert_eq!(r.get_str(SAV).as_deref(), Some("desk"));
        assert_eq!(laptop.files.get(SAV).as_deref(), Some("laptop"));
        // Still a conflict until it's resolved.
        assert_eq!(laptop.sync(&mut r, None), Err(vec![SAV.into()]));

        assert_eq!(
            laptop.sync(&mut r, Some(Prefer::Local)),
            Ok(vec![SAV.into()])
        );
        assert_eq!(r.get_str(SAV).as_deref(), Some("laptop"));
        // The desktop hadn't changed since, so it just downloads.
        assert_eq!(desk.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(desk.files.get(SAV).as_deref(), Some("laptop"));

        // And the other way.
        laptop.files.set(SAV, "laptop 2");
        desk.files.set(SAV, "desk 2");
        desk.sync(&mut r, None).unwrap();
        assert_eq!(
            laptop.sync(&mut r, Some(Prefer::Remote)),
            Ok(vec![SAV.into()])
        );
        assert_eq!(laptop.files.get(SAV).as_deref(), Some("desk 2"));
    }

    #[test]
    fn a_new_machine_with_the_same_files_transfers_nothing() {
        let mut r = MemoryRemote::default();
        let mut laptop = Machine::new(&[(ROM, "rom"), (SAV, "day 1")]);
        laptop.sync(&mut r, None).unwrap();
        // A copy of the library, or the laptop after losing sync.json.
        let mut copy = Machine::new(&[(ROM, "rom"), (SAV, "day 1")]);
        assert_eq!(copy.sync(&mut r, None), Ok(vec![]));
        assert_eq!(copy.base.len(), 2);
        // A different save there, with nothing to go on: a conflict.
        let mut other = Machine::new(&[(SAV, "other")]);
        assert_eq!(other.sync(&mut r, None), Err(vec![SAV.into()]));
    }

    #[test]
    fn a_write_racing_the_sync_is_never_overwritten() {
        let mut r = MemoryRemote::default();
        let mut laptop = Machine::new(&[(SAV, "day 1")]);
        laptop.sync(&mut r, None).unwrap();
        laptop.files.set(SAV, "day 2");
        // Another machine uploads between the listing and the upload.
        r.before_put = Some(Box::new(|objects| {
            let d = "elsewhere".as_bytes().to_vec();
            let e = Md5::of(&d).hex();
            objects.insert(SAV.into(), (d, e, None));
        }));
        let moved = laptop.sync(&mut r, None).unwrap();
        assert!(moved[0].starts_with("FAILED") && moved[0].contains("changed in the bucket"));
        r.before_put = None;
        assert_eq!(r.get_str(SAV).as_deref(), Some("elsewhere"));
        // The base still says "day 1", so next time it's a conflict.
        assert_eq!(laptop.sync(&mut r, None), Err(vec![SAV.into()]));
    }

    #[test]
    fn a_save_written_during_the_sync_is_never_overwritten() {
        let mut r = MemoryRemote::default();
        let mut laptop = Machine::new(&[(SAV, "day 1")]);
        laptop.sync(&mut r, None).unwrap();
        r.set(SAV, "elsewhere");
        let p = laptop.plan(&mut r);
        // The game saves after the plan is made.
        laptop.files.set(SAV, "just now");
        let mut errs = Vec::new();
        apply(&p, &laptop.files, &mut r, &mut laptop.base, |_, o| {
            if let Outcome::Failed(e) = o {
                errs.push(e.to_string());
            }
        })
        .unwrap();
        assert!(errs[0].contains("changed here"), "{errs:?}");
        assert_eq!(laptop.files.get(SAV).as_deref(), Some("just now"));
    }

    #[test]
    fn deletions_propagate_and_tombstones_gc() {
        let mut r = MemoryRemote::default();
        r.now = Some(1_800_000_000);
        let mut laptop = Machine::new(&[(ROM, "rom"), (SAV, "day 1")]);
        let mut desk = Machine::new(&[]);
        laptop.sync(&mut r, None).unwrap();
        desk.sync(&mut r, None).unwrap();

        // Delete on laptop -> writes tombstone -> desktop deletes local copy.
        laptop.files.files.borrow_mut().remove(SAV);
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(r.objects[SAV].0, TOMBSTONE);
        assert_eq!(desk.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(desk.files.get(SAV), None);

        // Fresh machine doesn't download the tombstone.
        let mut fresh = Machine::new(&[]);
        assert_eq!(fresh.sync(&mut r, None), Ok(vec![ROM.into()]));
        assert_eq!(fresh.files.get(SAV), None);

        // Before TTL, tombstone stays in the bucket.
        r.now = r.now.map(|t| t + TOMBSTONE_TTL_SECS - 1);
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![]));
        assert!(r.objects.contains_key(SAV));

        // After TTL, sync GCs the tombstone and forgets its base entry.
        r.now = r.now.map(|t| t + 1);
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert!(!r.objects.contains_key(SAV));
        assert!(laptop.base.get(SAV).is_none());
        // Desktop also forgets its base entry on next sync.
        assert_eq!(desk.sync(&mut r, None), Ok(vec![]));
        assert!(desk.base.get(SAV).is_none());
    }

    #[test]
    fn opaque_etags_still_sync() {
        let mut r = MemoryRemote::opaque();
        let mut laptop = Machine::new(&[(SAV, "day 1")]);
        let mut desk = Machine::new(&[]);
        laptop.sync(&mut r, None).unwrap();
        desk.sync(&mut r, None).unwrap();
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![]));
        assert_eq!(desk.sync(&mut r, None), Ok(vec![]));
        desk.files.set(SAV, "day 2");
        assert_eq!(desk.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(laptop.sync(&mut r, None), Ok(vec![SAV.into()]));
        assert_eq!(laptop.files.get(SAV).as_deref(), Some("day 2"));
    }

    #[test]
    fn what_syncs() {
        assert!(syncs("gba/Zelda/zelda.sav"));
        assert!(syncs("gba/Zelda/checkpoints/1.sav"));
        assert!(!syncs("gba/zelda.sav"));
        assert!(!syncs("README"));
        assert!(!syncs("gba/Zelda/zelda.sav.tmp"));
        assert!(!syncs("gba/Zelda/.DS_Store"));
        assert!(!syncs("gba/.hidden/x.sav"));
        assert!(!syncs("gba//x.sav"));
    }

    #[test]
    fn md5_hex_and_etags() {
        let m = Md5::of(b"");
        assert_eq!(m.hex(), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(Md5::from_hex(&m.hex().to_uppercase()), Some(m));
        assert_eq!(
            Md5::from_etag("\"d41d8cd98f00b204e9800998ecf8427e\""),
            Some(m)
        );
        assert_eq!(Md5::from_etag("d41d8cd98f00b204e9800998ecf8427e-2"), None);
        assert_eq!(Md5::from_hex("zz1d8cd98f00b204e9800998ecf8427e"), None);
    }
}

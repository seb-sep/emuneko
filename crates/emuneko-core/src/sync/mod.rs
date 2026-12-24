//! Library sync: keep the game library (`roms/`) the same here and in a
//! bucket (Cloudflare R2, or anything that speaks S3).
//!
//! Every file under `roms/<console>/<game>/` syncs, whatever it is: ROMs,
//! `.sav` files, `game.toml`, and anything added there later. Files are
//! compared by content, never by modification time, in three ways:
//!
//! - **local**: the file here, by its MD5;
//! - **remote**: the object in the bucket, by its ETag;
//! - **base**: both as they were after the last sync that copied or checked
//!   the file ([`Base`], kept by the frontend; `~/.emuneko/sync.json` in the
//!   terminal app).
//!
//! A side that differs from the base changed since then and is the one to
//! keep; if both did, it's a conflict, and nothing happens until the user
//! picks a side ([`Prefer`]). Deletions sync through in-place tombstones:
//! deleting a previously synced file replaces the remote object with
//! [`TOMBSTONE`], which propagates the deletion to other machines and is
//! garbage-collected after [`TOMBSTONE_TTL_SECS`].
//!
//! For an object uploaded in one piece the ETag is its MD5, so identical
//! files match even with no base (a second machine, or a lost
//! `sync.json`). Other ETags are only compared to the base's.
//!
//! Uploads are conditional (`If-Match` the ETag that was listed, or
//! `If-None-Match: *` for a new object), so a write by another machine
//! during a sync fails that upload instead of being overwritten.
//!
//! Stores that call themselves S3-compatible don't all do this, so
//! [`check::check`] tries it on a new remote before the first sync there.
//!
//! [`plan`] is pure; [`scan`], [`listing`] and [`apply`] do the I/O through
//! [`Files`] (the library) and [`Remote`] (the bucket), so the browser can
//! reuse all of it. [`memory`] has in-memory versions of both for tests.

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub mod check;
pub mod memory;
mod plan;
mod state;

pub use plan::{Action, Cond, Plan, Prefer, Reason, Step, plan};
pub use state::{Base, Entry, Loaded, State};

/// An MD5 digest: what a file is, for comparing (not for security).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Md5(pub [u8; 16]);

impl Md5 {
    pub fn of(data: &[u8]) -> Md5 {
        use md5::Digest;
        Md5(md5::Md5::digest(data).into())
    }

    /// 32 lowercase hex digits.
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// From 32 hex digits, either case.
    pub fn from_hex(s: &str) -> Option<Md5> {
        if s.len() != 32 || !s.is_ascii() {
            return None;
        }
        let mut out = [0; 16];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Md5(out))
    }

    /// The MD5 and length of everything `r` yields, read in small pieces
    /// (a disc image is hundreds of megabytes).
    pub fn of_reader(mut r: impl std::io::Read) -> std::io::Result<(Md5, u64)> {
        use md5::Digest;
        let mut h = md5::Md5::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut len = 0u64;
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    h.update(&buf[..n]);
                    len += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok((Md5(h.finalize().into()), len))
    }

    /// The MD5 an ETag stands for, if it's one: an object uploaded in one
    /// piece has its MD5 as the ETag. A multipart ETag (`<hex>-<parts>`)
    /// isn't one.
    pub fn from_etag(etag: &str) -> Option<Md5> {
        Md5::from_hex(etag.trim_matches('"'))
    }
}

impl fmt::Display for Md5 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl fmt::Debug for Md5 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Md5({})", self.hex())
    }
}

impl Serialize for Md5 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Md5 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Md5, D::Error> {
        let s = String::deserialize(d)?;
        Md5::from_hex(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("not an MD5 (32 hex digits): {s:?}")))
    }
}

/// An ETag without its quotes, which S3 puts around it.
pub fn bare_etag(etag: &str) -> &str {
    etag.trim().trim_matches('"')
}

/// A file in the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub md5: Md5,
    pub size: u64,
}

/// In-place sentinel written to the bucket when a synced file is deleted.
pub const TOMBSTONE: &[u8] = b"EMUNEKO\x1aDELETED\n";

/// How long a remote tombstone is kept before sync garbage-collects it (30 days).
pub const TOMBSTONE_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// MD5 digest of [`TOMBSTONE`].
pub fn tombstone_md5() -> Md5 {
    Md5::of(TOMBSTONE)
}

/// An object in the bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    /// Without quotes ([`bare_etag`]).
    pub etag: String,
    pub size: u64,
    /// When the object was last modified (Unix seconds), if the store sent it.
    pub modified: Option<i64>,
}

impl Object {
    /// Whether this object is an in-place deletion tombstone.
    pub fn is_tombstone(&self) -> bool {
        self.size == TOMBSTONE.len() as u64 && Md5::from_etag(&self.etag) == Some(tombstone_md5())
    }

    /// Whether this object is a tombstone old enough to garbage-collect at `now`.
    pub fn is_expired_tombstone(&self, now: i64) -> bool {
        self.is_tombstone()
            && self
                .modified
                .is_some_and(|m| now.saturating_sub(m) >= TOMBSTONE_TTL_SECS)
    }
}

/// The game library, as `/`-separated paths relative to `roms/`
/// (`gba/Mega Man Zero/Mega Man Zero.sav`).
pub trait Files {
    /// Every file under the library, in any order. [`scan`] skips the ones
    /// that don't sync ([`syncs`]).
    fn list(&self) -> Result<Vec<String>>;
    /// The file's contents, or `None` if it's not there.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>>;
    /// Create or replace `path` (and its folders) with exactly `data`, so a
    /// crash leaves the old or the new file, never a mix.
    fn write(&self, path: &str, data: &[u8]) -> Result<()>;
    /// Remove `path`, if it's there.
    fn delete(&self, path: &str) -> Result<()>;
    /// The file's MD5 and size, or `None` if it's not there. A store that
    /// can hash a file without holding it in memory (or remember the answer)
    /// overrides this; [`scan`] uses it, so only uploads read whole files.
    fn stat(&self, path: &str) -> Result<Option<Local>> {
        Ok(self.read(path)?.map(|data| Local {
            md5: Md5::of(&data),
            size: data.len() as u64,
        }))
    }
    /// Called when [`scan`] is done, e.g. to save what `stat` remembered.
    fn scanned(&self) {}
}

/// What a conditional [`Remote::put`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Put {
    /// Stored, with its new ETag (bare).
    Stored { etag: String },
    /// Refused: the object isn't what [`Cond`] expected any more (S3's `412
    /// Precondition Failed`), so another machine wrote it meanwhile.
    Changed,
    /// Refused: the data didn't match the MD5 sent with it (S3's
    /// `BadDigest`), so it was damaged on the way.
    Corrupt,
}

/// The bucket, as the same relative paths as [`Files`] (a frontend maps
/// them to object keys, under its prefix).
pub trait Remote {
    /// Where this is, e.g. `https://host/bucket/prefix/roms`: the base is
    /// only good for the remote it was made with ([`Base::load`]).
    fn location(&self) -> String;
    /// Every object, in any order. [`listing`] skips the ones that don't
    /// sync.
    fn list(&mut self) -> Result<Vec<(String, Object)>>;
    /// The object's contents and ETag (bare).
    fn get(&mut self, path: &str) -> Result<(Vec<u8>, String)>;
    /// Store `data` (whose MD5 is `md5`, for the store to check) if `cond`
    /// holds.
    fn put(&mut self, path: &str, data: &[u8], md5: Md5, cond: &Cond) -> Result<Put>;
    /// Remove the object, if it's there (used by [`check::check`] and
    /// tombstone garbage collection).
    fn delete(&mut self, path: &str) -> Result<()>;
}

/// Whether `path` (relative to `roms/`) syncs: it's inside a game's folder
/// (`<console>/<game>/...`), and no part of it is hidden (`.DS_Store`) or a
/// write in progress (`.tmp`).
pub fn syncs(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() >= 3
        && parts.iter().all(|p| !p.is_empty() && !p.starts_with('.'))
        && !path.ends_with(".tmp")
}

/// Every syncing file in the library, hashed.
pub fn scan(files: &dyn Files) -> Result<BTreeMap<String, Local>> {
    let mut out = BTreeMap::new();
    for path in files.list()? {
        if !syncs(&path) {
            continue;
        }
        // Gone since it was listed: it's simply not there.
        if let Some(local) = files
            .stat(&path)
            .with_context(|| format!("reading {path}"))?
        {
            out.insert(path, local);
        }
    }
    files.scanned();
    Ok(out)
}

/// Every syncing object in the bucket. (The remote says what failed; its
/// errors already name the step.)
pub fn listing(remote: &mut dyn Remote) -> Result<BTreeMap<String, Object>> {
    Ok(remote
        .list()?
        .into_iter()
        .filter(|(p, _)| syncs(p))
        .collect())
}

/// How one step of [`apply`] went.
#[derive(Debug)]
pub enum Outcome {
    /// Done, and the base updated.
    Done,
    /// Not done; the base still has the old state, so the next sync looks
    /// at the file again.
    Failed(anyhow::Error),
}

/// Carry out `plan` (which must have no conflicts left; see
/// [`Plan::resolve`]), updating `base` after each step that succeeds and
/// calling `report` after each one. One failure doesn't stop the others;
/// returns how many failed.
pub fn apply(
    plan: &Plan,
    files: &dyn Files,
    remote: &mut dyn Remote,
    base: &mut Base,
    mut report: impl FnMut(&Step, &Outcome),
) -> Result<usize> {
    if let Some(c) = plan.conflicts().next() {
        bail!("{}: unresolved conflict", c.path);
    }
    let mut failed = 0;
    for step in &plan.steps {
        let outcome = match apply_one(step, files, remote, base) {
            Ok(()) => Outcome::Done,
            Err(e) => {
                failed += 1;
                Outcome::Failed(e)
            }
        };
        report(step, &outcome);
    }
    for path in &plan.forget {
        base.remove(path);
    }
    Ok(failed)
}

fn apply_one(
    step: &Step,
    files: &dyn Files,
    remote: &mut dyn Remote,
    base: &mut Base,
) -> Result<()> {
    let path = step.path.as_str();
    match &step.action {
        Action::Conflict => unreachable!("apply refuses conflicts"),
        Action::Record(entry) => {
            base.insert(path, entry.clone());
        }
        Action::Upload(cond) => {
            // What's there now, which may have changed since the scan (a
            // game saving): uploading that is still right.
            let data = files
                .read(path)?
                .with_context(|| format!("{path} disappeared during the sync"))?;
            let md5 = Md5::of(&data);
            match remote.put(path, &data, md5, cond)? {
                Put::Stored { etag } => {
                    base.insert(path, Entry::new(md5, data.len() as u64, &etag));
                }
                Put::Changed => bail!(
                    "changed in the bucket during the sync (another machine?); not \
                     overwriting it, sync again"
                ),
                Put::Corrupt => bail!("the upload was damaged on the way; sync again"),
            }
        }
        Action::Download { local } => {
            let (data, etag) = remote.get(path)?;
            let md5 = Md5::of(&data);
            if let Some(want) = Md5::from_etag(&etag)
                && want != md5
            {
                bail!("downloaded {md5}, but the bucket says it's {want}; not saving it");
            }
            // The file here must still be what was planned around, or
            // something (a game saving) wrote it during the sync.
            let now = files.read(path)?.map(|d| Md5::of(&d));
            if now != local.map(|l| l.md5) {
                bail!("changed here during the sync (is a game running?); sync again");
            }
            files.write(path, &data)?;
            base.insert(path, Entry::new(md5, data.len() as u64, &etag));
        }
        Action::DeleteLocal { local } => {
            let now = files.read(path)?.map(|d| Md5::of(&d));
            if let Some(now) = now
                && now != local.md5
            {
                bail!("changed here during the sync (is a game running?); sync again");
            }
            files.delete(path)?;
            let etag = step
                .remote
                .as_ref()
                .expect("delete-local has a remote tombstone")
                .etag
                .as_str();
            base.insert(path, Entry::tombstone(etag));
        }
        Action::DeleteRemote(cond) => {
            if files.read(path)?.is_some() {
                bail!("reappeared here during the sync (is a game running?); sync again");
            }
            let md5 = tombstone_md5();
            match remote.put(path, TOMBSTONE, md5, cond)? {
                Put::Stored { etag } => {
                    base.insert(path, Entry::tombstone(&etag));
                }
                Put::Changed => bail!(
                    "changed in the bucket during the sync (another machine?); not \
                     deleting it, sync again"
                ),
                Put::Corrupt => bail!("the delete marker was damaged on the way; sync again"),
            }
        }
        Action::GcTombstone => {
            remote.delete(path)?;
            base.remove(path);
        }
    }
    Ok(())
}

//! Checking that a bucket does what sync relies on, before the first sync
//! with it.
//!
//! "S3-compatible" stores differ in exactly the parts sync leans on, so
//! [`check`] tries them on a scratch object under `.emuneko-check/` (hidden,
//! so no sync ever lists it) and then deletes it:
//!
//! - **Conditional writes** (`If-None-Match: *`, `If-Match`): without them
//!   two machines syncing at once can overwrite each other's saves, so
//!   [`Compat::problems`] makes this fatal.
//! - **ETags that are MD5s**, as single-part uploads have on S3 and R2:
//!   without them identical files only match through the base, so a first
//!   sync calls them conflicts, and downloads can't be verified.
//! - **`Content-MD5`**: without it a body corrupted on the way is stored.
//!
//! A frontend runs it when its base is missing or was for another remote
//! (a new bucket, prefix or endpoint), not on every sync.

use anyhow::{Result, bail};

use super::{Cond, Md5, Put, Remote};

/// Where the scratch object goes, relative to `roms/`.
pub const DIR: &str = ".emuneko-check";

/// What [`check`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compat {
    /// A new object's ETag is its MD5.
    pub md5_etags: bool,
    /// `If-None-Match: *` refuses to replace an object.
    pub refuses_existing: bool,
    /// `If-Match` refuses a stale ETag.
    pub refuses_stale: bool,
    /// A body that doesn't match its `Content-MD5` is refused.
    pub checks_md5: bool,
    /// Why the scratch object couldn't be deleted, if it couldn't. It's
    /// harmless: sync never lists hidden paths.
    pub left_behind: Option<String>,
}

/// What's wrong, for people.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problems {
    /// Sync mustn't run with these.
    pub fatal: Vec<&'static str>,
    pub warnings: Vec<String>,
}

impl Compat {
    pub fn problems(&self) -> Problems {
        let mut p = Problems::default();
        if !self.refuses_existing {
            p.fatal.push(
                "the bucket replaces objects even when told not to (If-None-Match: *), so two \
                 machines uploading the same new file would overwrite each other",
            );
        }
        if !self.refuses_stale {
            p.fatal.push(
                "the bucket replaces objects that changed since they were listed (If-Match), so \
                 a sync could overwrite a save another machine just uploaded",
            );
        }
        if !self.md5_etags {
            p.warnings.push(
                "the bucket's ETags aren't MD5s, so files that are already the same on both sides \
                 show up as conflicts on the first sync, and downloads can't be verified"
                    .into(),
            );
        }
        if !self.checks_md5 {
            p.warnings.push(
                "the bucket ignores Content-MD5, so an upload corrupted on the way would be stored"
                    .into(),
            );
        }
        if let Some(e) = &self.left_behind {
            p.warnings.push(format!(
                "couldn't delete the check's scratch object under {DIR}/ ({e}); sync \
                 ignores it, but you can delete it"
            ));
        }
        p
    }
}

/// Try the bucket's behavior on `.emuneko-check/<nonce>` (make `nonce`
/// unique, e.g. from the time and process, so two machines checking at
/// once don't meet), then delete it. Errors are the remote failing outright
/// (no access, unreachable) or answering nonsensically.
pub fn check(remote: &mut dyn Remote, nonce: &str) -> Result<Compat> {
    let path = format!("{DIR}/{nonce}");
    let result = probe(remote, &path);
    let deleted = remote.delete(&path);
    let mut compat = result?;
    compat.left_behind = deleted.err().map(|e| format!("{e:#}"));
    Ok(compat)
}

fn probe(remote: &mut dyn Remote, path: &str) -> Result<Compat> {
    let (one, two, three) = (&b"one"[..], &b"two"[..], &b"three"[..]);
    let new = |data: &[u8]| (data.to_vec(), Md5::of(data));

    let (d, m) = new(one);
    let mut etag = match remote.put(path, &d, m, &Cond::Absent)? {
        Put::Stored { etag } => etag,
        _ => bail!("the bucket refused to store a new object ({path})"),
    };
    let md5_etags = Md5::from_etag(&etag) == Some(m);

    // Each refusal test must leave the object alone; if it didn't, carry
    // on from what's there now.
    let (d, m) = new(two);
    let refuses_existing = match remote.put(path, &d, m, &Cond::Absent)? {
        Put::Changed => true,
        Put::Stored { etag: e } => {
            etag = e;
            false
        }
        Put::Corrupt => bail!("the bucket said an intact upload was corrupted"),
    };
    let stale = if etag == "0".repeat(32) { "1" } else { "0" }.repeat(32);
    let refuses_stale = match remote.put(path, &d, m, &Cond::Matches(stale))? {
        Put::Changed => true,
        Put::Stored { etag: e } => {
            etag = e;
            false
        }
        Put::Corrupt => bail!("the bucket said an intact upload was corrupted"),
    };

    // Three's bytes, one's MD5.
    let checks_md5 = match remote.put(path, three, Md5::of(one), &Cond::Matches(etag.clone()))? {
        Put::Corrupt => true,
        Put::Stored { etag: e } => {
            etag = e;
            false
        }
        Put::Changed => bail!("the bucket refused an upload whose If-Match was the current ETag"),
    };
    let (d, m) = new(three);
    match remote.put(path, &d, m, &Cond::Matches(etag))? {
        Put::Stored { .. } => {}
        Put::Changed => bail!("the bucket refused an upload whose If-Match was the current ETag"),
        Put::Corrupt => bail!("the bucket said an intact upload was corrupted"),
    }

    Ok(Compat {
        md5_etags,
        refuses_existing,
        refuses_stale,
        checks_md5,
        left_behind: None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::memory::MemoryRemote;
    use super::*;

    #[test]
    fn a_full_store_passes_and_is_cleaned_up() {
        let mut r = MemoryRemote::default();
        let c = check(&mut r, "n").unwrap();
        assert_eq!(
            c,
            Compat {
                md5_etags: true,
                refuses_existing: true,
                refuses_stale: true,
                checks_md5: true,
                left_behind: None
            }
        );
        assert_eq!(c.problems(), Problems::default());
        assert!(r.objects.is_empty());
    }

    #[test]
    fn missing_features_are_reported() {
        let mut r = MemoryRemote::opaque();
        r.ignores_conditions = true;
        r.ignores_md5 = true;
        let c = check(&mut r, "n").unwrap();
        assert!(!c.md5_etags && !c.refuses_existing && !c.refuses_stale && !c.checks_md5);
        let p = c.problems();
        assert_eq!((p.fatal.len(), p.warnings.len()), (2, 2));
        assert!(r.objects.is_empty());

        // Only opaque ETags: a warning, not fatal.
        let p = check(&mut MemoryRemote::opaque(), "n").unwrap().problems();
        assert!(p.fatal.is_empty());
        assert_eq!(p.warnings.len(), 1);
    }

    #[test]
    fn a_failed_delete_is_a_warning_and_failures_still_clean_up() {
        let mut r = MemoryRemote::default();
        r.refuses_deletes = true;
        let c = check(&mut r, "n").unwrap();
        assert!(c.left_behind.is_some());
        assert_eq!(c.problems().warnings.len(), 1);
        assert!(r.objects.contains_key(".emuneko-check/n"));

        // A store that won't take anything is an error, and the object
        // (if any) still goes.
        let mut r = MemoryRemote::default();
        r.before_put = Some(Box::new(|o| {
            o.insert(".emuneko-check/n".into(), (vec![], "x".into(), None));
        }));
        assert!(check(&mut r, "n").is_err());
        assert!(r.objects.is_empty());
    }
}

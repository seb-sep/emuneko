//! [`plan`]: what to do with each file, from the three views of it.

use std::collections::{BTreeMap, BTreeSet};

use super::{Base, Entry, Local, Md5, Object};

/// The condition on an upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cond {
    /// Only if there's no object yet (`If-None-Match: *`).
    Absent,
    /// Only if the object still has this ETag (`If-Match`).
    Matches(String),
}

/// Which side wins a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefer {
    Local,
    Remote,
}

/// What to do with one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Upload(Cond),
    /// Replace the file here (`local`: what the plan saw, `None` if there
    /// was none; [`apply`](super::apply) refuses if that changed).
    Download {
        local: Option<Local>,
    },
    /// Delete the file here (`local`: what the plan saw; [`apply`](super::apply)
    /// refuses if it changed meanwhile).
    DeleteLocal {
        local: Local,
    },
    /// Write a deletion tombstone over the remote object if `Cond` still holds.
    DeleteRemote(Cond),
    /// Remove an expired remote tombstone from the bucket.
    GcTombstone,
    /// Already in sync on both sides: just record the entry in the base.
    Record(Entry),
    /// Changed on both sides; the user has to pick ([`Plan::resolve`]).
    Conflict,
}

/// Why, for messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Only here (or recreated after deletion).
    New,
    /// Only in the bucket (or recreated there after deletion).
    NewThere,
    /// Changed here since the last sync.
    Changed,
    /// Changed in the bucket since the last sync.
    ChangedThere,
    /// Deleted here since the last sync.
    Deleted,
    /// Deleted in the bucket since the last sync.
    DeletedThere,
    /// Remote tombstone older than [`TOMBSTONE_TTL_SECS`](super::TOMBSTONE_TTL_SECS).
    ExpiredTombstone,
    /// The same here and in the bucket (with no base, or a stale one).
    Same,
    /// Changed on both sides since the last sync (including delete vs. modify).
    BothChanged,
    /// Different on both sides, and never synced (no base).
    NeverSynced,
}

impl Reason {
    pub fn describe(self) -> &'static str {
        match self {
            Reason::New => "new here",
            Reason::NewThere => "new in the bucket",
            Reason::Changed => "changed here",
            Reason::ChangedThere => "changed in the bucket",
            Reason::Deleted => "deleted here",
            Reason::DeletedThere => "deleted in the bucket",
            Reason::ExpiredTombstone => "expired delete marker",
            Reason::Same => "already the same on both sides",
            Reason::BothChanged => "changed here and in the bucket since the last sync",
            Reason::NeverSynced => "different here and in the bucket, and never synced",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub path: String,
    pub action: Action,
    pub reason: Reason,
    /// The object as listed, if there was one.
    pub remote: Option<Object>,
    pub local: Option<Local>,
}

/// Every file that needs something done, by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// Files already in sync, untouched.
    pub in_sync: usize,
    /// Base entries for files gone from both sides.
    pub forget: Vec<String>,
}

impl Plan {
    pub fn conflicts(&self) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(|s| s.action == Action::Conflict)
    }

    /// Steps that copy something (uploads and downloads).
    pub fn transfers(&self) -> impl Iterator<Item = &Step> {
        self.steps
            .iter()
            .filter(|s| matches!(s.action, Action::Upload(_) | Action::Download { .. }))
    }

    /// Settle every conflict in favor of `prefer`: keep the state here
    /// (upload over the object, or write a tombstone if deleted here) or the
    /// one in the bucket (download it, or delete locally if tombstoned there).
    pub fn resolve(mut self, prefer: Prefer) -> Plan {
        for s in &mut self.steps {
            if s.action == Action::Conflict {
                let remote = s.remote.as_ref().expect("a conflict has a remote object");
                s.action = match prefer {
                    Prefer::Local => match s.local {
                        Some(_) => Action::Upload(Cond::Matches(remote.etag.clone())),
                        None => Action::DeleteRemote(Cond::Matches(remote.etag.clone())),
                    },
                    Prefer::Remote => {
                        if remote.is_tombstone() {
                            Action::DeleteLocal {
                                local: s.local.expect("tombstone conflict has a local file"),
                            }
                        } else {
                            Action::Download { local: s.local }
                        }
                    }
                };
            }
        }
        self
    }
}

/// What to do with every file, from the library (`local`), the bucket
/// (`remote`), the last sync (`base`), and the current Unix time (`now`,
/// seconds, for tombstone garbage collection). Pure: no I/O.
pub fn plan(
    local: &BTreeMap<String, Local>,
    remote: &BTreeMap<String, Object>,
    base: &Base,
    now: i64,
) -> Plan {
    let mut out = Plan::default();
    let paths: BTreeSet<&String> = local.keys().chain(remote.keys()).collect();
    for path in paths {
        let (l, r) = (local.get(path).copied(), remote.get(path));
        let b = base.get(path);
        let step = |action, reason| Step {
            path: path.clone(),
            action,
            reason,
            remote: r.cloned(),
            local: l,
        };
        match (l, r) {
            (None, None) => unreachable!("the path came from one of them"),
            (Some(_), None) => out
                .steps
                .push(step(Action::Upload(Cond::Absent), Reason::New)),
            (None, Some(r)) if r.is_tombstone() => {
                if r.is_expired_tombstone(now) {
                    out.steps
                        .push(step(Action::GcTombstone, Reason::ExpiredTombstone));
                } else if !b.is_some_and(|b| b.is_tombstone() && b.version() == r.etag) {
                    out.steps
                        .push(step(Action::Record(Entry::tombstone(&r.etag)), Reason::Same));
                }
            }
            (None, Some(r)) => match b {
                Some(b) if !b.is_tombstone() => {
                    if r.etag == b.version() {
                        out.steps.push(step(
                            Action::DeleteRemote(Cond::Matches(r.etag.clone())),
                            Reason::Deleted,
                        ));
                    } else {
                        out.steps.push(step(Action::Conflict, Reason::BothChanged));
                    }
                }
                _ => out
                    .steps
                    .push(step(Action::Download { local: None }, Reason::NewThere)),
            },
            (Some(l), Some(r)) if r.is_tombstone() => match b {
                None => out.steps.push(step(Action::Conflict, Reason::NeverSynced)),
                Some(b) if b.is_tombstone() => out.steps.push(step(
                    Action::Upload(Cond::Matches(r.etag.clone())),
                    Reason::New,
                )),
                Some(b) if l.md5 == b.md5 => out
                    .steps
                    .push(step(Action::DeleteLocal { local: l }, Reason::DeletedThere)),
                Some(_) => out.steps.push(step(Action::Conflict, Reason::BothChanged)),
            },
            (Some(l), Some(r)) => {
                let same = Md5::from_etag(&r.etag) == Some(l.md5);
                let action = match b {
                    // Same content: in sync, and recorded as such unless
                    // the base already says exactly this.
                    _ if same => {
                        if b.is_some_and(|b| b.md5 == l.md5 && b.version() == r.etag) {
                            out.in_sync += 1;
                            continue;
                        }
                        Some((
                            Action::Record(Entry::new(l.md5, l.size, &r.etag)),
                            Reason::Same,
                        ))
                    }
                    None => Some((Action::Conflict, Reason::NeverSynced)),
                    Some(b) => match (l.md5 != b.md5, r.etag != b.version()) {
                        (false, false) => None,
                        (true, false) => Some((
                            Action::Upload(Cond::Matches(r.etag.clone())),
                            Reason::Changed,
                        )),
                        (false, true) => {
                            Some((Action::Download { local: Some(l) }, Reason::ChangedThere))
                        }
                        (true, true) => Some((Action::Conflict, Reason::BothChanged)),
                    },
                };
                match action {
                    Some((a, why)) => out.steps.push(step(a, why)),
                    None => out.in_sync += 1,
                }
            }
        }
    }
    out.forget = base
        .paths()
        .filter(|p| !local.contains_key(*p) && !remote.contains_key(*p))
        .cloned()
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Entry, TOMBSTONE, TOMBSTONE_TTL_SECS, tombstone_md5};
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn md5(s: &str) -> Md5 {
        Md5::of(s.as_bytes())
    }
    fn local(s: &str) -> Local {
        Local {
            md5: md5(s),
            size: s.len() as u64,
        }
    }
    /// An object uploaded in one piece: its ETag is its MD5.
    fn object(s: &str) -> Object {
        Object {
            etag: md5(s).hex(),
            size: s.len() as u64,
            modified: Some(NOW),
        }
    }
    fn tombstone_object(modified: Option<i64>) -> Object {
        Object {
            etag: tombstone_md5().hex(),
            size: TOMBSTONE.len() as u64,
            modified,
        }
    }
    fn entry(s: &str) -> Entry {
        Entry::new(md5(s), s.len() as u64, &md5(s).hex())
    }

    const P: &str = "gba/Zelda/zelda.sav";

    /// The plan for one file at `P`: (here, there, last sync).
    fn one(l: Option<&str>, r: Option<&str>, b: Option<&str>) -> Plan {
        let local: BTreeMap<_, _> = l.map(|l| (P.to_string(), local(l))).into_iter().collect();
        let remote: BTreeMap<_, _> = r.map(|r| (P.to_string(), object(r))).into_iter().collect();
        let mut base = Base::default();
        if let Some(b) = b {
            base.insert(P, entry(b));
        }
        plan(&local, &remote, &base, NOW)
    }

    fn action(l: Option<&str>, r: Option<&str>, b: Option<&str>) -> Option<(Action, Reason)> {
        let p = one(l, r, b);
        assert!(p.steps.len() <= 1);
        p.steps.first().map(|s| (s.action.clone(), s.reason))
    }

    #[test]
    fn the_side_that_moved_from_the_base_wins() {
        let a = Some("A");
        let b = Some("B");
        // Nothing changed.
        assert_eq!(action(a, a, a), None);
        assert_eq!(one(a, a, a).in_sync, 1);
        // Played here: upload, if the bucket still has A.
        assert_eq!(
            action(b, a, a),
            Some((
                Action::Upload(Cond::Matches(md5("A").hex())),
                Reason::Changed
            ))
        );
        // Played elsewhere: download.
        assert_eq!(
            action(a, b, a),
            Some((
                Action::Download {
                    local: Some(local("A"))
                },
                Reason::ChangedThere
            ))
        );
        // Both played: the user decides.
        assert_eq!(
            action(b, Some("C"), a),
            Some((Action::Conflict, Reason::BothChanged))
        );
        // Both made the same change: in sync, just record it.
        assert_eq!(
            action(b, b, a),
            Some((Action::Record(entry("B")), Reason::Same))
        );
    }

    #[test]
    fn without_a_base_identical_files_match_and_different_ones_conflict() {
        let a = Some("A");
        assert!(matches!(
            action(a, a, None),
            Some((Action::Record(_), Reason::Same))
        ));
        assert_eq!(
            action(a, Some("B"), None),
            Some((Action::Conflict, Reason::NeverSynced))
        );
    }

    #[test]
    fn deletions_propagate_via_tombstones_and_expire() {
        // New on one side only: copied over.
        assert_eq!(
            action(Some("A"), None, None),
            Some((Action::Upload(Cond::Absent), Reason::New))
        );
        assert_eq!(
            action(None, Some("A"), None),
            Some((Action::Download { local: None }, Reason::NewThere))
        );
        // Deleted locally when remote is unchanged: write tombstone.
        assert_eq!(
            action(None, Some("A"), Some("A")),
            Some((
                Action::DeleteRemote(Cond::Matches(md5("A").hex())),
                Reason::Deleted
            ))
        );
        // Deleted locally while remote changed: conflict.
        let p = one(None, Some("B"), Some("A"));
        assert_eq!(p.steps[0].action, Action::Conflict);
        assert_eq!(
            p.clone().resolve(Prefer::Local).steps[0].action,
            Action::DeleteRemote(Cond::Matches(md5("B").hex()))
        );
        assert_eq!(
            p.resolve(Prefer::Remote).steps[0].action,
            Action::Download { local: None }
        );

        // Remote tombstone with unchanged local: delete local.
        let tomb = tombstone_object(Some(NOW));
        let remote: BTreeMap<_, _> = [(P.to_string(), tomb.clone())].into();
        let loc_a: BTreeMap<_, _> = [(P.to_string(), local("A"))].into();
        let mut base_a = Base::default();
        base_a.insert(P, entry("A"));
        assert_eq!(
            plan(&loc_a, &remote, &base_a, NOW).steps[0].action,
            Action::DeleteLocal { local: local("A") }
        );

        // Remote tombstone with modified local: conflict.
        let loc_b: BTreeMap<_, _> = [(P.to_string(), local("B"))].into();
        let p = plan(&loc_b, &remote, &base_a, NOW);
        assert_eq!(p.steps[0].action, Action::Conflict);
        assert_eq!(
            p.clone().resolve(Prefer::Local).steps[0].action,
            Action::Upload(Cond::Matches(tomb.etag.clone()))
        );
        assert_eq!(
            p.resolve(Prefer::Remote).steps[0].action,
            Action::DeleteLocal { local: local("B") }
        );

        // Recreated locally after seeing tombstone: upload over tombstone.
        let mut base_tomb = Base::default();
        base_tomb.insert(P, Entry::tombstone(&tomb.etag));
        assert_eq!(
            plan(&loc_b, &remote, &base_tomb, NOW).steps[0].action,
            Action::Upload(Cond::Matches(tomb.etag.clone()))
        );

        // Absent locally + fresh tombstone: already in sync once recorded.
        assert!(plan(&BTreeMap::new(), &remote, &base_tomb, NOW).steps.is_empty());

        // Expired tombstone + absent locally: GC it.
        let old_tomb: BTreeMap<_, _> =
            [(P.to_string(), tombstone_object(Some(NOW - TOMBSTONE_TTL_SECS)))].into();
        assert_eq!(
            plan(&BTreeMap::new(), &old_tomb, &base_tomb, NOW).steps[0].action,
            Action::GcTombstone
        );

        // Gone from both: forget it.
        let p = plan(&BTreeMap::new(), &BTreeMap::new(), &base_a, NOW);
        assert_eq!(p.forget, vec![P.to_string()]);
        assert!(p.steps.is_empty());
    }

    #[test]
    fn opaque_etags_are_only_compared_to_the_base() {
        // A multipart upload's ETag isn't the MD5.
        let opaque = |etag: &str| Object {
            etag: etag.into(),
            size: 1,
            modified: Some(NOW),
        };
        let local: BTreeMap<_, _> = [(P.to_string(), local("A"))].into();
        let mut base = Base::default();
        base.insert(P, Entry::new(md5("A"), 1, "abc-2"));
        assert_eq!(base.get(P).unwrap().etag.as_deref(), Some("abc-2"));
        // Unchanged on both sides.
        let r: BTreeMap<_, _> = [(P.to_string(), opaque("abc-2"))].into();
        let p = plan(&local, &r, &base, NOW);
        assert!(p.steps.is_empty() && p.in_sync == 1, "{p:?}");
        // Changed in the bucket.
        let r: BTreeMap<_, _> = [(P.to_string(), opaque("def-2"))].into();
        assert!(matches!(
            plan(&local, &r, &base, NOW).steps[0].action,
            Action::Download { .. }
        ));
    }

    #[test]
    fn resolving_picks_a_side_for_every_conflict() {
        let p = one(Some("B"), Some("C"), Some("A"));
        assert_eq!(p.conflicts().count(), 1);
        let l = p.clone().resolve(Prefer::Local);
        assert_eq!(
            l.steps[0].action,
            Action::Upload(Cond::Matches(md5("C").hex()))
        );
        let r = p.resolve(Prefer::Remote);
        assert_eq!(
            r.steps[0].action,
            Action::Download {
                local: Some(local("B"))
            }
        );
        assert_eq!(r.conflicts().count(), 0);
    }
}

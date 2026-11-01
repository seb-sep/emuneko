//! [`plan`]: what to do with each file, from the three views of it.

use std::collections::{BTreeMap, BTreeSet};

use super::{Base, Local, Md5, Object};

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
    /// The same on both sides already: just note it in the base.
    Record {
        local: Local,
        etag: String,
    },
    /// Changed on both sides; the user has to pick ([`Plan::resolve`]).
    Conflict,
}

/// Why, for messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Only here.
    New,
    /// Only in the bucket.
    NewThere,
    /// Changed here since the last sync.
    Changed,
    /// Changed in the bucket since the last sync.
    ChangedThere,
    /// The same here and in the bucket (with no base, or a stale one).
    Same,
    /// Changed on both sides since the last sync.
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

    /// Settle every conflict in favor of `prefer`: keep the file here
    /// (upload it over the object, if that's still the one listed) or the
    /// one in the bucket (download it).
    pub fn resolve(mut self, prefer: Prefer) -> Plan {
        for s in &mut self.steps {
            if s.action == Action::Conflict {
                s.action = match prefer {
                    Prefer::Local => Action::Upload(Cond::Matches(
                        s.remote
                            .as_ref()
                            .expect("a conflict has both sides")
                            .etag
                            .clone(),
                    )),
                    Prefer::Remote => Action::Download { local: s.local },
                };
            }
        }
        self
    }
}

/// What to do with every file, from the library (`local`), the bucket
/// (`remote`) and the last sync (`base`). Pure: no I/O.
pub fn plan(
    local: &BTreeMap<String, Local>,
    remote: &BTreeMap<String, Object>,
    base: &Base,
) -> Plan {
    let mut out = Plan::default();
    let paths: BTreeSet<&String> = local.keys().chain(remote.keys()).collect();
    for path in paths {
        let (l, r) = (local.get(path).copied(), remote.get(path));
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
            (None, Some(_)) => out
                .steps
                .push(step(Action::Download { local: None }, Reason::NewThere)),
            (Some(l), Some(r)) => {
                let b = base.get(path);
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
                            Action::Record {
                                local: l,
                                etag: r.etag.clone(),
                            },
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
    use super::super::Entry;
    use super::*;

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
        plan(&local, &remote, &base)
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
            Some((
                Action::Record {
                    local: local("B"),
                    etag: md5("B").hex()
                },
                Reason::Same
            ))
        );
    }

    #[test]
    fn without_a_base_identical_files_match_and_different_ones_conflict() {
        let a = Some("A");
        assert!(matches!(
            action(a, a, None),
            Some((Action::Record { .. }, Reason::Same))
        ));
        assert_eq!(
            action(a, Some("B"), None),
            Some((Action::Conflict, Reason::NeverSynced))
        );
    }

    #[test]
    fn a_file_on_one_side_is_copied_whatever_the_base_says() {
        // Deletions don't sync: a file deleted on one side comes back.
        for b in [None, Some("A"), Some("B")] {
            assert_eq!(
                action(Some("A"), None, b),
                Some((Action::Upload(Cond::Absent), Reason::New))
            );
            assert_eq!(
                action(None, Some("A"), b),
                Some((Action::Download { local: None }, Reason::NewThere))
            );
        }
        // Gone from both: forget it.
        let p = plan(&BTreeMap::new(), &BTreeMap::new(), &{
            let mut b = Base::default();
            b.insert(P, entry("A"));
            b
        });
        assert_eq!(p.forget, vec![P.to_string()]);
        assert!(p.steps.is_empty());
    }

    #[test]
    fn opaque_etags_are_only_compared_to_the_base() {
        // A multipart upload's ETag isn't the MD5.
        let opaque = |etag: &str| Object {
            etag: etag.into(),
            size: 1,
        };
        let local: BTreeMap<_, _> = [(P.to_string(), local("A"))].into();
        let mut base = Base::default();
        base.insert(P, Entry::new(md5("A"), 1, "abc-2"));
        assert_eq!(base.get(P).unwrap().etag.as_deref(), Some("abc-2"));
        // Unchanged on both sides.
        let r: BTreeMap<_, _> = [(P.to_string(), opaque("abc-2"))].into();
        let p = plan(&local, &r, &base);
        assert!(p.steps.is_empty() && p.in_sync == 1, "{p:?}");
        // Changed in the bucket.
        let r: BTreeMap<_, _> = [(P.to_string(), opaque("def-2"))].into();
        assert!(matches!(
            plan(&local, &r, &base).steps[0].action,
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

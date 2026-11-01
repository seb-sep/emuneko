//! `emuneko sync`: the library (`~/.emuneko/roms`) against the bucket in
//! `[sync]`. The deciding is `emuneko_core::sync`'s; this is the terminal
//! side: the folder ([`dir`]), the bucket over S3 ([`s3`]), the access key,
//! `~/.emuneko/sync.json` (the base) and what gets printed.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use rusty_s3::Credentials;
use serde::Deserialize;

use emuneko_core::saves::file::write_atomic;
use emuneko_core::sync::{self, Action, Base, Outcome, Plan, Prefer, Remote, Step};

use crate::config::{self, Config};
use crate::cores::consoles;
use crate::library;

pub mod dir;
mod listing;
pub mod s3;

/// Environment variables for the access key, which win over
/// `credentials.toml`.
pub const KEY_ID_VAR: &str = "EMUNEKO_SYNC_ACCESS_KEY_ID";
pub const SECRET_VAR: &str = "EMUNEKO_SYNC_SECRET_ACCESS_KEY";

pub const HELP: &str = "\
Compares every file under ~/.emuneko/roms/<console>/<game>/ (ROMs, saves,
game.toml) with the bucket set in the config's [sync] section, by content,
and copies whichever side changed since the last sync. Files only on one side
are copied over; deletions don't sync, so a file deleted on one side comes
back. If a file changed on both sides, nothing is copied until you rerun
with --prefer local or --prefer remote. ~/.emuneko/sync.json remembers the
last sync.

The access key (for R2: an API token's Access Key ID and Secret Access Key)
comes from EMUNEKO_SYNC_ACCESS_KEY_ID and EMUNEKO_SYNC_SECRET_ACCESS_KEY, or
else ~/.emuneko/credentials.toml (keep it private: chmod 600):

  [sync]
  access_key_id = \"...\"
  secret_access_key = \"...\"";

/// Which side wins conflicts.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub enum Side {
    /// Keep the files here (upload them over the bucket's).
    Local,
    /// Keep the bucket's files (download them over the ones here).
    Remote,
}

#[derive(clap::Args, Debug)]
pub struct SyncCmd {
    /// Show what would be copied, and any conflicts, without copying
    /// anything.
    #[arg(short = 'n', long)]
    dry_run: bool,

    /// Settle every conflict (a file changed both here and in the bucket)
    /// by keeping this side's copy.
    #[arg(long, value_name = "SIDE")]
    prefer: Option<Side>,

    /// Config file to use instead of ~/.emuneko/config.toml.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

/// `[sync]` with the defaults filled in.
struct Settings {
    endpoint: String,
    bucket: String,
    prefix: String,
    region: String,
}

fn settings(cfg: &Config, path: Option<&Path>) -> Result<Settings> {
    let s = cfg.sync();
    let get = |v: &Option<(String, usize)>| v.as_ref().map(|(s, _)| s.clone());
    let (Some(endpoint), Some(bucket)) = (get(&s.endpoint), get(&s.bucket)) else {
        let file = path.map_or("~/.emuneko/config.toml".into(), |p| p.display().to_string());
        bail!(
            "sync isn't set up: add a [sync] section with `endpoint` and `bucket` to {file} \
             (`emuneko config guide` explains them)"
        );
    };
    Ok(Settings {
        endpoint,
        bucket,
        prefix: get(&s.prefix).unwrap_or_default(),
        region: get(&s.region).unwrap_or_else(|| "auto".into()),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsFile {
    sync: KeyPair,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyPair {
    access_key_id: String,
    secret_access_key: String,
}

/// The access key: from the environment, else `credentials.toml` in
/// `home`.
fn credentials(home: &Path) -> Result<Credentials> {
    let var = |n| std::env::var(n).ok().filter(|v: &String| !v.is_empty());
    match (var(KEY_ID_VAR), var(SECRET_VAR)) {
        (Some(id), Some(secret)) => return Ok(Credentials::new(id, secret)),
        (None, None) => {}
        _ => bail!("set both {KEY_ID_VAR} and {SECRET_VAR}, or neither"),
    }
    let path = home.join("credentials.toml");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(
            "no access key for sync: set {KEY_ID_VAR} and {SECRET_VAR}, or write {} \
             (see `emuneko sync --help`)",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = fs::metadata(&path)
            && m.permissions().mode() & 0o077 != 0
        {
            eprintln!(
                "warning: other users can read {}; `chmod 600` it",
                path.display()
            );
        }
    }
    let f: CredentialsFile =
        toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    Ok(Credentials::new(
        f.sync.access_key_id,
        f.sync.secret_access_key,
    ))
}

pub fn run(cmd: SyncCmd) -> Result<ExitCode> {
    let (cfg, cfg_path) = Config::load(cmd.config.as_deref())?;
    cfg.check(consoles())?;
    let s = settings(&cfg, cfg_path.as_deref())?;
    let home = config::home_dir().context("$HOME isn't set, so there's no ~/.emuneko")?;
    let creds = credentials(&home)?;
    let mut remote = s3::S3::new(&s.endpoint, &s.bucket, &s.prefix, &s.region, creds)?;
    let lib = library::Library::open()?;
    let files = dir::Dir::new(lib.root());
    sync_with(&files, &mut remote, &home.join("sync.json"), &cmd)
}

/// Everything after the setup, for any [`Remote`] (tests use a local S3
/// server or memory).
fn sync_with(
    files: &dir::Dir,
    remote: &mut dyn Remote,
    state: &Path,
    cmd: &SyncCmd,
) -> Result<ExitCode> {
    let location = remote.location();
    let text = match fs::read_to_string(state) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", state.display())),
    };
    let loaded = Base::load(text.as_deref(), &location)
        .with_context(|| format!("in {}", state.display()))?;
    if let Some(old) = &loaded.other_remote {
        println!(
            "{} was for {old}; starting over for {location} (files that match count as synced)",
            state.display()
        );
    }
    let mut base = loaded.base;

    println!("Syncing {} with {location}", files.path("").display());
    let local = sync::scan(files)?;
    let listed = sync::listing(remote)?;
    let mut plan = sync::plan(&local, &listed, &base);
    if let Some(side) = cmd.prefer {
        plan = plan.resolve(match side {
            Side::Local => Prefer::Local,
            Side::Remote => Prefer::Remote,
        });
    }

    let conflicts: Vec<&Step> = plan.conflicts().collect();
    if !conflicts.is_empty() || cmd.dry_run {
        for step in &plan.steps {
            print_step(step, files, None);
        }
        summary(&plan, cmd.dry_run);
        if conflicts.is_empty() {
            return Ok(ExitCode::SUCCESS);
        }
        let n = conflicts.len();
        eprintln!(
            "\n{n} file{} changed both here and in the bucket, so nothing was copied. \
             Rerun with --prefer local to keep the copies here, or --prefer remote to \
             keep the bucket's.",
            if n == 1 { "" } else { "s" }
        );
        return Ok(ExitCode::FAILURE);
    }

    let failed = sync::apply(&plan, files, remote, &mut base, |step, outcome| {
        print_step(step, files, Some(outcome));
    })?;
    // Even after failures: what did go through is recorded.
    write_atomic(state, base.to_json(&location).as_bytes())
        .with_context(|| format!("writing {}", state.display()))?;
    summary(&plan, false);
    if failed > 0 {
        eprintln!("{failed} failed; the rest went through. Sync again to retry.");
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// One step's line: what, which file, why (and how it went).
fn print_step(step: &Step, files: &dir::Dir, outcome: Option<&Outcome>) {
    let verb = match step.action {
        Action::Upload(_) => "upload",
        Action::Download { .. } => "download",
        Action::Record { .. } => "same",
        Action::Conflict => "CONFLICT",
    };
    let line = format!("  {verb:9} {}  ({})", step.path, step.reason.describe());
    match outcome {
        Some(Outcome::Failed(e)) => eprintln!("{line}\n            failed: {e:#}"),
        _ => println!("{line}"),
    }
    if step.action == Action::Conflict {
        let here = step.local.map(|l| {
            let when = fs::metadata(files.path(&step.path))
                .and_then(|m| m.modified())
                .map(|t| format!(", modified {}", library::ago(t)))
                .unwrap_or_default();
            format!("{}{when}", library::size(l.size))
        });
        let there = step.remote.as_ref().map(|r| library::size(r.size));
        println!(
            "            here: {}; bucket: {}",
            here.unwrap_or_default(),
            there.unwrap_or_default()
        );
    }
}

fn summary(plan: &Plan, dry_run: bool) {
    let count = |f: fn(&Action) -> bool| plan.steps.iter().filter(|s| f(&s.action)).count();
    let up = count(|a| matches!(a, Action::Upload(_)));
    let down = count(|a| matches!(a, Action::Download { .. }));
    let same = count(|a| matches!(a, Action::Record { .. }));
    let total = plan.steps.len() + plan.in_sync;
    let lead = if dry_run { "Would upload" } else { "Uploaded" };
    let down_word = if dry_run { "download" } else { "downloaded" };
    if up + down == 0 && plan.conflicts().count() == 0 {
        println!(
            "Everything is in sync ({total} file{}).",
            if total == 1 { "" } else { "s" }
        );
        return;
    }
    println!(
        "{lead} {up}, {down_word} {down}; {} already in sync.",
        plan.in_sync + same
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("emuneko-sync-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn cmd(prefer: Option<Side>, dry_run: bool) -> SyncCmd {
        SyncCmd {
            dry_run,
            prefer,
            config: None,
        }
    }

    /// Two libraries and their sync.json files against one bucket.
    fn round_trip(remote: &mut dyn Remote, name: &str) {
        let root = tmp(name);
        let (a, b) = (dir::Dir::new(root.join("a")), dir::Dir::new(root.join("b")));
        let (sa, sb) = (root.join("a.json"), root.join("b.json"));
        use emuneko_core::sync::Files;
        a.write("gba/Zelda (USA)/zelda.gba", b"rom").unwrap();
        a.write("gba/Zelda (USA)/zelda.sav", b"day 1").unwrap();
        a.write("gba/Zelda (USA)/zelda.sav.tmp", b"half").unwrap();

        // A dry run copies nothing.
        assert_eq!(
            sync_with(&a, remote, &sa, &cmd(None, true)).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!sa.exists());
        assert!(sync::listing(remote).unwrap().is_empty());

        assert_eq!(
            sync_with(&a, remote, &sa, &cmd(None, false)).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(sync::listing(remote).unwrap().len(), 2, "not the .tmp");
        assert_eq!(
            sync_with(&b, remote, &sb, &cmd(None, false)).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            b.read("gba/Zelda (USA)/zelda.sav").unwrap().as_deref(),
            Some(&b"day 1"[..])
        );

        // Play on b; a gets it.
        b.write("gba/Zelda (USA)/zelda.sav", b"day 2").unwrap();
        sync_with(&b, remote, &sb, &cmd(None, false)).unwrap();
        sync_with(&a, remote, &sa, &cmd(None, false)).unwrap();
        assert_eq!(
            a.read("gba/Zelda (USA)/zelda.sav").unwrap().as_deref(),
            Some(&b"day 2"[..])
        );

        // Play on both: stops, then --prefer settles it.
        a.write("gba/Zelda (USA)/zelda.sav", b"a").unwrap();
        b.write("gba/Zelda (USA)/zelda.sav", b"b").unwrap();
        sync_with(&b, remote, &sb, &cmd(None, false)).unwrap();
        assert_eq!(
            sync_with(&a, remote, &sa, &cmd(None, false)).unwrap(),
            ExitCode::FAILURE
        );
        assert_eq!(
            a.read("gba/Zelda (USA)/zelda.sav").unwrap().as_deref(),
            Some(&b"a"[..])
        );
        sync_with(&a, remote, &sa, &cmd(Some(Side::Remote), false)).unwrap();
        assert_eq!(
            a.read("gba/Zelda (USA)/zelda.sav").unwrap().as_deref(),
            Some(&b"b"[..])
        );

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sa).unwrap()).unwrap();
        assert_eq!(json["remote"], remote.location());
        assert_eq!(
            json["roms"]["gba"]["Zelda (USA)"]["zelda.sav"]["md5"],
            emuneko_core::sync::Md5::of(b"b").hex()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn syncs_two_libraries_through_memory() {
        round_trip(
            &mut emuneko_core::sync::memory::MemoryRemote::default(),
            "memory",
        );
    }

    /// Against a real S3 server, when one is given:
    /// `EMUNEKO_TEST_S3=http://127.0.0.1:9000/bucket` with the access key
    /// in `EMUNEKO_SYNC_ACCESS_KEY_ID`/`EMUNEKO_SYNC_SECRET_ACCESS_KEY`
    /// (and `EMUNEKO_TEST_S3_REGION`, default `auto`). Each run uses a
    /// fresh prefix in the bucket.
    #[test]
    fn syncs_two_libraries_through_s3() {
        let Ok(url) = std::env::var("EMUNEKO_TEST_S3") else {
            eprintln!("skipped: EMUNEKO_TEST_S3 isn't set");
            return;
        };
        let (endpoint, bucket) = url
            .trim_end_matches('/')
            .rsplit_once('/')
            .expect("URL/bucket");
        let region = std::env::var("EMUNEKO_TEST_S3_REGION").unwrap_or_else(|_| "auto".into());
        let creds = Credentials::new(
            std::env::var(KEY_ID_VAR).unwrap(),
            std::env::var(SECRET_VAR).unwrap(),
        );
        let prefix = format!(
            "emuneko-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        );
        let mut s3 = s3::S3::new(endpoint, bucket, &prefix, &region, creds.clone()).unwrap();

        // The store's conditional writes, which everything relies on.
        use emuneko_core::sync::{Cond, Md5, Put};
        let p = "gba/Race/race.sav";
        let one = Md5::of(b"one");
        let Put::Stored { etag } = s3.put(p, b"one", one, &Cond::Absent).unwrap() else {
            panic!("first put refused");
        };
        assert_eq!(
            Md5::from_etag(&etag),
            Some(one),
            "single-PUT ETag is the MD5"
        );
        assert_eq!(s3.put(p, b"one", one, &Cond::Absent).unwrap(), Put::Changed);
        let two = Md5::of(b"two");
        assert_eq!(
            s3.put(p, b"two", two, &Cond::Matches("0".repeat(32)))
                .unwrap(),
            Put::Changed
        );
        assert!(matches!(
            s3.put(p, b"two", two, &Cond::Matches(etag)).unwrap(),
            Put::Stored { .. }
        ));
        assert_eq!(s3.get(p).unwrap().0, b"two");
        // A body that doesn't match its Content-MD5 is refused.
        assert!(
            s3.put("gba/Race/bad.sav", b"two", one, &Cond::Absent)
                .is_err()
        );

        let mut fresh =
            s3::S3::new(endpoint, bucket, &format!("{prefix}-sync"), &region, creds).unwrap();
        round_trip(&mut fresh, "s3");
    }
}

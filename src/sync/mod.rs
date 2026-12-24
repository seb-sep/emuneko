//! `emuneko sync`: the library (`~/.emuneko/roms`) against the bucket in
//! `[sync]`. The deciding is `emuneko_core::sync`'s; this is the terminal
//! side: the folder ([`dir`]), the bucket over S3 ([`s3`]), the access key,
//! `~/.emuneko/sync.json` (the base) and what gets printed.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use emuneko_core::saves::file::write_atomic;
use emuneko_core::sync::{self, Action, Base, Outcome, Plan, Prefer, Remote, Step};

use crate::config::{self, Config};
use crate::cores::consoles;
use crate::library;

pub mod dir;
pub mod keys;
mod listing;
pub mod s3;
mod sigv4;

pub const HELP: &str = "\
Compares every file under ~/.emuneko/roms/<console>/<game>/ (ROMs, saves,
snapshots, game.toml) with the bucket set in the config's [sync] section, by
content, and copies whichever side changed since the last sync. Files deleted
after syncing are replaced in the bucket by a small delete marker (tombstone)
so other machines delete them too; markers older than 30 days are
garbage-collected during sync. If a file changed on both sides (including
deleted on one side and modified on the other), nothing is copied until you
rerun with --prefer local or --prefer remote. ~/.emuneko/sync.json remembers
the last sync.

The access key comes from EMUNEKO_SYNC_ACCESS_KEY_ID and
EMUNEKO_SYNC_SECRET_ACCESS_KEY if they're set, and otherwise from where
sync.credentials says:

  file (the default)  ~/.emuneko/credentials.toml (keep it private: chmod 600):
                        [sync]
                        access_key_id = \"...\"
                        secret_access_key = \"...\"
  command             what sync.credentials_command prints, as for the AWS
                      CLI's credential_process; e.g.
                        aws configure export-credentials --profile r2 --format process
  wrangler            R2 only, with no key stored: after `wrangler login`,
                      Cloudflare trades your login for an hour's key to the
                      bucket, cut from the R2 API token whose Access Key ID
                      is sync.r2_token_id (its secret isn't needed).

`emuneko config guide` has the details.";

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

pub fn run(cmd: SyncCmd) -> Result<ExitCode> {
    Ok(run_inner(cmd)?.0)
}

/// Run a normal sync (no dry-run, no `--prefer`) and return both its exit code
/// and the one-line summary for the launcher footer.
pub fn run_summary(config: Option<&Path>) -> Result<(ExitCode, String)> {
    run_inner(SyncCmd {
        dry_run: false,
        prefer: None,
        config: config.map(Path::to_path_buf),
    })
}

fn run_inner(cmd: SyncCmd) -> Result<(ExitCode, String)> {
    let (cfg, cfg_path) = Config::load(cmd.config.as_deref())?;
    cfg.check(consoles())?;
    let s = settings(&cfg, cfg_path.as_deref())?;
    let home = config::home_dir().context("$HOME isn't set, so there's no ~/.emuneko")?;
    let keys = keys::source(&cfg, &home, &s.bucket, &s3::root(&s.prefix))?;
    let mut remote = s3::S3::new(&s.endpoint, &s.bucket, &s.prefix, &s.region, keys)?;
    let lib = library::Library::open()?;
    let files = dir::Dir::with_cache(lib.root(), home.join("sync-md5.json"));
    sync_with(&files, &mut remote, &home.join("sync.json"), &cmd)
}

/// Everything after the setup, for any [`Remote`] (tests use a local S3
/// server or memory).
fn sync_with(
    files: &dir::Dir,
    remote: &mut dyn Remote,
    state: &Path,
    cmd: &SyncCmd,
) -> Result<(ExitCode, String)> {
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

    // A bucket this machine hasn't synced with: make sure it does what
    // sync relies on before trusting it with saves. Not on every sync.
    if text.is_none() || loaded.other_remote.is_some() {
        if cmd.dry_run {
            println!(
                "First sync with {location}: a real sync checks first that the bucket \
                 supports what sync needs."
            );
        } else {
            check_remote(remote, &location)?;
            // Stamped now, so a sync that stops at a conflict doesn't check
            // again.
            write_atomic(state, base.to_json(&location).as_bytes())
                .with_context(|| format!("writing {}", state.display()))?;
        }
    }

    println!("Syncing {} with {location}", files.path("").display());
    let local = sync::scan(files)?;
    let listed = sync::listing(remote)?;
    let now = jiff::Timestamp::now().as_second();
    let mut plan = sync::plan(&local, &listed, &base, now);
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
        let line = summary_line(&plan, cmd.dry_run);
        println!("{line}");
        if conflicts.is_empty() {
            return Ok((ExitCode::SUCCESS, line));
        }
        let n = conflicts.len();
        eprintln!(
            "\n{n} file{} changed both here and in the bucket, so nothing was copied. \
             Rerun with --prefer local to keep the copies here, or --prefer remote to \
             keep the bucket's.",
            if n == 1 { "" } else { "s" }
        );
        return Ok((
            ExitCode::FAILURE,
            format!(
                "sync: {n} conflict{} — run `emuneko sync --prefer local|remote`",
                if n == 1 { "" } else { "s" }
            ),
        ));
    }

    let failed = sync::apply(&plan, files, remote, &mut base, |step, outcome| {
        print_step(step, files, Some(outcome));
    })?;
    // Even after failures: what did go through is recorded.
    write_atomic(state, base.to_json(&location).as_bytes())
        .with_context(|| format!("writing {}", state.display()))?;
    let line = summary_line(&plan, false);
    println!("{line}");
    if failed > 0 {
        eprintln!("{failed} failed; the rest went through. Sync again to retry.");
        return Ok((
            ExitCode::FAILURE,
            format!("sync: {failed} failed; press s to retry"),
        ));
    }
    Ok((ExitCode::SUCCESS, line))
}

/// [`sync::check::check`], printed; an error if sync mustn't go on.
fn check_remote(remote: &mut dyn Remote, location: &str) -> Result<()> {
    {
        use std::io::Write as _;
        print!("First sync with {location}: checking that it supports what sync needs... ");
        let _ = std::io::stdout().flush();
    }
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    );
    let problems = match sync::check::check(remote, &nonce) {
        Ok(c) => c.problems(),
        Err(e) => {
            println!("failed");
            return Err(e.context("checking the bucket"));
        }
    };
    println!(
        "{}",
        if !problems.fatal.is_empty() {
            "it doesn't"
        } else if problems.warnings.is_empty() {
            "ok"
        } else {
            "mostly"
        }
    );
    for w in &problems.warnings {
        eprintln!("warning: {w}");
    }
    if !problems.fatal.is_empty() {
        let list: Vec<String> = problems.fatal.iter().map(|f| format!("  - {f}")).collect();
        bail!(
            "not syncing with {location}, because it isn't safe:\n{}\nNothing was copied. \
             (This is checked the first time this machine syncs with a bucket.)",
            list.join("\n")
        );
    }
    Ok(())
}

/// One step's line: what, which file, why (and how it went).
fn print_step(step: &Step, files: &dir::Dir, outcome: Option<&Outcome>) {
    let verb = match step.action {
        Action::Upload(_) => "upload",
        Action::Download { .. } => "download",
        Action::DeleteLocal { .. } | Action::DeleteRemote(_) => "delete",
        Action::GcTombstone => "gc",
        Action::Record(_) => "same",
        Action::Conflict => "CONFLICT",
    };
    let line = format!("  {verb:9} {}  ({})", step.path, step.reason.describe());
    match outcome {
        Some(Outcome::Failed(e)) => eprintln!("{line}\n            failed: {e:#}"),
        _ => println!("{line}"),
    }
    if step.action == Action::Conflict {
        let here = match step.local {
            Some(l) => {
                let when = fs::metadata(files.path(&step.path))
                    .and_then(|m| m.modified())
                    .map(|t| format!(", modified {}", library::ago(t)))
                    .unwrap_or_default();
                format!("{}{when}", library::size(l.size))
            }
            None => "deleted".into(),
        };
        let there = match step.remote.as_ref() {
            Some(r) if r.is_tombstone() => "deleted".into(),
            Some(r) => library::size(r.size),
            None => String::new(),
        };
        println!("            here: {here}; bucket: {there}");
    }
}

fn summary_line(plan: &Plan, dry_run: bool) -> String {
    let count = |f: fn(&Action) -> bool| plan.steps.iter().filter(|s| f(&s.action)).count();
    let up = count(|a| matches!(a, Action::Upload(_)));
    let down = count(|a| matches!(a, Action::Download { .. }));
    let del = count(|a| matches!(a, Action::DeleteLocal { .. } | Action::DeleteRemote(_)));
    let gc = count(|a| matches!(a, Action::GcTombstone));
    let same = count(|a| matches!(a, Action::Record(_)));
    let total = plan.in_sync + up + down + same;
    if up + down + del + gc == 0 && plan.conflicts().count() == 0 {
        return format!(
            "Everything is in sync ({total} file{}).",
            if total == 1 { "" } else { "s" }
        );
    }
    let mut parts = Vec::new();
    let lead = if dry_run { "Would " } else { "" };
    if dry_run {
        parts.push(format!("{lead}upload {up}"));
        parts.push(format!("download {down}"));
        if del > 0 {
            parts.push(format!("delete {del}"));
        }
        if gc > 0 {
            parts.push(format!("gc {gc}"));
        }
    } else {
        parts.push(format!("Uploaded {up}"));
        parts.push(format!("downloaded {down}"));
        if del > 0 {
            parts.push(format!("deleted {del}"));
        }
        if gc > 0 {
            parts.push(format!("gc'd {gc}"));
        }
    }
    format!("{}; {} already in sync.", parts.join(", "), plan.in_sync + same)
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
            sync_with(&a, remote, &sa, &cmd(None, true)).unwrap().0,
            ExitCode::SUCCESS
        );
        assert!(!sa.exists());
        assert!(sync::listing(remote).unwrap().is_empty());

        assert_eq!(
            sync_with(&a, remote, &sa, &cmd(None, false)).unwrap().0,
            ExitCode::SUCCESS
        );
        assert_eq!(sync::listing(remote).unwrap().len(), 2, "not the .tmp");
        assert_eq!(
            sync_with(&b, remote, &sb, &cmd(None, false)).unwrap().0,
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
            sync_with(&a, remote, &sa, &cmd(None, false)).unwrap().0,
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

        // Delete a synced snapshot on a; b deletes its copy and the emptied snapshots/ folder.
        let snap = "gba/Zelda (USA)/snapshots/2026-11-07T15-04-05Z.ens";
        a.write(snap, b"snap").unwrap();
        sync_with(&a, remote, &sa, &cmd(None, false)).unwrap();
        sync_with(&b, remote, &sb, &cmd(None, false)).unwrap();
        assert_eq!(b.read(snap).unwrap().as_deref(), Some(&b"snap"[..]));
        a.delete(snap).unwrap();
        sync_with(&a, remote, &sa, &cmd(None, false)).unwrap();
        sync_with(&b, remote, &sb, &cmd(None, false)).unwrap();
        assert_eq!(b.read(snap).unwrap(), None);
        assert!(!b.path("gba/Zelda (USA)/snapshots").exists());

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sa).unwrap()).unwrap();
        assert_eq!(json["remote"], remote.location());
        assert_eq!(
            json["roms"]["gba"]["Zelda (USA)"]["zelda.sav"]["md5"],
            emuneko_core::sync::Md5::of(b"b").hex()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// Nothing under the check's scratch folder survives it.
    fn no_scratch(remote: &mut dyn Remote) {
        let left: Vec<String> = remote
            .list()
            .unwrap()
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| p.starts_with(sync::check::DIR))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn syncs_two_libraries_through_memory() {
        let mut r = emuneko_core::sync::memory::MemoryRemote::default();
        round_trip(&mut r, "memory");
        no_scratch(&mut r);
    }

    #[test]
    fn checks_the_bucket_only_when_it_is_new() {
        use emuneko_core::sync::Files;
        use emuneko_core::sync::memory::MemoryRemote;
        let root = tmp("check");
        let lib = dir::Dir::new(root.join("lib"));
        let state = root.join("sync.json");
        lib.write("nes/Demo/demo.sav", b"1").unwrap();

        // A bucket that overwrites regardless: refused, nothing copied,
        // no sync.json.
        let mut bad = MemoryRemote::default();
        bad.ignores_conditions = true;
        let e = sync_with(&lib, &mut bad, &state, &cmd(None, false)).unwrap_err();
        assert!(format!("{e:#}").contains("isn't safe"), "{e:#}");
        assert!(bad.objects.is_empty() && !state.exists());
        // A dry run doesn't check (it writes nothing).
        sync_with(&lib, &mut bad, &state, &cmd(None, true)).unwrap();
        assert!(bad.objects.is_empty());

        // A good one passes, and later syncs don't check again: the same
        // bucket going bad afterwards isn't noticed.
        let mut good = MemoryRemote::default();
        sync_with(&lib, &mut good, &state, &cmd(None, false)).unwrap();
        good.ignores_conditions = true;
        lib.write("nes/Demo/demo.sav", b"2").unwrap();
        assert_eq!(
            sync_with(&lib, &mut good, &state, &cmd(None, false)).unwrap().0,
            ExitCode::SUCCESS
        );
        // But a sync.json for another remote means a new bucket: checked.
        let json = fs::read_to_string(&state)
            .unwrap()
            .replace("\"memory\"", "\"elsewhere\"");
        fs::write(&state, json).unwrap();
        assert!(sync_with(&lib, &mut good, &state, &cmd(None, false)).is_err());
        no_scratch(&mut good);

        // A conflict on the first sync still records that the bucket was
        // checked.
        let state2 = root.join("sync2.json");
        let mut r = MemoryRemote::default();
        r.set("nes/Demo/demo.sav", "other");
        assert_eq!(
            sync_with(&lib, &mut r, &state2, &cmd(None, false)).unwrap().0,
            ExitCode::FAILURE
        );
        assert!(state2.exists());
        fs::remove_dir_all(&root).unwrap();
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
        let creds = rusty_s3::Credentials::new(
            std::env::var(keys::KEY_ID_VAR).unwrap(),
            std::env::var(keys::SECRET_VAR).unwrap(),
        );
        let prefix = format!(
            "emuneko-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        );
        let fixed = |c: &rusty_s3::Credentials| Box::new(keys::Fixed(c.clone()));
        let mut s3 = s3::S3::new(endpoint, bucket, &prefix, &region, fixed(&creds)).unwrap();

        // The store does everything sync relies on, and the check cleans
        // up after itself.
        let compat = emuneko_core::sync::check::check(&mut s3, "test").unwrap();
        assert_eq!(
            compat,
            emuneko_core::sync::check::Compat {
                md5_etags: true,
                refuses_existing: true,
                refuses_stale: true,
                checks_md5: true,
                left_behind: None,
            }
        );
        no_scratch(&mut s3);

        let mut fresh = s3::S3::new(
            endpoint,
            bucket,
            &format!("{prefix}-sync"),
            &region,
            fixed(&creds),
        )
        .unwrap();
        round_trip(&mut fresh, "s3");

        if std::env::var_os("EMUNEKO_TEST_S3_ANY_TOKEN").is_none() {
            eprintln!("skipped the session-token half: EMUNEKO_TEST_S3_ANY_TOKEN isn't set");
            return;
        }
        // Keys with session tokens, from the sources that hand them out.
        // The store must take any token with the real key (s3s-fs does:
        // it doesn't check them), since these are made up.
        let (id, secret) = (creds.key().to_owned(), creds.secret().to_owned());
        let id: &'static str = Box::leak(id.into_boxed_str());
        let secret: &'static str = Box::leak(secret.into_boxed_str());

        // wrangler: a fake wrangler login and a stand-in for Cloudflare's
        // temporary credentials API, handing out the store's key.
        let api = keys::tests::fake_temp_credentials("tok", id, secret);
        let p = format!("{prefix}-wrangler");
        let mut w = keys::tests::wrangler(
            api,
            &keys::tests::fake_wrangler(r#"{"type":"oauth","token":"tok"}"#),
            &s3::root(&p),
        );
        w.bucket = bucket.to_owned();
        let mut s3 = s3::S3::new(endpoint, bucket, &p, &region, Box::new(w)).unwrap();
        round_trip(&mut s3, "wrangler");

        // command: keys that run out in 30 s, inside the refresh margin, so
        // every request fetches again.
        let count = std::env::temp_dir().join(format!("{prefix}-count"));
        let expires = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(30);
        let cmd = format!(
            "echo x >> '{}'; echo '{{\"Version\":1,\"AccessKeyId\":\"{id}\",\
             \"SecretAccessKey\":\"{secret}\",\"SessionToken\":\"t\",\"Expiration\":\"{expires}\"}}'",
            count.display()
        );
        let mut s3 = s3::S3::new(
            endpoint,
            bucket,
            &format!("{prefix}-command"),
            &region,
            Box::new(keys::Command(cmd)),
        )
        .unwrap();
        let c = emuneko_core::sync::check::check(&mut s3, "test").unwrap();
        assert!(c.problems().fatal.is_empty() && c.left_behind.is_none());
        let fetched = fs::read_to_string(&count).unwrap().lines().count();
        fs::remove_file(&count).unwrap();
        assert!(fetched >= 6, "fetched {fetched} times");
    }
}

//! `emuneko update`: self-update from GitHub Releases.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

const DEFAULT_REPO: &str = "seb-sep/emuneko";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(clap::Args, Debug)]
pub struct UpdateCmd {
    /// Check whether a newer release is available without installing it.
    #[arg(long)]
    pub check: bool,
    /// Install a specific release tag (e.g. v0.1.0) instead of the latest.
    #[arg(long, value_name = "TAG")]
    pub version: Option<String>,
    /// Reinstall even if already running the target version.
    #[arg(long)]
    pub force: bool,
}

pub fn run(cmd: UpdateCmd) -> Result<ExitCode> {
    let repo = std::env::var("EMUNEKO_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_owned());
    let target = target_triple()?;

    let tag = match cmd.version {
        Some(v) => v,
        None => fetch_latest_tag(&repo)?,
    };

    let same = is_same_version(&tag, CURRENT_VERSION);
    if cmd.check {
        if same {
            println!("emuneko {CURRENT_VERSION} is up to date ({tag}).");
        } else {
            println!("Update available: {CURRENT_VERSION} -> {tag}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    if same && !cmd.force {
        println!("emuneko {CURRENT_VERSION} is already up to date (use --force to reinstall).");
        return Ok(ExitCode::SUCCESS);
    }

    let archive_name = format!("emuneko-{target}.tar.gz");
    let checksum_name = format!("{archive_name}.sha256");
    let base_url = format!("https://github.com/{repo}/releases/download/{tag}");

    eprintln!("Downloading {archive_name} ({tag})...");
    let agent = http_agent();
    let archive_bytes = download_bytes(&agent, &format!("{base_url}/{archive_name}"))?;
    let checksum_text = download_string(&agent, &format!("{base_url}/{checksum_name}"))?;

    let expected_hex = parse_sha256_file(&checksum_text, &archive_name)?;
    verify_sha256(&archive_bytes, &expected_hex)?;

    let exe = std::env::current_exe().context("locating current emuneko binary")?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let install_dir = exe
        .parent()
        .ok_or_else(|| anyhow!("current binary {} has no parent directory", exe.display()))?;

    let tmp_dir = make_temp_dir()?;
    let _cleanup = TempDirGuard(tmp_dir.clone());

    let archive_path = tmp_dir.join(&archive_name);
    fs::write(&archive_path, &archive_bytes)
        .with_context(|| format!("writing {}", archive_path.display()))?;

    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .args(["-C"])
        .arg(&tmp_dir)
        .status()
        .context("running `tar` to extract release archive")?;
    if !status.success() {
        bail!("`tar` failed while extracting {archive_name}");
    }

    let extracted = tmp_dir.join(format!("emuneko-{target}")).join("emuneko");
    if !extracted.is_file() {
        bail!(
            "release archive {archive_name} did not contain expected binary emuneko-{target}/emuneko"
        );
    }

    let staged = install_dir.join(format!(".emuneko.update.{}", std::process::id()));
    fs::copy(&extracted, &staged)
        .with_context(|| format!("staging updated binary at {}", staged.display()))?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("setting permissions on {}", staged.display()))?;
    fs::rename(&staged, &exe).with_context(|| {
        let _ = fs::remove_file(&staged);
        format!("replacing {}", exe.display())
    })?;

    println!("Updated emuneko {CURRENT_VERSION} -> {tag} ({})", exe.display());
    Ok(ExitCode::SUCCESS)
}

fn target_triple() -> Result<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Ok("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok("x86_64-unknown-linux-gnu")
    } else {
        bail!(
            "no prebuilt release for {} {}; update by rebuilding from source",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .user_agent(format!("emuneko/{CURRENT_VERSION}"))
        .build()
        .into()
}

/// Resolve the latest release tag by following the redirect from
/// `https://github.com/<repo>/releases/latest` (avoids GitHub API rate limits).
fn fetch_latest_tag(repo: &str) -> Result<String> {
    let url = format!("https://github.com/{repo}/releases/latest");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(format!("emuneko/{CURRENT_VERSION}"))
        .build()
        .into();
    let resp = agent
        .get(&url)
        .call()
        .with_context(|| format!("checking latest release at {url}"))?;
    let status = resp.status().as_u16();
    if !(300..400).contains(&status) {
        bail!("no published release found at {url} (HTTP {status})");
    }
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| anyhow!("missing redirect Location header from {url}"))?;
    parse_latest_tag_from_location(location)
}

fn parse_latest_tag_from_location(location: &str) -> Result<String> {
    let (_, tag) = location
        .rsplit_once("/releases/tag/")
        .ok_or_else(|| anyhow!("unexpected redirect URL for latest release: {location}"))?;
    let tag = tag.trim_end_matches('/');
    if tag.is_empty() {
        bail!("empty release tag in redirect URL: {location}");
    }
    Ok(tag.to_owned())
}

fn is_same_version(tag: &str, current: &str) -> bool {
    tag.trim().trim_start_matches('v') == current.trim().trim_start_matches('v')
}

fn download_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let resp = agent
        .get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    let mut buf = Vec::new();
    resp.into_body()
        .into_reader()
        .take(256 * 1024 * 1024)
        .read_to_end(&mut buf)
        .with_context(|| format!("reading response from {url}"))?;
    Ok(buf)
}

fn download_string(agent: &ureq::Agent, url: &str) -> Result<String> {
    let bytes = download_bytes(agent, url)?;
    String::from_utf8(bytes).with_context(|| format!("non-UTF-8 response from {url}"))
}

fn parse_sha256_file(contents: &str, expected_file: &str) -> Result<String> {
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let file = parts.next().map(|f| f.trim_start_matches('*'));
        if file.is_none() || file == Some(expected_file) {
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("invalid SHA-256 hash in checksum file: {hash}");
            }
            return Ok(hash.to_ascii_lowercase());
        }
    }
    bail!("checksum for {expected_file} not found in .sha256 file")
}

fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<()> {
    let digest = Sha256::digest(bytes);
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut actual, "{b:02x}");
    }
    if actual != expected_hex.to_ascii_lowercase() {
        bail!("SHA-256 mismatch: expected {expected_hex}, got {actual}");
    }
    Ok(())
}

fn make_temp_dir() -> Result<PathBuf> {
    let base = std::env::temp_dir();
    let dir = base.join(format!("emuneko-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latest_tag_from_github_redirect() {
        assert_eq!(
            parse_latest_tag_from_location(
                "https://github.com/seb-sep/emuneko/releases/tag/v0.2.1"
            )
            .unwrap(),
            "v0.2.1"
        );
        assert!(
            parse_latest_tag_from_location("https://github.com/seb-sep/emuneko/releases").is_err()
        );
    }

    #[test]
    fn compares_versions_with_or_without_v_prefix() {
        assert!(is_same_version("v0.1.0", "0.1.0"));
        assert!(is_same_version("0.1.0", "0.1.0"));
        assert!(!is_same_version("v0.2.0", "0.1.0"));
    }

    #[test]
    fn parses_and_verifies_sha256() {
        let payload = b"hello emuneko";
        let expected = "71625f2c09d97e29206be77b16a468d5b3e30286240343be5a7d6f5f94761616";
        // Compute actual digest to test parse + verify round-trip
        let digest = Sha256::digest(payload);
        let mut hex = String::new();
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        let line = format!("{hex}  emuneko-aarch64-apple-darwin.tar.gz\n");
        let parsed = parse_sha256_file(&line, "emuneko-aarch64-apple-darwin.tar.gz").unwrap();
        assert_eq!(parsed, hex);
        verify_sha256(payload, &parsed).unwrap();
        assert!(verify_sha256(payload, expected).is_err());
    }
}

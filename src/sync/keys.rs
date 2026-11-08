//! Where the bucket's access key comes from (`sync.credentials`).
//!
//! The S3 side only sees a [`KeySource`]: it asks for [`Keys`] when it has
//! none or they're about to run out, so short-lived ones (with a session
//! token) are fetched again mid-sync and long-lived ones once.
//!
//! - [`Fixed`]: the environment or `~/.emuneko/credentials.toml`.
//! - [`Command`]: whatever a command prints, as JSON for the AWS CLI's
//!   `credential_process`, so the key can live in the Keychain, 1Password,
//!   the AWS CLI's profiles or anything else with a CLI.
//! - [`Wrangler`]: R2 with nothing stored at all. Wrangler hands over the
//!   Cloudflare login (`wrangler auth token`), and Cloudflare's temporary
//!   credentials API trades it for an hour's key to this bucket and prefix,
//!   cut from an R2 API token of which only the ID is configured.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use rusty_s3::Credentials;
use serde::Deserialize;

use crate::config;

/// Environment variables for the access key, which win over everything.
pub const KEY_ID_VAR: &str = "EMUNEKO_SYNC_ACCESS_KEY_ID";
pub const SECRET_VAR: &str = "EMUNEKO_SYNC_SECRET_ACCESS_KEY";
/// Cloudflare's API, for tests to point at a stand-in.
pub const CLOUDFLARE_API_VAR: &str = "EMUNEKO_CLOUDFLARE_API";
const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";

/// How long [`Wrangler`]'s keys last: an hour, which is more than a sync
/// takes and little enough not to matter if one leaks.
const WRANGLER_TTL: Duration = Duration::from_secs(3600);

/// An access key, and when it stops working (`None`: not on its own).
#[derive(Clone, Debug)]
pub struct Keys {
    pub creds: Credentials,
    pub expires: Option<SystemTime>,
}

impl Keys {
    /// Whether to fetch new ones before a request: they're gone, or will be
    /// within `margin`.
    pub fn stale(&self, now: SystemTime, margin: Duration) -> bool {
        self.expires.is_some_and(|e| e <= now + margin)
    }
}

pub trait KeySource {
    fn fetch(&mut self) -> Result<Keys>;
}

/// The same key every time.
pub struct Fixed(pub Credentials);

impl KeySource for Fixed {
    fn fetch(&mut self) -> Result<Keys> {
        Ok(Keys {
            creds: self.0.clone(),
            expires: None,
        })
    }
}

/// Where the keys come from, for `cfg`'s `[sync]`; `home` is `~/.emuneko`
/// and `root` the key prefix everything goes under (`<prefix>/roms/`).
pub fn source(
    cfg: &config::Config,
    home: &Path,
    bucket: &str,
    root: &str,
) -> Result<Box<dyn KeySource>> {
    let var = |n| std::env::var(n).ok().filter(|v: &String| !v.is_empty());
    match (var(KEY_ID_VAR), var(SECRET_VAR)) {
        (Some(id), Some(secret)) => return Ok(Box::new(Fixed(Credentials::new(id, secret)))),
        (None, None) => {}
        _ => bail!("set both {KEY_ID_VAR} and {SECRET_VAR}, or neither"),
    }
    Ok(match cfg.sync_credentials()? {
        config::Credentials::File => Box::new(Fixed(from_file(home)?)),
        config::Credentials::Command(cmd) => Box::new(Command(cmd)),
        config::Credentials::Wrangler {
            wrangler,
            account,
            parent,
        } => Box::new(Wrangler {
            wrangler,
            account,
            parent,
            bucket: bucket.to_owned(),
            root: root.to_owned(),
            api: var(CLOUDFLARE_API_VAR).unwrap_or_else(|| CLOUDFLARE_API.into()),
        }),
    })
}

// --------------------------------------------------------------------------
// credentials.toml
// --------------------------------------------------------------------------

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

/// `credentials.toml` in `home`.
fn from_file(home: &Path) -> Result<Credentials> {
    let path = home.join("credentials.toml");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(
            "no access key for sync: write {}, set {KEY_ID_VAR} and {SECRET_VAR}, or set \
             sync.credentials to \"command\" or \"wrangler\" (see `emuneko sync --help`)",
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

// --------------------------------------------------------------------------
// Commands
// --------------------------------------------------------------------------

/// Run `cmd` with `sh -c`, its stderr shown (it may say why it failed or
/// ask for something), and return what it printed.
fn shell(what: &str, cmd: &str) -> Result<String> {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("running {what} ({cmd})"))?;
    if !out.status.success() {
        let hint = if out.status.code() == Some(127) {
            " (not found?)"
        } else {
            ""
        };
        bail!("{what} ({cmd}) failed: {}{hint}", out.status);
    }
    String::from_utf8(out.stdout).with_context(|| format!("{what} ({cmd}) printed non-UTF-8"))
}

/// The JSON object in `out`, skipping anything printed before it (banners).
fn json_in(out: &str) -> &str {
    out.find('{').map_or(out, |i| &out[i..])
}

/// `sync.credentials_command`: AWS `credential_process` output.
pub struct Command(pub String);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Process {
    version: u32,
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expiration: Option<String>,
}

/// What a `credential_process` command printed.
pub fn parse_process(out: &str) -> Result<Keys> {
    let p: Process = serde_json::from_str(json_in(out)).context(
        "expected JSON like {\"Version\": 1, \"AccessKeyId\": ..., \"SecretAccessKey\": ...}",
    )?;
    if p.version != 1 {
        bail!("\"Version\" is {}; only 1 is known", p.version);
    }
    let creds = match p.session_token.filter(|t| !t.is_empty()) {
        Some(t) => Credentials::new_with_token(p.access_key_id, p.secret_access_key, t),
        None => Credentials::new(p.access_key_id, p.secret_access_key),
    };
    let expires = p
        .expiration
        .map(|e| {
            e.parse::<jiff::Timestamp>()
                .map(SystemTime::from)
                .with_context(|| format!("\"Expiration\" {e:?} isn't an RFC 3339 time"))
        })
        .transpose()?;
    Ok(Keys { creds, expires })
}

impl KeySource for Command {
    fn fetch(&mut self) -> Result<Keys> {
        let out = shell("sync.credentials_command", &self.0)?;
        parse_process(&out).context("reading what sync.credentials_command printed")
    }
}

// --------------------------------------------------------------------------
// Wrangler
// --------------------------------------------------------------------------

/// `sync.credentials = "wrangler"`.
pub struct Wrangler {
    /// How to run it.
    pub wrangler: String,
    pub account: String,
    /// The R2 token's Access Key ID.
    pub parent: String,
    pub bucket: String,
    /// The keys only reach under this (`<prefix>/roms/`).
    pub root: String,
    pub api: String,
}

/// How Cloudflare is to know it's you.
#[derive(Debug, PartialEq, Eq)]
pub enum Login {
    /// A `wrangler login` OAuth token, or an API token.
    Bearer { token: String, oauth: bool },
    /// The global API key (`CLOUDFLARE_API_KEY` and `CLOUDFLARE_EMAIL`).
    Key { key: String, email: String },
}

#[derive(Deserialize)]
struct AuthToken {
    #[serde(rename = "type")]
    kind: String,
    token: Option<String>,
    key: Option<String>,
    email: Option<String>,
}

/// What `wrangler auth token --json` printed.
pub fn parse_auth_token(out: &str) -> Result<Login> {
    let t: AuthToken = serde_json::from_str(json_in(out))
        .context("expected JSON like {\"type\": \"oauth\", \"token\": ...}")?;
    let need = |v: Option<String>, f: &str| v.with_context(|| format!("no \"{f}\" in it"));
    Ok(match t.kind.as_str() {
        "oauth" | "api_token" => Login::Bearer {
            token: need(t.token, "token")?,
            oauth: t.kind == "oauth",
        },
        "api_key" => Login::Key {
            key: need(t.key, "key")?,
            email: need(t.email, "email")?,
        },
        k => bail!("unknown login type {k:?}"),
    })
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    errors: Vec<ApiError>,
    result: Option<TempKeys>,
}

#[derive(Deserialize)]
struct ApiError {
    code: Option<i64>,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TempKeys {
    access_key_id: String,
    secret_access_key: String,
    session_token: String,
}

/// The temporary credentials API's answer (`status` its HTTP status).
pub fn parse_temp_keys(status: u16, body: &str) -> Result<Credentials> {
    let e: Envelope = serde_json::from_str(body).map_err(|_| {
        let body: String = body.chars().take(200).collect();
        anyhow!("HTTP {status}, and not Cloudflare's JSON: {body:?}")
    })?;
    match e.result {
        Some(k) if e.success => Ok(Credentials::new_with_token(
            k.access_key_id,
            k.secret_access_key,
            k.session_token,
        )),
        _ => {
            let errors: Vec<String> = e
                .errors
                .iter()
                .map(|e| match e.code {
                    Some(c) => format!("{} (code {c})", e.message),
                    None => e.message.clone(),
                })
                .collect();
            if errors.is_empty() {
                bail!("HTTP {status}, with no error given")
            }
            bail!("HTTP {status}: {}", errors.join("; "))
        }
    }
}

impl Wrangler {
    fn login(&self) -> Result<Login> {
        let cmd = format!("{} auth token --json", self.wrangler);
        let out = shell("wrangler", &cmd).context(
            "getting your Cloudflare login from wrangler (is it installed, and have you run \
             `wrangler login`? sync.wrangler says how to run it)",
        )?;
        parse_auth_token(&out).context("reading `wrangler auth token --json`")
    }
}

impl KeySource for Wrangler {
    fn fetch(&mut self) -> Result<Keys> {
        let login = self.login()?;
        let url = format!(
            "{}/accounts/{}/r2/temp-access-credentials",
            self.api.trim_end_matches('/'),
            self.account
        );
        let body = serde_json::json!({
            "bucket": self.bucket,
            "parentAccessKeyId": self.parent,
            "permission": "object-read-write",
            "ttlSeconds": WRANGLER_TTL.as_secs(),
            "prefixes": [self.root],
        });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .build()
            .into();
        let req = agent.post(&url).header("content-type", "application/json");
        let req = match &login {
            Login::Bearer { token, .. } => req.header("authorization", format!("Bearer {token}")),
            Login::Key { key, email } => {
                req.header("x-auth-key", key).header("x-auth-email", email)
            }
        };
        let asked = SystemTime::now();
        let what = "asking Cloudflare for a key to the bucket";
        let mut resp = req
            .send(body.to_string())
            .with_context(|| format!("{what} ({url})"))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_to_string()
            .with_context(|| format!("{what}: reading the answer"))?;
        let creds = parse_temp_keys(status, &text).with_context(|| {
            let mut m = what.to_owned();
            if matches!(status, 401 | 403) {
                m.push_str(if matches!(login, Login::Bearer { oauth: true, .. }) {
                    " (Cloudflare refused wrangler's login for this. Check that \
                     sync.r2_token_id is the Access Key ID of an R2 token with Object \
                     Read & Write on this bucket, and that the token is still active; \
                     `wrangler login` again if the login has lapsed)"
                } else {
                    " (Cloudflare refused wrangler's credentials; check that \
                     sync.r2_token_id is the Access Key ID of an R2 token for this bucket)"
                });
            }
            m
        })?;
        Ok(Keys {
            creds,
            expires: Some(asked + WRANGLER_TTL),
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn reads_credential_process_json() {
        let k = parse_process(r#"{"Version": 1, "AccessKeyId": "id", "SecretAccessKey": "s"}"#)
            .unwrap();
        assert_eq!(
            (k.creds.key(), k.creds.secret(), k.creds.token()),
            ("id", "s", None)
        );
        assert!(k.expires.is_none());
        let k = parse_process(
            "banner\n{\"Version\": 1, \"AccessKeyId\": \"id\", \"SecretAccessKey\": \"s\", \
             \"SessionToken\": \"t\", \"Expiration\": \"2026-11-01T12:00:00Z\"}",
        )
        .unwrap();
        assert_eq!(k.creds.token(), Some("t"));
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_793_534_400);
        assert_eq!(k.expires, Some(at));
        assert!(!k.stale(at - Duration::from_secs(600), Duration::from_secs(120)));
        assert!(k.stale(at - Duration::from_secs(60), Duration::from_secs(120)));
        for bad in [
            r#"{"Version": 2, "AccessKeyId": "id", "SecretAccessKey": "s"}"#,
            r#"{"Version": 1, "AccessKeyId": "id"}"#,
            r#"{"Version": 1, "AccessKeyId": "i", "SecretAccessKey": "s", "Expiration": "soon"}"#,
            "hunter2",
        ] {
            assert!(parse_process(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_wrangler_auth_token() {
        assert_eq!(
            parse_auth_token(r#"{"type": "oauth", "token": "t"}"#).unwrap(),
            Login::Bearer {
                token: "t".into(),
                oauth: true
            }
        );
        assert_eq!(
            parse_auth_token(r#"{"type": "api_token", "token": "t"}"#).unwrap(),
            Login::Bearer {
                token: "t".into(),
                oauth: false
            }
        );
        assert_eq!(
            parse_auth_token(r#"{"type": "api_key", "key": "k", "email": "e@x"}"#).unwrap(),
            Login::Key {
                key: "k".into(),
                email: "e@x".into()
            }
        );
        assert!(parse_auth_token(r#"{"type": "oauth"}"#).is_err());
        assert!(parse_auth_token(r#"{"type": "magic", "token": "t"}"#).is_err());
    }

    #[test]
    fn reads_cloudflare_answers() {
        let ok = r#"{"success": true, "errors": [], "messages": [],
            "result": {"accessKeyId": "a", "secretAccessKey": "s", "sessionToken": "t"}}"#;
        let c = parse_temp_keys(200, ok).unwrap();
        assert_eq!((c.key(), c.secret(), c.token()), ("a", "s", Some("t")));
        let e = parse_temp_keys(
            403,
            r#"{"success": false, "errors": [{"code": 10000, "message": "Authentication error"}], "result": null}"#,
        )
        .unwrap_err();
        assert_eq!(e.to_string(), "HTTP 403: Authentication error (code 10000)");
        let e = parse_temp_keys(502, "<html>bad gateway</html>").unwrap_err();
        assert!(e.to_string().starts_with("HTTP 502, and not"), "{e}");
    }

    /// A stand-in for Cloudflare's API: answers each request with what
    /// `answer` makes of its path, headers and body.
    pub fn fake_cloudflare(
        answer: impl Fn(&str, &[(String, String)], &str) -> (u16, String) + Send + 'static,
    ) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/client/v4", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or("").to_owned();
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
                }
                let len: usize = headers
                    .iter()
                    .find(|(k, _)| k == "content-length")
                    .map_or(0, |(_, v)| v.parse().unwrap());
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let (status, text) = answer(&path, &headers, &String::from_utf8(body).unwrap());
                write!(
                    s,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        });
        url
    }

    /// The temporary credentials API as Cloudflare documents it, handing
    /// out `key`/`secret` with a session token to bearer `token`.
    pub fn fake_temp_credentials(
        token: &'static str,
        key: &'static str,
        secret: &'static str,
    ) -> String {
        fake_cloudflare(move |path, headers, body| {
            let auth = headers.iter().find(|(k, _)| k == "authorization");
            if auth.map(|(_, v)| v.as_str()) != Some(&format!("Bearer {token}")) {
                return (
                    403,
                    r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}],"result":null}"#.into(),
                );
            }
            let b: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(path, "/client/v4/accounts/acct/r2/temp-access-credentials");
            assert_eq!(b["parentAccessKeyId"], "parent");
            assert_eq!(b["permission"], "object-read-write");
            assert_eq!(b["ttlSeconds"], 3600);
            let r = serde_json::json!({"success": true, "errors": [], "messages": [], "result": {
                "accessKeyId": key, "secretAccessKey": secret,
                "sessionToken": format!("session-for-{}-{}", b["bucket"].as_str().unwrap(),
                    b["prefixes"][0].as_str().unwrap()),
            }});
            (200, r.to_string())
        })
    }

    pub fn wrangler(api: String, wrangler: &str, root: &str) -> Wrangler {
        Wrangler {
            wrangler: wrangler.into(),
            account: "acct".into(),
            parent: "parent".into(),
            bucket: "emu".into(),
            root: root.into(),
            api,
        }
    }

    /// A fake `wrangler` printing `json` for `auth token --json`.
    pub fn fake_wrangler(json: &str) -> String {
        format!(
            "f() {{ [ \"$*\" = 'auth token --json' ] || {{ echo \"unexpected: $*\" >&2; exit 2; }}; \
             echo '{json}'; }}; f"
        )
    }

    #[test]
    fn trades_wranglers_login_for_a_key() {
        let api = fake_temp_credentials("tok", "tmpkey", "tmpsecret");
        let mut w = wrangler(
            api.clone(),
            &fake_wrangler(r#"{"type":"oauth","token":"tok"}"#),
            "me/roms/",
        );
        let before = SystemTime::now();
        let k = w.fetch().unwrap();
        assert_eq!(
            (k.creds.key(), k.creds.secret(), k.creds.token()),
            ("tmpkey", "tmpsecret", Some("session-for-emu-me/roms/"))
        );
        let e = k.expires.unwrap();
        assert!(e >= before + WRANGLER_TTL && e <= SystemTime::now() + WRANGLER_TTL);

        // Refused: says what to check.
        let mut w = wrangler(
            api,
            &fake_wrangler(r#"{"type":"oauth","token":"nope"}"#),
            "roms/",
        );
        let e = format!("{:#}", w.fetch().unwrap_err());
        assert!(
            e.contains("refused wrangler's login") && e.contains("Authentication error"),
            "{e}"
        );

        // Not logged in / not installed: the command's failure, with a hint.
        let mut w = wrangler("http://127.0.0.1:1".into(), "false", "roms/");
        let e = format!("{:#}", w.fetch().unwrap_err());
        assert!(e.contains("wrangler login"), "{e}");
        let mut w = wrangler("http://127.0.0.1:1".into(), "/no/such/wrangler", "roms/");
        assert!(format!("{:#}", w.fetch().unwrap_err()).contains("not found?"));
    }

    #[test]
    fn runs_the_credentials_command() {
        let mut c = Command(
            r#"echo '{"Version":1,"AccessKeyId":"id","SecretAccessKey":"s","SessionToken":"t"}'"#
                .into(),
        );
        assert_eq!(c.fetch().unwrap().creds.token(), Some("t"));
        let e = format!("{:#}", Command("exit 3".into()).fetch().unwrap_err());
        assert!(
            e.contains("credentials_command") && e.contains("exit status: 3"),
            "{e}"
        );
        let e = format!("{:#}", Command("echo hunter2".into()).fetch().unwrap_err());
        assert!(e.contains("expected JSON"), "{e}");
    }
}

//! [`S3`]: the bucket, over the S3 API (R2, or any S3-compatible store).
//!
//! Requests are signed with rusty-s3 (presigned URLs, so the signature is
//! in the query and the conditional headers are signed too), except the
//! listing, signed in a header by `sigv4` (R2 won't take a session token in
//! a listing's query), and sent with
//! ureq: blocking, no async runtime. Each object is one `PUT`, so its ETag
//! is its MD5 (see `emuneko_core::sync`); `Content-MD5` makes the store
//! reject a body that arrives damaged.

use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine as _;
use std::cell::RefCell;
use std::time::SystemTime;

use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use ureq::http::{Response, StatusCode};

use super::keys::{KeySource, Keys};
use emuneko_core::sync::{Cond, Md5, Object, Put, Remote, bare_etag};

/// How long a signed request stays valid: long enough for a big ROM on a
/// slow link to start.
const EXPIRES: Duration = Duration::from_secs(15 * 60);

/// Largest object `get` will read (and so, in practice, upload): a CD image
/// is up to about 700 MB, and a game's discs are separate objects. Objects
/// are single-part uploads, which R2 takes up to 4.995 GiB. The whole object
/// is held in memory while it moves.
const MAX_OBJECT: u64 = 4 << 30;

/// Fetch new keys this long before the old ones run out, so none expires
/// between signing a request and the store checking it.
const KEY_MARGIN: Duration = Duration::from_secs(120);

pub struct S3 {
    agent: ureq::Agent,
    bucket: Bucket,
    /// Where keys come from, and the current ones.
    keys: RefCell<(Box<dyn KeySource>, Option<Keys>)>,
    /// Every key starts with this: `<prefix>/roms/` or `roms/`.
    root: String,
    location: String,
}

/// The key prefix the library goes under: `<prefix>/roms/`, or `roms/`.
pub fn root(prefix: &str) -> String {
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        "roms/".to_owned()
    } else {
        format!("{prefix}/roms/")
    }
}

impl S3 {
    /// The bucket `bucket` at `endpoint`, with the library under
    /// `<prefix>/roms/`.
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: &str,
        keys: Box<dyn KeySource>,
    ) -> Result<S3> {
        let url: url::Url = endpoint
            .parse()
            .with_context(|| format!("sync.endpoint {endpoint:?} isn't a URL"))?;
        // Path style (`endpoint/bucket/key`) works for R2 and for local
        // test servers, which have no per-bucket hostnames.
        let b = Bucket::new(url, UrlStyle::Path, bucket.to_owned(), region.to_owned())
            .with_context(|| format!("sync.endpoint {endpoint:?}"))?;
        let prefix = prefix.trim_matches('/');
        let root = root(prefix);
        let location = format!("{}{root}", b.base_url())
            .trim_end_matches('/')
            .to_owned();
        let agent = ureq::Agent::config_builder()
            // Status codes are answers here (412 is a conflict), not errors.
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .build()
            .into();
        Ok(S3 {
            agent,
            bucket: b,
            keys: RefCell::new((keys, None)),
            root,
            location,
        })
    }

    /// The keys to sign the next request with: the current ones, unless
    /// there are none yet or they're about to run out.
    fn creds(&self) -> Result<Credentials> {
        let mut k = self.keys.borrow_mut();
        let (source, current) = &mut *k;
        if let Some(c) = current
            && !c.stale(SystemTime::now(), KEY_MARGIN)
        {
            return Ok(c.creds.clone());
        }
        let fresh = source.fetch().context("getting the access key")?;
        let creds = fresh.creds.clone();
        *current = Some(fresh);
        Ok(creds)
    }

    fn key(&self, path: &str) -> String {
        format!("{}{path}", self.root)
    }

    fn send<T>(&self, what: &str, r: Result<T, ureq::Error>) -> Result<T> {
        r.with_context(|| format!("{what}: can't reach {}", self.bucket.base_url()))
    }
}

/// The body of an error response, boiled down to S3's `<Code>` and
/// `<Message>` when it has them.
fn failure(what: &str, mut resp: Response<ureq::Body>) -> anyhow::Error {
    let body = error_body(&mut resp);
    failure_with(what, resp.status(), &body)
}

fn error_body(resp: &mut Response<ureq::Body>) -> String {
    resp.body_mut()
        .with_config()
        .limit(64 << 10)
        .read_to_string()
        .unwrap_or_default()
}

/// The text of `<tag>` in an error body.
fn tag(body: &str, t: &str) -> Option<String> {
    let open = format!("<{t}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&format!("</{t}>"))? + start;
    Some(body[start..end].to_owned())
}

fn failure_with(what: &str, status: StatusCode, body: &str) -> anyhow::Error {
    let detail = match (tag(body, "Code"), tag(body, "Message")) {
        (Some(c), Some(m)) => format!("{c}: {m}"),
        (Some(c), None) => c,
        _ => body.trim().chars().take(300).collect(),
    };
    let hint = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            "\n(check the access key, and that it may read and write this bucket)"
        }
        _ => "",
    };
    anyhow::anyhow!("{what}: {status} {detail}{hint}")
}

impl S3 {
    /// The ETag of `key`, by a HEAD request.
    fn head(&self, key: &str) -> Result<String> {
        let creds = self.creds()?;
        let url = self.bucket.head_object(Some(&creds), key).sign(EXPIRES);
        let what = format!("checking {key}");
        let resp = self.send(&what, self.agent.head(url.as_str()).call())?;
        if resp.status() != StatusCode::OK {
            return Err(failure(&what, resp));
        }
        etag_of(&what, &resp)
    }
}

fn etag_of(what: &str, resp: &Response<ureq::Body>) -> Result<String> {
    let e = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .with_context(|| format!("{what}: the response has no ETag"))?;
    Ok(bare_etag(e).to_owned())
}

impl Remote for S3 {
    fn location(&self) -> String {
        self.location.clone()
    }

    fn list(&mut self) -> Result<Vec<(String, Object)>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let creds = self.creds()?;
            let mut query = vec![
                ("list-type", "2"),
                ("encoding-type", "url"),
                ("prefix", self.root.as_str()),
            ];
            if let Some(t) = &token {
                query.push(("continuation-token", t.as_str()));
            }
            let (url, headers) = super::sigv4::get(
                self.bucket.base_url(),
                &query,
                self.bucket.region(),
                &creds,
                jiff::Timestamp::now(),
            );
            let what = "listing the bucket";
            let mut req = self.agent.get(&url);
            for (k, v) in &headers {
                req = req.header(*k, v);
            }
            let mut resp = self.send(what, req.call())?;
            if resp.status() != StatusCode::OK {
                return Err(failure(what, resp));
            }
            let text = resp
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_to_string()
                .context(what)?;
            let page = super::listing::parse(&text)
                .with_context(|| format!("{what}: unreadable response"))?;
            for o in page.objects {
                let Some(path) = o.key.strip_prefix(&self.root) else {
                    continue;
                };
                // Some stores (s3s-fs) list without ETags; ask for each.
                let etag = match o.etag {
                    Some(e) => e,
                    None => self.head(&o.key)?,
                };
                let modified = o
                    .modified
                    .as_deref()
                    .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                    .map(|t| t.as_second());
                out.push((
                    path.to_owned(),
                    Object {
                        etag,
                        size: o.size,
                        modified,
                    },
                ));
            }
            match page.next {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    fn get(&mut self, path: &str) -> Result<(Vec<u8>, String)> {
        let creds = self.creds()?;
        let key = self.key(path);
        let url = self.bucket.get_object(Some(&creds), &key).sign(EXPIRES);
        let what = format!("downloading {key}");
        let mut resp = self.send(&what, self.agent.get(url.as_str()).call())?;
        if resp.status() != StatusCode::OK {
            return Err(failure(&what, resp));
        }
        let etag = etag_of(&what, &resp)?;
        let data = resp
            .body_mut()
            .with_config()
            .limit(MAX_OBJECT)
            .read_to_vec()
            .with_context(|| what.clone())?;
        Ok((data, etag))
    }

    fn put(&mut self, path: &str, data: &[u8], md5: Md5, cond: &Cond) -> Result<Put> {
        let key = self.key(path);
        let digest = base64::engine::general_purpose::STANDARD.encode(md5.0);
        let (cond_header, cond_value) = match cond {
            Cond::Absent => ("if-none-match", "*".to_owned()),
            Cond::Matches(etag) => ("if-match", format!("\"{etag}\"")),
        };
        let creds = self.creds()?;
        let mut action = self.bucket.put_object(Some(&creds), &key);
        // Signed, so they can't be dropped on the way without the request
        // failing.
        action.headers_mut().insert("content-md5", digest.as_str());
        action
            .headers_mut()
            .insert(cond_header, cond_value.as_str());
        let url = action.sign(EXPIRES);
        let what = format!("uploading {key}");
        let mut resp = self.send(
            &what,
            self.agent
                .put(url.as_str())
                .header("content-md5", &digest)
                .header(cond_header, &cond_value)
                .send(data),
        )?;
        match resp.status() {
            StatusCode::OK => Ok(Put::Stored {
                etag: etag_of(&what, &resp)?,
            }),
            StatusCode::PRECONDITION_FAILED => Ok(Put::Changed),
            status => {
                let body = error_body(&mut resp);
                match tag(&body, "Code").as_deref() {
                    // InvalidDigest is for a malformed Content-MD5, which
                    // ours never is; some stores use it for a mismatch.
                    Some("BadDigest" | "InvalidDigest") => Ok(Put::Corrupt),
                    _ => Err(failure_with(&what, status, &body)),
                }
            }
        }
    }

    fn delete(&mut self, path: &str) -> Result<()> {
        let creds = self.creds()?;
        let key = self.key(path);
        let url = self.bucket.delete_object(Some(&creds), &key).sign(EXPIRES);
        let what = format!("deleting {key}");
        let resp = self.send(&what, self.agent.delete(url.as_str()).call())?;
        match resp.status() {
            // 404: already gone, which is the point.
            StatusCode::OK | StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => Ok(()),
            _ => Err(failure(&what, resp)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out keys lasting `life`, counting how often.
    struct Counting(std::rc::Rc<std::cell::Cell<u32>>, Option<Duration>);
    impl KeySource for Counting {
        fn fetch(&mut self) -> Result<Keys> {
            self.0.set(self.0.get() + 1);
            Ok(Keys {
                creds: Credentials::new_with_token("k", "s", format!("t{}", self.0.get())),
                expires: self.1.map(|l| SystemTime::now() + l),
            })
        }
    }

    #[test]
    fn fetches_keys_again_only_when_they_run_out() {
        let s3 = |life| {
            let n = std::rc::Rc::new(std::cell::Cell::new(0));
            let s = S3::new(
                "http://h",
                "b",
                "",
                "auto",
                Box::new(Counting(n.clone(), life)),
            );
            (s.unwrap(), n)
        };
        for life in [None, Some(Duration::from_secs(3600))] {
            let (s, n) = s3(life);
            assert_eq!(s.creds().unwrap().token(), Some("t1"));
            s.creds().unwrap();
            assert_eq!(n.get(), 1);
        }
        // Inside the margin: every request gets new keys.
        let (s, n) = s3(Some(KEY_MARGIN / 2));
        s.creds().unwrap();
        assert_eq!(s.creds().unwrap().token(), Some("t2"));
        assert_eq!(n.get(), 2);
        // A session token is signed into the request.
        let c = s.creds().unwrap();
        let url = s.bucket.get_object(Some(&c), "roms/a").sign(EXPIRES);
        assert!(
            url.query().unwrap().contains("X-Amz-Security-Token=t3"),
            "{url}"
        );
    }

    #[test]
    fn keys_and_location() {
        let creds = || Box::new(super::super::keys::Fixed(Credentials::new("k", "s")));
        let s = S3::new(
            "https://acct.r2.cloudflarestorage.com",
            "emu",
            "/me/",
            "auto",
            creds(),
        )
        .unwrap();
        assert_eq!(s.key("gba/Zelda/zelda.sav"), "me/roms/gba/Zelda/zelda.sav");
        assert_eq!(
            s.location(),
            "https://acct.r2.cloudflarestorage.com/emu/me/roms"
        );
        let s = S3::new("http://127.0.0.1:9000/", "emu", "", "auto", creds()).unwrap();
        assert_eq!(s.key("a/b/c"), "roms/a/b/c");
        assert_eq!(s.location(), "http://127.0.0.1:9000/emu/roms");
        assert!(S3::new("not a url", "emu", "", "auto", creds()).is_err());
    }
}

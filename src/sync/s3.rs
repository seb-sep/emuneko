//! [`S3`]: the bucket, over the S3 API (R2, or any S3-compatible store).
//!
//! Requests are signed with rusty-s3 (presigned URLs, so the signature is
//! in the query and the conditional headers are signed too) and sent with
//! ureq: blocking, no async runtime. Each object is one `PUT`, so its ETag
//! is its MD5 (see `emuneko_core::sync`); `Content-MD5` makes the store
//! reject a body that arrives damaged.

use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine as _;
use rusty_s3::actions::ListObjectsV2;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use ureq::http::{Response, StatusCode};

use emuneko_core::sync::{Cond, Md5, Object, Put, Remote, bare_etag};

/// How long a signed request stays valid: long enough for a big ROM on a
/// slow link to start.
const EXPIRES: Duration = Duration::from_secs(15 * 60);

/// Largest object `get` will read. GBA ROMs top out at 32 MiB.
const MAX_OBJECT: u64 = 256 << 20;

pub struct S3 {
    agent: ureq::Agent,
    bucket: Bucket,
    credentials: Credentials,
    /// Every key starts with this: `<prefix>/roms/` or `roms/`.
    root: String,
    location: String,
}

impl S3 {
    /// The bucket `bucket` at `endpoint`, with the library under
    /// `<prefix>/roms/`.
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: &str,
        credentials: Credentials,
    ) -> Result<S3> {
        let url: url::Url = endpoint
            .parse()
            .with_context(|| format!("sync.endpoint {endpoint:?} isn't a URL"))?;
        // Path style (`endpoint/bucket/key`) works for R2 and for local
        // test servers, which have no per-bucket hostnames.
        let b = Bucket::new(url, UrlStyle::Path, bucket.to_owned(), region.to_owned())
            .with_context(|| format!("sync.endpoint {endpoint:?}"))?;
        let prefix = prefix.trim_matches('/');
        let root = if prefix.is_empty() {
            "roms/".to_owned()
        } else {
            format!("{prefix}/roms/")
        };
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
            credentials,
            root,
            location,
        })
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
        let url = self
            .bucket
            .head_object(Some(&self.credentials), key)
            .sign(EXPIRES);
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
            let mut action = ListObjectsV2::new(&self.bucket, Some(&self.credentials));
            action.with_prefix(self.root.as_str());
            if let Some(t) = &token {
                action.with_continuation_token(t.as_str());
            }
            let url = action.sign(EXPIRES);
            let what = "listing the bucket";
            let mut resp = self.send(what, self.agent.get(url.as_str()).call())?;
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
                out.push((path.to_owned(), Object { etag, size: o.size }));
            }
            match page.next {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    fn get(&mut self, path: &str) -> Result<(Vec<u8>, String)> {
        let key = self.key(path);
        let url = self
            .bucket
            .get_object(Some(&self.credentials), &key)
            .sign(EXPIRES);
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
        let mut action = self.bucket.put_object(Some(&self.credentials), &key);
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
        let key = self.key(path);
        let url = self
            .bucket
            .delete_object(Some(&self.credentials), &key)
            .sign(EXPIRES);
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

    #[test]
    fn keys_and_location() {
        let creds = Credentials::new("k", "s");
        let s = S3::new(
            "https://acct.r2.cloudflarestorage.com",
            "emu",
            "/me/",
            "auto",
            creds.clone(),
        )
        .unwrap();
        assert_eq!(s.key("gba/Zelda/zelda.sav"), "me/roms/gba/Zelda/zelda.sav");
        assert_eq!(
            s.location(),
            "https://acct.r2.cloudflarestorage.com/emu/me/roms"
        );
        let s = S3::new("http://127.0.0.1:9000/", "emu", "", "auto", creds.clone()).unwrap();
        assert_eq!(s.key("a/b/c"), "roms/a/b/c");
        assert_eq!(s.location(), "http://127.0.0.1:9000/emu/roms");
        assert!(S3::new("not a url", "emu", "", "auto", creds).is_err());
    }
}

//! AWS Signature V4 in the `Authorization` header, for the one request that
//! can't be presigned: R2 refuses `X-Amz-Security-Token` in a
//! ListObjectsV2 query ("search parameter X-Amz-Security-Token not
//! implemented"), and a presigned URL has nowhere else to put a session
//! token. Every other request goes through rusty-s3's presigned URLs.
//!
//! <https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-header-based-auth.html>

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rusty_s3::Credentials;
use sha2::{Digest, Sha256};

/// Everything but RFC 3986's unreserved characters, as SigV4 wants.
const QUERY: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// The SHA-256 of an empty body: these are all bodiless GETs.
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// A signed GET of `url` (path already encoded) with `query`: the URL to
/// request and the headers to send with it.
pub fn get(
    url: &url::Url,
    query: &[(&str, &str)],
    region: &str,
    creds: &Credentials,
    now: Timestamp,
) -> (String, Vec<(&'static str, String)>) {
    let mut q: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| {
            (
                utf8_percent_encode(k, QUERY).to_string(),
                utf8_percent_encode(v, QUERY).to_string(),
            )
        })
        .collect();
    q.sort();
    let qs = q
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    let host = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_owned(),
    };
    let date = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let day = &date[..8];

    // Lowercase names, sorted.
    let mut headers = vec![
        ("host", host),
        ("x-amz-content-sha256", EMPTY.to_owned()),
        ("x-amz-date", date.clone()),
    ];
    if let Some(t) = creds.token() {
        headers.push(("x-amz-security-token", t.to_owned()));
    }
    let signed = headers.iter().map(|h| h.0).collect::<Vec<_>>().join(";");
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let canonical = format!(
        "GET\n{}\n{qs}\n{canonical_headers}\n{signed}\n{EMPTY}",
        url.path()
    );

    let scope = format!("{day}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let mut key = hmac(format!("AWS4{}", creds.secret()).as_bytes(), day);
    for part in [region, "s3", "aws4_request"] {
        key = hmac(&key, part);
    }
    let signature = hex(&hmac(&key, &to_sign));

    headers.push((
        "authorization",
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            creds.key()
        ),
    ));
    // ureq sets Host from the URL.
    headers.retain(|h| h.0 != "host");
    let mut full = url.clone();
    full.set_query(if qs.is_empty() { None } else { Some(&qs) });
    (full.to_string(), headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's worked example: "GET Bucket (List Objects)".
    #[test]
    fn matches_the_aws_example() {
        let creds = Credentials::new(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        );
        let url: url::Url = "https://examplebucket.s3.amazonaws.com/".parse().unwrap();
        let now: Timestamp = "2013-05-24T00:00:00Z".parse().unwrap();
        let (full, headers) = get(
            &url,
            &[("max-keys", "2"), ("prefix", "J")],
            "us-east-1",
            &creds,
            now,
        );
        assert_eq!(
            full,
            "https://examplebucket.s3.amazonaws.com/?max-keys=2&prefix=J"
        );
        let auth = &headers.iter().find(|h| h.0 == "authorization").unwrap().1;
        assert!(
            auth.ends_with(
                "Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
            ),
            "{auth}"
        );
    }

    #[test]
    fn signs_a_session_token_in() {
        let creds = Credentials::new_with_token("k", "s", "tok");
        let url: url::Url = "http://127.0.0.1:8014/emu/".parse().unwrap();
        let (full, headers) = get(
            &url,
            &[("list-type", "2"), ("prefix", "a b/c")],
            "auto",
            &creds,
            Timestamp::now(),
        );
        assert_eq!(
            full,
            "http://127.0.0.1:8014/emu/?list-type=2&prefix=a%20b%2Fc"
        );
        assert!(headers.contains(&("x-amz-security-token", "tok".to_owned())));
        let auth = &headers.iter().find(|h| h.0 == "authorization").unwrap().1;
        assert!(auth.contains("x-amz-date;x-amz-security-token"), "{auth}");
    }
}

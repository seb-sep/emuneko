//! Reading a ListObjectsV2 response, leniently.
//!
//! The XML is flat and the same everywhere, but stores leave out different
//! optional parts: s3s-fs, for one, lists objects without an ETag, which
//! rusty-s3's strict parser refuses. Here an object needs only its key; a
//! missing ETag is fetched with a HEAD by the caller, and a missing size is 0
//! (sync doesn't decide on sizes).

use std::borrow::Cow;

use anyhow::{Context, Result, bail};
use percent_encoding::percent_decode_str;

/// One listed object.
#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub key: String,
    /// Bare (no quotes), if the store sent one.
    pub etag: Option<String>,
    pub size: u64,
    /// Raw `<LastModified>` timestamp, if the store sent one.
    pub modified: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub objects: Vec<Listed>,
    /// Where the next page starts, if this one was cut short.
    pub next: Option<String>,
}

/// The text of each `<tag>…</tag>` in `xml`, in order (not nested ones of
/// the same name, which S3 never has).
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else { break };
        out.push(&after[..j]);
        rest = &after[j + close.len()..];
    }
    out
}

fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    elements(xml, tag).into_iter().next()
}

/// XML text with its entities replaced (`&quot;` around ETags, `&amp;` in
/// keys).
fn unescape(s: &str) -> Result<Cow<'_, str>> {
    if !s.contains('&') {
        return Ok(Cow::Borrowed(s));
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').context("unterminated XML entity")?;
        let ent = &after[..end];
        let c = match ent {
            "quot" => '"',
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "apos" => '\'',
            _ => {
                let n = if let Some(h) = ent.strip_prefix("#x") {
                    u32::from_str_radix(h, 16).ok()
                } else if let Some(d) = ent.strip_prefix('#') {
                    d.parse().ok()
                } else {
                    None
                };
                n.and_then(char::from_u32)
                    .with_context(|| format!("unknown XML entity &{ent};"))?
            }
        };
        out.push(c);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(Cow::Owned(out))
}

/// A `ListObjectsV2` response body.
pub fn parse(xml: &str) -> Result<Page> {
    if !xml.contains("<ListBucketResult") {
        bail!("not a ListObjectsV2 response");
    }
    // Keys come percent-encoded when the request asked for
    // `encoding-type=url` (`S3::list` always does) and the store obliged.
    let url_encoded = element(xml, "EncodingType").is_some_and(|e| e.trim() == "url");
    let decode = |s: &str| -> Result<String> {
        let s = unescape(s)?.into_owned();
        if url_encoded {
            Ok(percent_decode_str(&s)
                .decode_utf8()
                .context("a listed key isn't UTF-8")?
                .into_owned())
        } else {
            Ok(s)
        }
    };
    let mut objects = Vec::new();
    for c in elements(xml, "Contents") {
        let key = element(c, "Key").context("a listed object has no key")?;
        let etag = element(c, "ETag")
            .map(|e| unescape(e).map(|e| e.trim().trim_matches('"').to_owned()))
            .transpose()?
            .filter(|e| !e.is_empty());
        let size = element(c, "Size")
            .map(|s| s.trim().parse().context("a listed size isn't a number"))
            .transpose()?
            .unwrap_or(0);
        let modified = element(c, "LastModified")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        objects.push(Listed {
            key: decode(key)?,
            etag,
            size,
            modified,
        });
    }
    let truncated = element(xml, "IsTruncated").is_some_and(|t| t.trim() == "true");
    let next = element(xml, "NextContinuationToken")
        .map(|t| unescape(t).map(Cow::into_owned))
        .transpose()?
        .filter(|t| !t.is_empty());
    if truncated && next.is_none() {
        bail!("the listing was cut short with no continuation token");
    }
    Ok(Page {
        objects,
        next: next.filter(|_| truncated),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_aws_style_page() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Name>emu</Name><Prefix>roms/</Prefix><KeyCount>2</KeyCount><MaxKeys>1000</MaxKeys>
  <EncodingType>url</EncodingType><IsTruncated>true</IsTruncated>
  <Contents><Key>roms/gba/Zelda%20%28USA%29/zelda.sav</Key><LastModified>2026-11-01T00:00:00.000Z</LastModified>
    <ETag>&quot;d41d8cd98f00b204e9800998ecf8427e&quot;</ETag><Size>65536</Size><StorageClass>STANDARD</StorageClass></Contents>
  <Contents><Key>roms/nes/A%26B/a.nes</Key><ETag>"abc-2"</ETag><Size>3</Size></Contents>
  <NextContinuationToken>1ueGcxLPRx1Tr/XYExHnhbYLgveDs2J/wm36Hy4vbOwM=</NextContinuationToken>
</ListBucketResult>"#;
        let p = parse(xml).unwrap();
        assert_eq!(
            p.objects,
            [
                Listed {
                    key: "roms/gba/Zelda (USA)/zelda.sav".into(),
                    etag: Some("d41d8cd98f00b204e9800998ecf8427e".into()),
                    size: 65536,
                    modified: Some("2026-11-01T00:00:00.000Z".into()),
                },
                Listed {
                    key: "roms/nes/A&B/a.nes".into(),
                    etag: Some("abc-2".into()),
                    size: 3,
                    modified: None,
                },
            ]
        );
        assert_eq!(
            p.next.as_deref(),
            Some("1ueGcxLPRx1Tr/XYExHnhbYLgveDs2J/wm36Hy4vbOwM=")
        );
    }

    #[test]
    fn tolerates_missing_etags_and_plain_keys() {
        // s3s-fs: no ETag, no encoding, `&amp;` escaped only by XML.
        let xml = "<ListBucketResult><IsTruncated>false</IsTruncated>\
                   <Contents><Key>roms/a/A &amp; B/100%.sav</Key><Size>1</Size></Contents>\
                   <Contents><Key>roms/a/b/c</Key><ETag></ETag></Contents></ListBucketResult>";
        let p = parse(xml).unwrap();
        assert_eq!(p.objects[0].key, "roms/a/A & B/100%.sav");
        assert_eq!(p.objects[0].etag, None);
        assert_eq!((p.objects[1].etag.as_deref(), p.objects[1].size), (None, 0));
        assert_eq!(p.next, None);
        // Empty bucket.
        assert!(
            parse("<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>")
                .unwrap()
                .objects
                .is_empty()
        );
    }

    #[test]
    fn rejects_what_it_cant_read() {
        assert!(parse("<Error><Code>AccessDenied</Code></Error>").is_err());
        assert!(
            parse("<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>").is_err()
        );
        assert!(
            parse("<ListBucketResult><Contents><Size>1</Size></Contents></ListBucketResult>")
                .is_err()
        );
        assert!(unescape("&bogus;").is_err());
        assert_eq!(unescape("&#65;&#x42;").unwrap(), "AB");
    }
}

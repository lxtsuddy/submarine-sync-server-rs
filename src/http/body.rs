//! Util::readJson.

use super::response::{ApiError, err};
use axum::http::HeaderMap;
use flate2::read::GzDecoder;
use serde_json::{Map, Value};
use std::io::Read;

/// The header's value, `""` when absent.
fn header(h: &HeaderMap, name: &str) -> String {
    super::header_joined(h, name).unwrap_or_default()
}

/// PHP's gzdecode($raw, $max) inflates in growing rounds and gives up once a
/// round starts past the cap. A body that finishes inflating within twice the
/// cap is judged by its size afterwards (413); one that doesn't is refused as
/// unreadable (400).
fn gunzip(raw: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut d = GzDecoder::new(raw).take((2 * max + 1) as u64);
    d.read_to_end(&mut out).ok()?;
    if out.len() > 2 * max { None } else { Some(out) }
}

pub async fn read_json(
    body: Option<axum::body::Body>,
    headers: &HeaderMap,
    max: usize,
    compression: bool,
) -> Result<Value, ApiError> {
    let too_large = || err(413, "body_too_large", &format!("Body exceeds {max} bytes"));
    let len = crate::php::int_from_str(&header(headers, "content-length"));
    if len > max as i64 {
        return Err(too_large());
    }
    let ctype = header(headers, "content-type");
    let is_json = crate::php::trim(ctype.split(';').next().unwrap_or(""))
        .eq_ignore_ascii_case("application/json");
    if len > 0 && !is_json {
        return Err(err(
            415,
            "unsupported_media_type",
            "Send the body as application/json",
        ));
    }
    let encoding = crate::php::trim(&header(headers, "content-encoding")).to_ascii_lowercase();
    let gzipped = encoding == "gzip";
    if !encoding.is_empty() && encoding != "identity" && !(gzipped && compression) {
        return Err(err(
            415,
            "unsupported_content_encoding",
            "Send the body uncompressed",
        ));
    }
    let raw = match body {
        None => Vec::new(),
        Some(b) => match axum::body::to_bytes(b, max + 1).await {
            Ok(bytes) => bytes.to_vec(),
            Err(_) => return Err(too_large()),
        },
    };
    if raw.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    if raw.len() > max {
        return Err(too_large());
    }
    if !is_json {
        return Err(err(
            415,
            "unsupported_media_type",
            "Send the body as application/json",
        ));
    }
    let raw = if gzipped {
        let Some(out) = gunzip(&raw, max) else {
            return Err(err(
                400,
                "bad_body",
                "The gzipped body could not be read, or is too large",
            ));
        };
        if out.len() > max {
            return Err(too_large());
        }
        out
    } else {
        raw
    };
    if !crate::util::json_shape_ok(&raw) {
        return Err(err(
            400,
            "bad_body",
            "The body has an object with too many keys",
        ));
    }
    Ok(crate::php::json_decode(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    fn hdrs(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }
    fn gz(b: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::new(6));
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }
    async fn read(
        b: Vec<u8>,
        h: HeaderMap,
        max: usize,
        comp: bool,
    ) -> Result<Value, (u16, String)> {
        let len = b.len();
        let mut h = h;
        if !h.contains_key("content-length") && len > 0 {
            h.insert("content-length", HeaderValue::from(len));
        }
        read_json(Some(axum::body::Body::from(b)), &h, max, comp)
            .await
            .map_err(|e| match e {
                ApiError::Reply(r) => {
                    let crate::http::response::Payload::Json(b) = &r.body else {
                        panic!()
                    };
                    (r.status, b["error"].as_str().unwrap().to_string())
                }
                ApiError::Db(_) => (0, "db".into()),
            })
    }

    #[tokio::test]
    async fn plain_json() {
        let v = read(
            br#"{"a":"b"}"#.to_vec(),
            hdrs(&[("content-type", "application/json; charset=utf-8")]),
            100,
            false,
        )
        .await
        .unwrap();
        assert_eq!(v["a"], "b");
        assert_eq!(
            read(Vec::new(), hdrs(&[]), 100, false).await.unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            read(
                b"nope".to_vec(),
                hdrs(&[("content-type", "application/json")]),
                100,
                false
            )
            .await
            .unwrap(),
            serde_json::json!({})
        );
    }

    #[tokio::test]
    async fn content_type_with_obs_text_is_still_json() {
        // PHP's explode(';')[0] sees application/json whatever bytes follow.
        let mut h = HeaderMap::new();
        h.insert(
            "content-type",
            HeaderValue::from_bytes(b"application/json; charset=\xe9").unwrap(),
        );
        let v = read(br#"{"a":"b"}"#.to_vec(), h, 100, false).await.unwrap();
        assert_eq!(v["a"], "b");
    }

    #[tokio::test]
    async fn refusals() {
        let j = ("content-type", "application/json");
        assert_eq!(
            read(vec![b' '; 101], hdrs(&[j]), 100, false)
                .await
                .unwrap_err(),
            (413, "body_too_large".into())
        );
        assert_eq!(
            read(
                b"a=b".to_vec(),
                hdrs(&[("content-type", "application/x-www-form-urlencoded")]),
                100,
                false
            )
            .await
            .unwrap_err(),
            (415, "unsupported_media_type".into())
        );
        assert_eq!(
            read(
                b"{}".to_vec(),
                hdrs(&[j, ("content-encoding", "br")]),
                100,
                true
            )
            .await
            .unwrap_err(),
            (415, "unsupported_content_encoding".into())
        );
        assert_eq!(
            read(
                gz(b"{}"),
                hdrs(&[j, ("content-encoding", "gzip")]),
                100,
                false
            )
            .await
            .unwrap_err(),
            (415, "unsupported_content_encoding".into())
        );
        let flood = format!(
            "{{{}}}",
            (0..2000)
                .map(|n| format!("\"k{n}\":1"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            read(flood.into_bytes(), hdrs(&[j]), 1 << 20, false)
                .await
                .unwrap_err(),
            (400, "bad_body".into())
        );
    }

    #[tokio::test]
    async fn gzip_bodies() {
        let j = ("content-type", "application/json");
        let g = ("content-encoding", "gzip");
        let v = read(gz(br#"{"a":1}"#), hdrs(&[j, g]), 100, true)
            .await
            .unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(
            read(b"not gzip".to_vec(), hdrs(&[j, g]), 100, true)
                .await
                .unwrap_err(),
            (400, "bad_body".into())
        );
        let max = 4 * 1024 * 1024;
        let over = format!("{{\"pad\":\"{}\"}}", "x".repeat(max));
        assert_eq!(
            read(gz(over.as_bytes()), hdrs(&[j, g]), max, true)
                .await
                .unwrap_err(),
            (413, "body_too_large".into())
        );
        let bomb = gz(&vec![0u8; 200 * 1024 * 1024]);
        let t = std::time::Instant::now();
        assert_eq!(
            read(bomb, hdrs(&[j, g]), max, true).await.unwrap_err(),
            (400, "bad_body".into())
        );
        assert!(t.elapsed().as_secs() < 2);
    }
}

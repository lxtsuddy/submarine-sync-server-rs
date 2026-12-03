//! Util::sendJson / sendError / jsonHeaders.

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;

pub type After = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub headers: Vec<(&'static str, String)>,
    pub after: Option<After>,
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Reply {
            status,
            body,
            headers: Vec::new(),
            after: None,
        }
    }
    pub fn ok(body: Value) -> Self {
        Self::json(200, body)
    }
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
    /// Work done after the answer has gone out (PHP sendJsonThenContinue).
    pub fn then(mut self, after: impl Future<Output = ()> + Send + 'static) -> Self {
        self.after = Some(Box::pin(after));
        self
    }
}

pub enum ApiError {
    Reply(Reply),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError::Db(e)
    }
}

pub type ApiResult = Result<Reply, ApiError>;

/// The error shape every endpoint uses: { error, message, ...extra }.
pub fn err(status: u16, code: &str, message: &str) -> ApiError {
    err_extra(status, code, message, Map::new())
}

/// The `{ error, message }` answer itself, for code that needs a `Reply`.
pub fn error_reply(status: u16, code: &str, message: &str) -> Reply {
    Reply::json(status, json!({"error": code, "message": message}))
}

/// `err`, with one header on the answer (PHP's `header(..)` before sendError).
pub fn err_with_header(
    status: u16,
    code: &str,
    message: &str,
    name: &'static str,
    value: impl Into<String>,
) -> ApiError {
    ApiError::Reply(error_reply(status, code, message).header(name, value))
}

pub fn err_extra(status: u16, code: &str, message: &str, extra: Map<String, Value>) -> ApiError {
    let mut body = json!({"error": code, "message": message});
    if let Value::Object(m) = &mut body {
        m.extend(extra);
    }
    ApiError::Reply(Reply::json(status, body))
}

/// Whether Accept-Encoding takes gzip (q above 0).
pub fn client_takes_gzip(accept_encoding: Option<&str>) -> bool {
    for part in accept_encoding.unwrap_or("").split(',') {
        let bits: Vec<&str> = part.split(';').map(str::trim).collect();
        if !bits[0].eq_ignore_ascii_case("gzip") {
            continue;
        }
        let mut q = 1.0f64;
        for p in &bits[1..] {
            if p.as_bytes()
                .get(..2)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"q="))
            {
                q = p[2..].trim().parse().unwrap_or(0.0);
            }
        }
        return q > 0.0;
    }
    false
}

/// The answer, with PHP's headers; gzipped when `compression` is on for this
/// endpoint, the client takes gzip and the JSON is 1024 bytes or more.
pub fn render(reply: Reply, compression: bool, takes_gzip: bool) -> (Response, Option<After>) {
    let json = crate::php::json_encode(&reply.body);
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let (bytes, gz) = if compression && json.len() >= 1024 && takes_gzip {
        let mut e = GzEncoder::new(Vec::new(), Compression::new(6));
        let ok = e.write_all(json.as_bytes()).is_ok();
        match (ok, e.finish()) {
            (true, Ok(b)) => (b, true),
            _ => (json.into_bytes(), false),
        }
    } else {
        (json.into_bytes(), false)
    };
    let mut resp = (status, bytes).into_response();
    let h = resp.headers_mut();
    let mut set = |k: &'static str, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set("content-type", "application/json");
    set("cache-control", "no-store");
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "no-referrer");
    set("x-frame-options", "DENY");
    set(
        "content-security-policy",
        "default-src 'none'; frame-ancestors 'none'",
    );
    set("strict-transport-security", "max-age=63072000");
    if compression {
        set("accept-encoding", "gzip");
        set("vary", "Accept-Encoding");
    }
    if gz {
        set("content-encoding", "gzip");
    }
    for (k, v) in &reply.headers {
        set(k, v);
    }
    (resp, reply.after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn h(r: &axum::response::Response, n: &str) -> Option<String> {
        r.headers().get(n).map(|v| v.to_str().unwrap().to_string())
    }

    #[test]
    fn every_json_answer_has_the_security_headers() {
        let (r, _) = render(Reply::ok(json!({"ok": true})), false, false);
        assert_eq!(r.status(), 200);
        assert_eq!(h(&r, "content-type").as_deref(), Some("application/json"));
        assert_eq!(h(&r, "cache-control").as_deref(), Some("no-store"));
        assert_eq!(h(&r, "x-content-type-options").as_deref(), Some("nosniff"));
        assert_eq!(h(&r, "referrer-policy").as_deref(), Some("no-referrer"));
        assert_eq!(h(&r, "x-frame-options").as_deref(), Some("DENY"));
        assert_eq!(
            h(&r, "content-security-policy").as_deref(),
            Some("default-src 'none'; frame-ancestors 'none'")
        );
        assert_eq!(
            h(&r, "strict-transport-security").as_deref(),
            Some("max-age=63072000")
        );
        assert_eq!(h(&r, "accept-encoding"), None);
    }

    #[test]
    fn errors_have_the_php_shape() {
        let ApiError::Reply(rep) = err(404, "no_route", "Not found") else {
            panic!()
        };
        assert_eq!(
            rep.body,
            json!({"error": "no_route", "message": "Not found"})
        );
        let mut extra = serde_json::Map::new();
        extra.insert("x".into(), json!(1));
        let ApiError::Reply(rep) = err_extra(400, "a", "b", extra) else {
            panic!()
        };
        assert_eq!(
            crate::php::json_encode(&rep.body),
            r#"{"error":"a","message":"b","x":1}"#
        );
    }

    #[test]
    fn gzip_only_when_enabled_asked_and_big() {
        let big = json!({"records": "x".repeat(2000)});
        let (r, _) = render(Reply::ok(big.clone()), true, true);
        assert_eq!(h(&r, "content-encoding").as_deref(), Some("gzip"));
        assert_eq!(h(&r, "accept-encoding").as_deref(), Some("gzip"));
        assert_eq!(h(&r, "vary").as_deref(), Some("Accept-Encoding"));
        let (r, _) = render(Reply::ok(big.clone()), false, true);
        assert_eq!(h(&r, "content-encoding"), None);
        let (r, _) = render(Reply::ok(json!({"a": 1})), true, true);
        assert_eq!(h(&r, "content-encoding"), None);
        assert_eq!(h(&r, "accept-encoding").as_deref(), Some("gzip"));
    }

    #[test]
    fn accept_encoding_q_values() {
        assert!(client_takes_gzip(Some("gzip")));
        assert!(client_takes_gzip(Some("br, GZIP;q=0.5")));
        assert!(!client_takes_gzip(Some("gzip;q=0, identity")));
        assert!(!client_takes_gzip(None));
    }
}

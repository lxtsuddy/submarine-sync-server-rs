//! The request variables the admin panel reads: PHP's $_GET, $_POST and $_COOKIE, filled
//! the way main/php_variables.c fills them (names, duplicates, arrays), with the limits of
//! the PHP deployment (docker/php.ini: post_max_size = 6M; max_input_vars at its default).

use super::header_joined;
use crate::php;
use axum::http::HeaderMap;
use indexmap::IndexMap;

/// post_max_size = 6M: a bigger body gives no fields at all.
pub const POST_MAX: usize = 6 * 1024 * 1024;
/// max_input_vars: past this many variables, the rest are dropped.
pub const MAX_VARS: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Var {
    Str(String),
    /// `name[...]`: an array. The panel reads only strings, so its contents aren't kept.
    Arr,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vars(IndexMap<String, Var>);

impl Vars {
    pub fn get(&self, k: &str) -> Option<&Var> {
        self.0.get(k)
    }

    /// `is_string($v[$k] ?? null) ? $v[$k] : ''`.
    pub fn str(&self, k: &str) -> &str {
        match self.0.get(k) {
            Some(Var::Str(s)) => s,
            _ => "",
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// php_register_variable: GET and POST keep a name's last value, COOKIE its first; an
    /// array always replaces what was there.
    fn register(&mut self, raw_name: &str, value: String, first_wins: bool) {
        let Some((key, arr)) = mangle(raw_name) else {
            return;
        };
        if arr {
            self.0.insert(key, Var::Arr);
            return;
        }
        if first_wins && self.0.contains_key(&key) {
            return;
        }
        self.0.insert(key, Var::Str(value));
    }
}

/// The name as PHP keeps it: leading spaces dropped; `.` and ` ` before the first `[` made
/// `_`; `name[...]` is an array called `name`; a `[` with no `]` after it becomes `_`.
/// None for an empty name.
fn mangle(name: &str) -> Option<(String, bool)> {
    let name = name.trim_start_matches(' ');
    let mut key = String::new();
    let mut arr = false;
    for (i, c) in name.char_indices() {
        match c {
            ' ' | '.' => key.push('_'),
            '[' => {
                if name[i + 1..].contains(']') {
                    arr = true;
                } else {
                    key.push('_');
                    key.push_str(&name[i + 1..]);
                }
                break;
            }
            _ => key.push(c),
        }
    }
    (!key.is_empty()).then_some((key, arr))
}

/// A query string, or an application/x-www-form-urlencoded body.
pub fn parse_urlencoded(raw: &[u8]) -> Vars {
    let mut v = Vars::default();
    for (n, (k, val)) in form_urlencoded::parse(raw).enumerate() {
        if n >= MAX_VARS {
            break;
        }
        v.register(&k, val.into_owned(), false);
    }
    v
}

/// rawurldecode(): `%XX` decoded, `+` left alone, a broken `%` kept as it is.
fn raw_url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
        {
            o.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(0));
            i += 3;
        } else {
            o.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// The Cookie header: pairs split at `;`, white space off the front of each name, the value
/// raw-url-decoded, the name not decoded at all; a name's first value counts.
pub fn parse_cookies(header: &str) -> Vars {
    let mut v = Vars::default();
    let mut n = 0;
    for part in header.split(';') {
        let part = part.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        if name.is_empty() {
            continue;
        }
        n += 1;
        if n > MAX_VARS {
            break;
        }
        v.register(name, raw_url_decode(value), true);
    }
    v
}

/// A multipart/form-data body. Parts with a file name go to $_FILES in PHP, so not here.
/// Odd bodies (no name, a broken boundary) go the way multer reads them.
pub async fn parse_multipart(raw: bytes::Bytes, boundary: &str) -> Vars {
    let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(raw) });
    let mut m = multer::Multipart::new(stream, boundary);
    let mut v = Vars::default();
    let mut n = 0;
    while let Ok(Some(field)) = m.next_field().await {
        let name = field.name().map(str::to_string);
        let is_file = field.file_name().is_some();
        let Ok(data) = field.bytes().await else {
            break;
        };
        let Some(name) = name else {
            continue;
        };
        if is_file {
            continue;
        }
        n += 1;
        if n > MAX_VARS {
            break;
        }
        v.register(&name, String::from_utf8_lossy(&data).into_owned(), false);
    }
    v
}

/// $_POST: a POST body read as PHP reads it. Too big, of another type, or unreadable:
/// no fields at all.
pub async fn read_post(body: Option<axum::body::Body>, headers: &HeaderMap) -> Vars {
    let ctype = header_joined(headers, "content-type").unwrap_or_default();
    let media = php::trim(ctype.split(';').next().unwrap_or("")).to_ascii_lowercase();
    let len = php::int_from_str(&header_joined(headers, "content-length").unwrap_or_default());
    if len > POST_MAX as i64 {
        return Vars::default();
    }
    let Some(body) = body else {
        return Vars::default();
    };
    let Ok(raw) = axum::body::to_bytes(body, POST_MAX).await else {
        return Vars::default();
    };
    match media.as_str() {
        "application/x-www-form-urlencoded" => parse_urlencoded(&raw),
        "multipart/form-data" => match multer::parse_boundary(&ctype) {
            Ok(b) => parse_multipart(raw, &b).await,
            Err(_) => Vars::default(),
        },
        _ => Vars::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn query_names_and_duplicates_like_php() {
        let g = parse_urlencoded(
            b" a.b=1&c d=2&e[x]=3&f[=4&=5&q=a+b%2B&q=last&page[]=1&%20do=x&g.h[i.j]=6",
        );
        assert_eq!(g.str("a_b"), "1");
        assert_eq!(g.str("c_d"), "2");
        assert_eq!(g.get("e"), Some(&Var::Arr));
        assert_eq!(g.str("e"), "");
        assert_eq!(g.str("f_"), "4");
        assert_eq!(g.str("q"), "last");
        assert_eq!(g.get("page"), Some(&Var::Arr));
        assert_eq!(g.str("do"), "x");
        assert_eq!(g.get("g_h"), Some(&Var::Arr));
        assert_eq!(g.len(), 8);
        assert_eq!(parse_urlencoded(b"pw=a+b%26c&x").str("pw"), "a b&c");
        assert_eq!(
            parse_urlencoded(b"pw=a+b%26c&x").get("x"),
            Some(&Var::Str(String::new()))
        );
        assert!(parse_urlencoded(b"").is_empty());
    }

    #[test]
    fn cookies_keep_the_first_and_decode_raw() {
        let c = parse_cookies("a=1; a=2; b=x+y%20z; c.d=3;  e=4; f[x]=5; =6; g");
        assert_eq!(c.str("a"), "1");
        assert_eq!(c.str("b"), "x+y z");
        assert_eq!(c.str("c_d"), "3");
        assert_eq!(c.str("e"), "4");
        assert_eq!(c.get("f"), Some(&Var::Arr));
        assert_eq!(c.get("g"), Some(&Var::Str(String::new())));
        assert_eq!(c.len(), 6);
        assert_eq!(parse_cookies("k=%zz%4").str("k"), "%zz%4");
    }

    #[test]
    fn at_most_max_input_vars() {
        let q: Vec<String> = (0..1001).map(|i| format!("v{i}={i}")).collect();
        let v = parse_urlencoded(q.join("&").as_bytes());
        assert_eq!(v.len(), MAX_VARS);
        assert_eq!(v.str("v999"), "999");
        assert_eq!(v.get("v1000"), None);
    }

    const MULTIPART: &str = "--XX\r\nContent-Disposition: form-data; name=\"do\"\r\n\r\nlogin\r\n--XX\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\n\r\nfile\r\n--XX\r\nContent-Disposition: form-data; name=\"a.b\"\r\n\r\nv\r\n--XX--\r\n";

    fn headers(ctype: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("content-type", HeaderValue::from_str(ctype).unwrap());
        h
    }

    #[tokio::test]
    async fn multipart_fields_without_files() {
        let v = read_post(
            Some(Body::from(MULTIPART)),
            &headers("multipart/form-data; boundary=XX"),
        )
        .await;
        assert_eq!(v.str("do"), "login");
        assert_eq!(v.str("a_b"), "v");
        assert_eq!(v.get("f"), None);
        assert_eq!(v.len(), 2);
    }

    #[tokio::test]
    async fn post_bodies_php_reads_and_ones_it_doesnt() {
        let h = headers("Application/X-WWW-Form-Urlencoded; charset=utf-8");
        assert_eq!(
            read_post(Some(Body::from("do=login")), &h).await.str("do"),
            "login"
        );
        let plain = headers("text/plain");
        assert!(
            read_post(Some(Body::from("do=login")), &plain)
                .await
                .is_empty()
        );
        assert!(read_post(None, &h).await.is_empty());
        // Past post_max_size: no fields at all, by Content-Length or by what arrives.
        let mut big = h.clone();
        big.insert("content-length", HeaderValue::from(POST_MAX + 1));
        assert!(
            read_post(Some(Body::from("do=login")), &big)
                .await
                .is_empty()
        );
        let mut body = b"do=login&x=".to_vec();
        body.resize(POST_MAX + 1, b'a');
        assert!(read_post(Some(Body::from(body)), &h).await.is_empty());
        // multipart without a boundary
        let nob = headers("multipart/form-data");
        assert!(
            read_post(Some(Body::from(MULTIPART)), &nob)
                .await
                .is_empty()
        );
    }
}

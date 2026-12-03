//! The access log of the PHP image (docker/apache.conf): one line per request on stdout, in
//! Apache's `%a %t "%m %U %H" %>s %B %Dus`. The path only, never the query string: the apps
//! send verification codes as `GET /auth/verify?token=...`, and a log is no place for them.

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::Version;
use axum::middleware::Next;
use axum::response::Response;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http_body::{Body as HttpBody, Frame, SizeHint};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Where the lines go: stdout in `serve`, a buffer in the tests.
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

pub fn stdout() -> Sink {
    Arc::new(|line: &str| {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    })
}

/// `router`, with a line for each request it answers. The line is written once the answer's
/// body has gone out, or the connection went away.
pub fn layer(router: Router, sink: Sink) -> Router {
    router.layer(axum::middleware::from_fn(
        move |req: Request, next: Next| {
            let sink = sink.clone();
            async move { record(sink, req, next).await }
        },
    ))
}

/// What a line says, as Apache's `LogFormat "%a %t \"%m %U %H\" %>s %B %Dus"` writes it.
pub struct Line<'a> {
    pub peer: Option<IpAddr>,
    pub at: DateTime<Utc>,
    pub method: &'a str,
    /// The path as it came, %-escapes and all, without the query string.
    pub path: &'a str,
    pub version: Version,
    pub status: u16,
    pub bytes: u64,
    pub micros: u128,
}

impl Line<'_> {
    pub fn render(&self) -> String {
        let peer = self
            .peer
            .map(|p| p.to_canonical().to_string())
            .unwrap_or_else(|| "-".to_string());
        format!(
            "{peer} [{}] \"{} {} {}\" {} {} {}us\n",
            self.at.format("%d/%b/%Y:%H:%M:%S +0000"),
            escape(self.method.as_bytes()),
            escape(&decode(self.path.as_bytes())),
            escape(protocol(self.version).as_bytes()),
            self.status,
            self.bytes,
            self.micros
        )
    }
}

fn protocol(v: Version) -> &'static str {
    match v {
        Version::HTTP_09 => "HTTP/0.9",
        Version::HTTP_10 => "HTTP/1.0",
        Version::HTTP_2 => "HTTP/2.0",
        Version::HTTP_3 => "HTTP/3.0",
        _ => "HTTP/1.1",
    }
}

/// `r->uri`: the %-escapes decoded. A broken one is kept as it is.
fn decode(s: &[u8]) -> Vec<u8> {
    let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && let (Some(h), Some(l)) = (hex(s.get(i + 1)), hex(s.get(i + 2)))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// httpd's `ap_escape_logitem`.
fn escape(s: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s {
        match c {
            0x08 => out.push_str("\\b"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            b'\\' | b'"' => {
                out.push('\\');
                out.push(c as char);
            }
            0x20..=0x7e => out.push(c as char),
            _ => out.push_str(&format!("\\x{c:02x}")),
        }
    }
    out
}

struct Entry {
    sink: Sink,
    peer: Option<IpAddr>,
    at: DateTime<Utc>,
    method: String,
    path: String,
    version: Version,
    status: u16,
    start: std::time::Instant,
}

async fn record(sink: Sink, req: Request, next: Next) -> Response {
    let entry = Entry {
        sink,
        peer: req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip()),
        at: Utc::now(),
        method: req.method().as_str().to_string(),
        path: req.uri().path().to_string(),
        version: req.version(),
        status: 0,
        start: std::time::Instant::now(),
    };
    let resp = next.run(req).await;
    let status = resp.status().as_u16();
    resp.map(|inner| {
        Body::new(Counted {
            inner,
            bytes: 0,
            entry: Some(Entry { status, ..entry }),
        })
    })
}

/// The answer's body, counted on its way out; the line is written when it is dropped.
struct Counted {
    inner: Body,
    bytes: u64,
    entry: Option<Entry>,
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        let r = Pin::new(&mut this.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(frame))) = &r
            && let Some(data) = frame.data_ref()
        {
            this.bytes += data.len() as u64;
        }
        r
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        if let Some(e) = self.entry.take() {
            let line = Line {
                peer: e.peer,
                at: e.at,
                method: &e.method,
                path: &e.path,
                version: e.version,
                status: e.status,
                bytes: self.bytes,
                micros: e.start.elapsed().as_micros(),
            };
            (e.sink)(&line.render());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use chrono::TimeZone;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 3, 14, 25, 0).unwrap()
    }

    fn render(peer: Option<&str>, path: &str, version: Version, bytes: u64) -> String {
        Line {
            peer: peer.map(|p| p.parse().unwrap()),
            at: at(),
            method: "GET",
            path,
            version,
            status: 200,
            bytes,
            micros: 345,
        }
        .render()
    }

    #[test]
    fn apache_format() {
        assert_eq!(
            render(Some("203.0.113.9"), "/auth/verify", Version::HTTP_11, 12),
            "203.0.113.9 [03/Dec/2026:14:25:00 +0000] \"GET /auth/verify HTTP/1.1\" 200 12 345us\n"
        );
    }

    #[test]
    fn mapped_ipv6_is_shown_as_ipv4_and_a_missing_peer_as_a_dash() {
        assert!(
            render(Some("::ffff:198.51.100.7"), "/", Version::HTTP_11, 0)
                .starts_with("198.51.100.7 [")
        );
        assert!(render(Some("2001:db8::1"), "/", Version::HTTP_11, 0).starts_with("2001:db8::1 ["));
        assert!(render(None, "/", Version::HTTP_11, 0).starts_with("- ["));
    }

    #[test]
    fn no_body_is_zero_bytes_and_http_1_0_is_named() {
        assert!(
            render(None, "/health", Version::HTTP_10, 0)
                .ends_with("\"GET /health HTTP/1.0\" 200 0 345us\n")
        );
    }

    #[test]
    fn the_path_is_decoded_then_escaped_as_apache_does() {
        let u = |p: &str| {
            let l = render(None, p, Version::HTTP_11, 0);
            let start = l.find("\"GET ").unwrap() + 5;
            let end = l.rfind(" HTTP/1.1\"").unwrap();
            l[start..end].to_string()
        };
        assert_eq!(u("/a%20b"), "/a b");
        assert_eq!(u("/a%0Ab"), "/a\\nb");
        assert_eq!(u("/a%0d%09b"), "/a\\r\\tb");
        assert_eq!(u("/q%22"), "/q\\\"");
        assert_eq!(u("/back%5Cslash"), "/back\\\\slash");
        assert_eq!(u("/%C3%A9"), "/\\xc3\\xa9");
        assert_eq!(u("/del%7F"), "/del\\x7f");
        assert_eq!(u("/bad%zz%4"), "/bad%zz%4");
        assert_eq!(u("/~user/a-b_c.d"), "/~user/a-b_c.d");
    }

    #[tokio::test]
    async fn the_layer_logs_the_path_without_the_query() {
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink: Sink = {
            let lines = lines.clone();
            Arc::new(move |s: &str| lines.lock().unwrap().push(s.to_string()))
        };
        let app = layer(
            Router::new().route("/x", axum::routing::get(|| async { "hello" })),
            sink,
        );
        let mut req = Request::get("/x?token=secret").body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 7], 5555))));
        let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"hello");
        let got = lines.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("10.0.0.7 ["), "{}", got[0]);
        assert!(
            got[0].contains("] \"GET /x HTTP/1.1\" 200 5 "),
            "{}",
            got[0]
        );
        assert!(got[0].ends_with("us\n"), "{}", got[0]);
        assert!(!got[0].contains("token"), "{}", got[0]);
    }
}

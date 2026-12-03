# Phase 3 Deployment Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the PHP repo's deployment (Docker image, compose, `install.sh`, the `submarine-sync` command, docs) with one that runs the Rust binary, 1:1 in use. Add what PHP had from Apache: an access log and Apache's `Timeout 60`. Also add systemd units, Kubernetes manifests, CI and release workflows, and tests for all of it.

**Architecture:** The server gets its own accept loop (`src/http/conn.rs`: hyper HTTP/1, a 60 s head timeout and a 60 s body-idle timeout, a graceful stop) and an access-log layer (`src/http/access_log.rs`). Everything else in the request pipeline stays as it is. The deployment files copy the PHP repo's files and change only what the spec lists, so a reviewer can diff them against PHP. The image is a multi-stage build that cross-compiles on the build platform. Shell e2e suites check the image, the ops scripts and the k8s manifests; their PHP parts run in a container.

**Tech Stack:** Rust 1.97 (edition 2024), axum 0.8.9, hyper 1.13 and hyper-util 0.1.21 (made direct dependencies), http-body 1, tower 0.5.3 (moved to `[dependencies]`). Docker with BuildKit, Compose v2, `debian:trixie-slim`, `rust:1.97-trixie`, `mariadb:11.4.12`, `caddy:2.11.7-alpine`. kind and kubectl, downloaded by the test script. GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-03-phase3-deployment-design.md`. Read it before starting a task. Reference implementation: `/home/suddy/submarine-sync-server` at commit `8fcd6f5`. A path written as **PHP `path`** is in that repo; every other path is in this repo.

## Global Constraints

- **Copy rule for deployment files:** "copy PHP `X`, then apply these edits" means: copy the file byte for byte, then make **only** the listed edits. Afterwards, `diff` the result against PHP `X`. The diff may show only the listed edits.
- Repository URL: `https://github.com/lxtsuddy/submarine-sync-server-rs` (branch `master`). Image: `ghcr.io/lxtsuddy/submarine-sync-server-rs`. Version: `1.0.0` (tags `vX.Y.Z`).
- Where PHP text names a PHP command, the Rust text names the Rust one. `php bin/admin.php` → `submarine-sync-server admin`, `php bin/migrate.php` → `submarine-sync-server migrate`, `php bin/cron.php` → `submarine-sync-server cron`, `config.php` → `config.toml`.
- There is no `mail` mail transport. The only values are `off` and `smtp`.
- `.env` must stay interchangeable with PHP's. Add no new required variable. Compose must not pass `SUBMARINE_LISTEN`.
- Backups keep PHP's format: a tar with `db.sql`, `env` and `info`, made with the same `mariadb-dump` command.
- New Rust dependencies are limited to exactly these:
  - `hyper = { version = "1.13", features = ["server", "http1"] }`;
  - `hyper-util = { version = "0.1.21", features = ["server", "http1", "server-graceful", "tokio"] }`;
  - `http-body = "1"`;
  - `tower = { version = "0.5.3", features = ["util"] }`, moved from `[dev-dependencies]`.
- Never push, never create the GitHub repository, never push tags or images. Those are the user's steps.
- DB integration tests skip themselves when `SUBMARINE_TEST_DB_URL` is unset. Before running `cargo test`, run `eval "$(scripts/dev-db.sh)"` in the same shell.
- Every task that touches Rust ends with these four steps, in order:
  1. `cargo fmt`;
  2. `cargo clippy --all-targets -- -D warnings`, clean;
  3. `cargo test`, passing;
  4. a commit.
- Every task ends with a commit whose message ends with:
  ```
  Co-Authored-By: Claude Code <noreply@anthropic.com>
  ```
- Work on branch `phase3-deployment`. It already exists and holds the spec.
- Shell scripts are POSIX `sh` (the e2e suites) or `bash` (`submarine-sync`, `install.sh`), the same as in PHP. Every new script must pass `bash -n` or `sh -n`.

## File Map

```
Cargo.toml                         version 1.0.0; + hyper, hyper-util, http-body; tower moved to [dependencies]
src/http/mod.rs                    + pub mod access_log; pub mod conn;
src/http/access_log.rs             NEW  Apache's access log, as a Router layer
src/http/conn.rs                   NEW  accept loop: HTTP/1, head/body timeouts, ConnectInfo, graceful stop
src/cli/serve.rs                   uses conn::serve and access_log::layer
src/cli/cron.rs                    --loop ends on SIGTERM/Ctrl-C between passes
tests/conn_test.rs                 NEW  timeouts, peer, graceful stop; [::] listener keys IPv4 as IPv4 (DB)
tests/cli_usage.rs                 + cron --loop exits 0 on SIGTERM
tests/deploy_test.rs               NEW  README table ↔ config ↔ compose ↔ k8s; version consistency
Dockerfile                         NEW  multi-stage, cross-compiling
.dockerignore                      NEW  whitelist
docker/entrypoint.sh               NEW  migrate before serve; [::]:8080 when the container has IPv6
docker-compose.yml                 NEW  PHP's, edited
Caddyfile                          NEW  PHP's, unchanged
.env.example, setup.sh             NEW  PHP's, edited
install.sh, submarine-sync         NEW  PHP's, edited
deploy/systemd/submarine-sync-backup.{service,timer}         NEW  PHP's, unchanged
deploy/systemd/submarine-sync-server.service                 NEW  no-Docker serve
deploy/systemd/submarine-sync-server-cron.{service,timer}    NEW  no-Docker hourly clean-up
deploy/kubernetes/base/*            NEW  namespace, ConfigMap, Deployment, Service, CronJob, kustomization
deploy/kubernetes/secret.example.yaml                        NEW
deploy/kubernetes/components/mariadb/*                       NEW  optional MariaDB StatefulSet
deploy/kubernetes/overlays/with-mariadb/kustomization.yaml   NEW  base + component, namespaced
deploy/kubernetes/examples/ingress.yaml                      NEW
tests/docker/e2e.sh, Caddyfile.test, https-test.yml          NEW  PHP's, edited / unchanged
tests/docker/runner.Dockerfile     NEW  parity runner + docker CLI
tests/docker/ops-test.sh           NEW  submarine-sync and setup.sh against a real stack
tests/docker/ops.Dockerfile        NEW  Debian + the command's tools + docker CLI
tests/docker/README.md             NEW  what the docker suites are and how they differ from PHP's
tests/kubernetes/e2e.sh            NEW  kind
tests/kubernetes/overlay/kustomization.yaml                  NEW
README.md, SECURITY.md, LICENSE, .gitattributes              NEW
.gitignore                         + /.env, /config.toml, /.submarine-sync.lock
.github/workflows/ci.yml, release.yml                        NEW
docs/RELEASING.md                  NEW
CLAUDE.md, docs/superpowers/specs/2026-12-02-phase1-core-server-design.md, docs/superpowers/phase1-followups.md   updated
```

One deviation from the spec's file tree, made to fix a kustomize detail: a namespace set in a base doesn't reach a component's resources. So the spec's "base + component" combination lives in `deploy/kubernetes/overlays/with-mariadb/` (which sets `namespace:`), and the test overlay builds on that.

---

### Task 1: The access log

**Files:**
- Create: `src/http/access_log.rs`
- Modify: `src/http/mod.rs`, `Cargo.toml`

**Interfaces:**
- Produces:
  - `pub type Sink = Arc<dyn Fn(&str) + Send + Sync>`;
  - `pub fn stdout() -> Sink`;
  - `pub fn layer(router: axum::Router, sink: Sink) -> axum::Router`;
  - `pub struct Line<'a> { pub peer: Option<IpAddr>, pub at: DateTime<Utc>, pub method: &'a str, pub path: &'a str, pub version: Version, pub status: u16, pub bytes: u64, pub micros: u128 }` with `pub fn render(&self) -> String`. The rendered line ends with `\n`.
- Each request's line is sent to the sink when the response body is dropped, which happens after the body has been sent or the connection has gone away. The peer address comes from the request extension `ConnectInfo<SocketAddr>` and is `-` when that extension is missing.

Apache's format, from PHP `docker/apache.conf` and httpd 2.4's `mod_log_config.c`:

| field | value |
|---|---|
| `%a` | `useragent_ip`: the TCP peer, IPv4-mapped IPv6 shown as IPv4 (APR strips `::ffff:`) |
| `%t` | `[%02d/%s/%d:%02d:%02d:%02d %c%.2d%.2d]`, i.e. chrono `[%d/%b/%Y:%H:%M:%S +0000]` in UTC |
| `%m`, `%H` | `ap_escape_logitem(method)`, `ap_escape_logitem(protocol)` |
| `%U` | `ap_escape_logitem(r->uri)`. `r->uri` is the path with its %-escapes decoded and no query string. |
| `%>s` | final status |
| `%B` | body bytes sent, `0` when none |
| `%D` | microseconds from request to end, followed by a literal `us` |

`ap_escape_logitem` handles each byte this way:
- `\b`, `\n`, `\r`, `\t` and `\v` become a backslash plus the letter;
- `\` and `"` get a backslash in front;
- any other byte that isn't printable ASCII (below 0x20, 0x7f, or 0x80 and above) becomes `\xhh`, with lowercase hex;
- printable ASCII, the space included, is kept as it is.

- [ ] **Step 1: Add the dependency and the module**

In `Cargo.toml` `[dependencies]`, keeping alphabetical order, add:

```toml
http-body = "1"
```

In `src/http/mod.rs`, add `pub mod access_log;` before `pub mod body;`.

- [ ] **Step 2: Write the failing tests**

Create `src/http/access_log.rs` with only the test module:

```rust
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
        assert!(render(Some("::ffff:198.51.100.7"), "/", Version::HTTP_11, 0).starts_with("198.51.100.7 ["));
        assert!(render(Some("2001:db8::1"), "/", Version::HTTP_11, 0).starts_with("2001:db8::1 ["));
        assert!(render(None, "/", Version::HTTP_11, 0).starts_with("- ["));
    }

    #[test]
    fn no_body_is_zero_bytes_and_http_1_0_is_named() {
        assert!(render(None, "/health", Version::HTTP_10, 0).ends_with("\"GET /health HTTP/1.0\" 200 0 345us\n"));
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
        assert!(got[0].contains("] \"GET /x HTTP/1.1\" 200 5 "), "{}", got[0]);
        assert!(got[0].ends_with("us\n"), "{}", got[0]);
        assert!(!got[0].contains("token"), "{}", got[0]);
    }
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --lib access_log`
Expected: compile errors (`Line`, `layer`, `Sink` not defined).

- [ ] **Step 4: Implement**

Put this above the test module in `src/http/access_log.rs`:

```rust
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
    router.layer(axum::middleware::from_fn(move |req: Request, next: Next| {
        let sink = sink.clone();
        async move { record(sink, req, next).await }
    }))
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
        if s[i] == b'%' {
            if let (Some(h), Some(l)) = (hex(s.get(i + 1)), hex(s.get(i + 2))) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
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
        if let Poll::Ready(Some(Ok(frame))) = &r {
            if let Some(data) = frame.data_ref() {
                this.bytes += data.len() as u64;
            }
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
```

- [ ] **Step 5: Run the tests**

Run: `cargo test --lib access_log`
Expected: 5 tests PASS. (`tower` is still a dev-dependency here; Task 2 moves it.)

- [ ] **Step 6: fmt, clippy, full test, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && eval "$(scripts/dev-db.sh)" && cargo test
git add Cargo.toml Cargo.lock src/http/mod.rs src/http/access_log.rs
git commit -m "The access log Apache wrote for the PHP image, as a Router layer

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 2: Our own accept loop, with Apache's timeouts, in `serve`

**Files:**
- Create: `src/http/conn.rs`, `tests/conn_test.rs`
- Modify: `src/http/mod.rs`, `src/cli/serve.rs`, `Cargo.toml`

**Interfaces:**
- Consumes: `access_log::{layer, stdout}` (Task 1); `pipeline::{router, AppState}` (unchanged).
- Produces:
  - `pub struct Timeouts { pub header: Duration, pub body_idle: Duration }` (`Clone, Copy, Debug`), plus `Timeouts::APACHE` (60 s and 60 s);
  - `pub async fn serve(listener: tokio::net::TcpListener, app: axum::Router, timeouts: Timeouts, stop: tokio_util::sync::CancellationToken, grace: Duration) -> tokio::time::Instant`. It serves until `stop` is cancelled, then stops accepting and waits for open connections until `grace` after the stop. It returns that deadline.

- [ ] **Step 1: Dependencies and module**

In `Cargo.toml` `[dependencies]`, in alphabetical order, add:

```toml
hyper = { version = "1.13", features = ["server", "http1"] }
hyper-util = { version = "0.1.21", features = ["server", "http1", "server-graceful", "tokio"] }
tower = { version = "0.5.3", features = ["util"] }
```

and delete the `tower` line from `[dev-dependencies]`. If `[dev-dependencies]` is then empty, delete the header too. In `src/http/mod.rs`, add `pub mod conn;` after `pub mod body;`.

- [ ] **Step 2: Write the failing tests**

Create `tests/conn_test.rs`:

```rust
mod common;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::routing::{get, post};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use submarine_sync_server::config;
use submarine_sync_server::http::{conn, pipeline};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const SHORT: conn::Timeouts = conn::Timeouts {
    header: Duration::from_millis(500),
    body_idle: Duration::from_millis(500),
};

fn app() -> Router {
    Router::new()
        .route("/hello", get(|| async { "hello" }))
        .route(
            "/peer",
            get(|ConnectInfo(a): ConnectInfo<SocketAddr>| async move { a.to_string() }),
        )
        .route(
            "/echo",
            post(|body: Body| async move {
                match axum::body::to_bytes(body, 1 << 20).await {
                    Ok(b) => (axum::http::StatusCode::OK, b.len().to_string()),
                    Err(_) => (axum::http::StatusCode::BAD_REQUEST, "timed out".to_string()),
                }
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "done"
            }),
        )
}

async fn start(
    app: Router,
) -> (
    SocketAddr,
    CancellationToken,
    tokio::task::JoinHandle<tokio::time::Instant>,
) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let stop = CancellationToken::new();
    let h = tokio::spawn(conn::serve(l, app, SHORT, stop.clone(), Duration::from_secs(2)));
    (addr, stop, h)
}

async fn send(addr: SocketAddr, bytes: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(bytes).await.unwrap();
    s
}

/// Everything until the server closes the connection; None if it is still open after `wait`.
async fn read_to_close(s: &mut TcpStream, wait: Duration) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    tokio::time::timeout(wait, s.read_to_end(&mut out))
        .await
        .ok()?
        .ok()?;
    Some(out)
}

#[tokio::test]
async fn a_request_gets_its_answer_and_the_peer_address() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(addr, b"GET /peer HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await;
    let out = read_to_close(&mut s, Duration::from_secs(3)).await.expect("closed");
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
    assert!(text.contains("127.0.0.1:"), "{text}");
}

#[tokio::test]
async fn a_head_that_never_ends_is_dropped_without_an_answer() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(addr, b"GET /hello HTTP/1.1\r\nHost: x\r\n").await;
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("the server should close it");
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
}

#[tokio::test]
async fn an_idle_kept_alive_connection_is_dropped() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(addr, b"GET /hello HTTP/1.1\r\nHost: x\r\n\r\n").await;
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    while !String::from_utf8_lossy(&got).ends_with("hello") {
        let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "closed before the answer");
        got.extend_from_slice(&buf[..n]);
    }
    let rest = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("the server should close the idle connection");
    assert!(rest.is_empty());
}

#[tokio::test]
async fn a_body_that_stops_coming_is_dropped() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(
        addr,
        b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\nonly part",
    )
    .await;
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("the server should close it");
    assert!(!String::from_utf8_lossy(&out).contains("200 OK"));
}

#[tokio::test]
async fn a_slow_but_steady_body_is_fine() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(
        addr,
        b"POST /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 4\r\n\r\n",
    )
    .await;
    // Each wait is under the limit; all four together are over it.
    for b in [b"a", b"b", b"c", b"d"] {
        tokio::time::sleep(Duration::from_millis(300)).await;
        s.write_all(b).await.unwrap();
    }
    let out = read_to_close(&mut s, Duration::from_secs(3)).await.expect("closed");
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
    assert!(text.ends_with("\r\n\r\n4"), "{text}");
}

#[tokio::test]
async fn stop_finishes_the_request_in_flight_and_takes_no_new_ones() {
    let (addr, stop, h) = start(app()).await;
    let mut s = send(addr, b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.cancel();
    let out = read_to_close(&mut s, Duration::from_secs(3)).await.expect("closed");
    assert!(String::from_utf8_lossy(&out).ends_with("done"));
    tokio::time::timeout(Duration::from_secs(3), h).await.unwrap().unwrap();
    assert!(TcpStream::connect(addr).await.is_err());
}

/// In the image the server listens on [::]:8080, where IPv4 clients arrive as ::ffff:a.b.c.d.
/// The rate limits (and clientIp, the panel) must still see the IPv4 address.
#[tokio::test]
async fn ipv4_through_a_dual_stack_listener_is_keyed_as_ipv4() {
    let Some(pool) = common::test_pool().await else { return };
    let Ok(l) = TcpListener::bind("[::]:0").await else {
        eprintln!("no IPv6 here: skipped");
        return;
    };
    let port = l.local_addr().unwrap().port();
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let state = Arc::new(pipeline::AppState {
        config: Arc::new(c),
        pool: pool.clone(),
        tasks: Default::default(),
    });
    let stop = CancellationToken::new();
    tokio::spawn(conn::serve(
        l,
        pipeline::router(state),
        SHORT,
        stop.clone(),
        Duration::from_secs(1),
    ));
    let hits = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT CAST(COALESCE(SUM(hits), 0) AS SIGNED) FROM rate_limits WHERE bucket = 'global:ip:127.0.0.1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = hits().await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let out = read_to_close(&mut s, Duration::from_secs(10)).await.unwrap();
    assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"));
    assert!(hits().await > before);
    let mapped: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM rate_limits WHERE bucket LIKE 'global:ip:::ffff:%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mapped, 0);
    stop.cancel();
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --test conn_test`
Expected: compile error (`conn` not found in `http`).

- [ ] **Step 4: Implement `src/http/conn.rs`**

```rust
//! The listening socket, where Apache stood in the PHP image: HTTP/1 only (no mod_http2),
//! Apache's `Timeout 60` on reading a request's head (also the wait for the next request on a
//! kept-alive connection) and on each wait for more of its body, the peer's address for
//! `ConnectInfo`, and a graceful stop.

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::{Instant, Sleep};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// Reading a request's head, and waiting for the next one on a kept-alive connection.
    pub header: Duration,
    /// Each wait for more of a request's body.
    pub body_idle: Duration,
}

impl Timeouts {
    /// Apache's `Timeout 60` (docker/security.conf in the PHP repo).
    pub const APACHE: Timeouts = Timeouts {
        header: Duration::from_secs(60),
        body_idle: Duration::from_secs(60),
    };
}

/// Serve `app` on `listener` until `stop` is cancelled. Then stop accepting, and let the
/// open connections finish until `grace` has passed since the stop. Returns that deadline.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    timeouts: Timeouts,
    stop: CancellationToken,
    grace: Duration,
) -> Instant {
    let graceful = GracefulShutdown::new();
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(timeouts.header);
    loop {
        let (stream, peer) = tokio::select! {
            _ = stop.cancelled() => break,
            r = listener.accept() => match r {
                Ok(x) => x,
                // Out of file descriptors and the like: wait, as axum::serve does.
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
        };
        let _ = stream.set_nodelay(true);
        let app = app.clone();
        let idle = timeouts.body_idle;
        let svc = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
            let mut req = req.map(|b| Body::new(IdleTimeout::new(Box::pin(b), idle)));
            req.extensions_mut().insert(ConnectInfo(peer));
            tower::ServiceExt::oneshot(app.clone(), req)
        });
        let conn = graceful.watch(http.serve_connection(TokioIo::new(stream), svc));
        tokio::spawn(async move {
            // A timed-out or broken connection just ends; Apache logs those only at "info".
            let _ = conn.await;
        });
    }
    drop(listener);
    let deadline = Instant::now() + grace;
    let _ = tokio::time::timeout_at(deadline, graceful.shutdown()).await;
    deadline
}

/// A request body that fails when the client sends nothing more for `idle`.
struct IdleTimeout<B> {
    inner: B,
    idle: Duration,
    sleep: Pin<Box<Sleep>>,
}

impl<B> IdleTimeout<B> {
    fn new(inner: B, idle: Duration) -> Self {
        IdleTimeout {
            inner,
            idle,
            sleep: Box::pin(tokio::time::sleep(idle)),
        }
    }
}

#[derive(Debug)]
struct BodyTimedOut;

impl std::fmt::Display for BodyTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request body stopped coming")
    }
}

impl std::error::Error for BodyTimedOut {}

impl<B> HttpBody for IdleTimeout<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(r) => {
                let next = Instant::now() + this.idle;
                this.sleep.as_mut().reset(next);
                Poll::Ready(r.map(|f| f.map_err(Into::into)))
            }
            Poll::Pending => match this.sleep.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Some(Err(Box::new(BodyTimedOut)))),
                Poll::Pending => Poll::Pending,
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
```

If the compiler rejects `tower::ServiceExt::oneshot(app.clone(), req)` as the service's future, wrap it: `let app = app.clone(); async move { tower::ServiceExt::oneshot(app, req).await }`. The error type stays `Infallible`.

- [ ] **Step 5: Run the conn tests**

Run: `eval "$(scripts/dev-db.sh)" && cargo test --test conn_test`
Expected: all 7 PASS.

If `an_idle_kept_alive_connection_is_dropped` fails, hyper's head timeout does not cover keep-alive idle in this version. Stop and report it (BLOCKED, with the test output). Do not weaken the test.

- [ ] **Step 6: Use it in `serve`**

Replace the body of `run` in `src/cli/serve.rs`, from `let state = …` to the end of the function, with:

```rust
    let state = std::sync::Arc::new(crate::http::pipeline::AppState {
        config: std::sync::Arc::new(config),
        pool,
        tasks: Default::default(),
    });
    let app = crate::http::access_log::layer(
        crate::http::pipeline::router(state.clone()),
        crate::http::access_log::stdout(),
    );
    // SIGTERM or Ctrl-C: stop accepting, then give in-flight requests and the spawned
    // tasks 30 s in total; whatever is still running after that is dropped.
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn({
        let stop = stop.clone();
        async move {
            shutdown_signal().await;
            stop.cancel();
        }
    });
    let deadline = crate::http::conn::serve(
        listener,
        app,
        crate::http::conn::Timeouts::APACHE,
        stop,
        std::time::Duration::from_secs(30),
    )
    .await;
    state.tasks.close();
    let _ = tokio::time::timeout_at(deadline, state.tasks.wait()).await;
    0
}
```

Keep `shutdown_signal()` and the config/pool/listener code above it unchanged.

- [ ] **Step 7: Check the parity suites**

Run: `scripts/parity.sh`
Expected: it ends with `ALL SUITES PASS`.

Then check the access log and that no token reached the log:

```bash
grep -cE '^127\.0\.0\.1 \[[0-9]{2}/[A-Z][a-z]{2}/[0-9]{4}:[0-9:]{8} \+0000\] "GET /health HTTP/1\.1" 200 [0-9]+ [0-9]+us$' target/parity/server.log
grep -E '[0-9a-f]{48}' target/parity/server.log
```

Expected: the first count is above 0, and the second command prints nothing.

- [ ] **Step 8: fmt, clippy, full test, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add Cargo.toml Cargo.lock src/http/mod.rs src/http/conn.rs src/cli/serve.rs tests/conn_test.rs
git commit -m "serve: own accept loop with Apache's Timeout 60, HTTP/1 only, and the access log

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 3: `cron --loop` ends on SIGTERM

**Files:**
- Modify: `src/cli/cron.rs:7-16`, `tests/cli_usage.rs`

In a container, `cron --loop` is PID 1. PID 1 gets no default SIGTERM action, so without this change `docker stop` waits 10 s and then kills it. A SIGTERM that arrives during a pass ends the loop right after that pass. The output text does not change.

- [ ] **Step 1: Write the failing test** (append to `tests/cli_usage.rs`)

```rust
#[test]
fn cron_loop_ends_on_sigterm_between_passes() {
    // No token pepper: the pass reports the settings problem and the loop waits for the next hour.
    let mut child = bin()
        .args(["cron", "--loop"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("SUBMARINE_CONFIG_FILE", "/nonexistent/config.toml")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(std::time::Instant::now() < deadline, "still running 5 s after SIGTERM");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0), "{status:?}");
}
```

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test --test cli_usage cron_loop_ends_on_sigterm`
Expected: FAIL. The process dies from the signal, so `status.code()` is `None`.

- [ ] **Step 3: Implement** (replace `run` in `src/cli/cron.rs`)

```rust
pub async fn run(args: &[String]) -> i32 {
    let looping = args.iter().any(|a| a == "--loop");
    if !looping {
        return pass().await;
    }
    // In a container this is PID 1, which nothing ends on SIGTERM by default. It is taken
    // here, and the loop ends between passes; one that arrives during a pass ends it after.
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[cron] {e}");
            return 1;
        }
    };
    loop {
        pass().await;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
            _ = term.recv() => return 0,
            _ = tokio::signal::ctrl_c() => return 0,
        }
    }
}
```

- [ ] **Step 4: Run the test**

Run: `cargo test --test cli_usage`
Expected: all PASS.

- [ ] **Step 5: fmt, clippy, full test, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add src/cli/cron.rs tests/cli_usage.rs
git commit -m "cron --loop ends on SIGTERM between passes (PID 1 in the container)

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 4: The image, the entrypoint and the compose file

**Files:**
- Create: `Dockerfile`, `.dockerignore`, `docker/entrypoint.sh`, `docker-compose.yml`, `Caddyfile`
- Modify: `Cargo.toml` (version), `Cargo.lock`

- [ ] **Step 1: Version 1.0.0**

In `Cargo.toml`, change `version = "0.1.0"` to `version = "1.0.0"`. Run `cargo build` so that `Cargo.lock` follows.

- [ ] **Step 2: `docker/entrypoint.sh`** (mode 0755 in git: `chmod 755`)

```sh
#!/bin/sh
# Submarine sync server — container start. The web server first makes or
# updates the database tables (waiting for the database to come up); any
# other command (the cron loop, submarine-sync-server admin) runs as it is.
set -e
if [ "$1" = "submarine-sync-server" ] && [ "$2" = "serve" ]; then
    # IPv6 and IPv4 both, as Apache's "Listen 8080" in the PHP image, where
    # the container has IPv6 at all (SUBMARINE_IPV6=true gives it an address).
    if [ -z "${SUBMARINE_LISTEN:-}" ] && [ -e /proc/net/if_inet6 ]; then
        export SUBMARINE_LISTEN='[::]:8080'
    fi
    submarine-sync-server migrate --wait=90
fi
exec "$@"
```

- [ ] **Step 3: `Dockerfile`**

```dockerfile
# Submarine sync server — the server and its commands in one image. The
# database runs in its own container (see docker-compose.yml).
#
# The program is compiled on the machine that builds the image, for the
# image's platform, so "docker buildx build --platform linux/amd64,linux/arm64 ."
# makes both without emulating the compiler.
FROM --platform=$BUILDPLATFORM rust:1.97-trixie AS build
ARG TARGETARCH
WORKDIR /src
RUN set -eux; \
    case "$TARGETARCH" in \
        amd64) target=x86_64-unknown-linux-gnu; gcc=x86-64-linux-gnu; libc=amd64 ;; \
        arm64) target=aarch64-unknown-linux-gnu; gcc=aarch64-linux-gnu; libc=arm64 ;; \
        *) echo "No build for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    if [ "$(dpkg --print-architecture)" != "$TARGETARCH" ]; then \
        apt-get update; \
        apt-get install -y --no-install-recommends "gcc-$gcc" "libc6-dev-$libc-cross"; \
        rm -rf /var/lib/apt/lists/*; \
    fi; \
    rustup target add "$target"; \
    echo "$target" > /target
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
# The dependencies first, in a layer of their own: a change to the server's
# code doesn't compile them again.
COPY Cargo.toml Cargo.lock ./
RUN set -eux; \
    mkdir src; echo 'fn main() {}' > src/main.rs; touch src/lib.rs; \
    cargo build --release --locked --target "$(cat /target)"; \
    rm -rf src
COPY schema.sql config.example.toml ./
COPY src ./src
RUN set -eux; \
    touch src/main.rs src/lib.rs; \
    cargo build --release --locked --target "$(cat /target)"; \
    cp "target/$(cat /target)/release/submarine-sync-server" /submarine-sync-server

# The program alone, to run it without Docker:
#   docker buildx build --target bin --output type=local,dest=. .
FROM scratch AS bin
COPY --from=build /submarine-sync-server /

FROM debian:trixie-slim
LABEL org.opencontainers.image.title="Submarine sync server" \
      org.opencontainers.image.source="https://github.com/lxtsuddy/submarine-sync-server-rs" \
      org.opencontainers.image.licenses="MIT"
# curl is for the health check below. Nothing else is needed: the mail's TLS
# carries its own root certificates.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends curl; \
    rm -rf /var/lib/apt/lists/*
COPY --from=build --chmod=0755 /submarine-sync-server /usr/local/bin/submarine-sync-server
COPY --chmod=0755 docker/entrypoint.sh /usr/local/bin/submarine-entrypoint

# Tells the admin panel's "browser on this machine" rule that connections from
# the host arrive from the container's gateway (src/util.rs, docker_gateway).
ENV SUBMARINE_IN_DOCKER=1

USER www-data
EXPOSE 8080
# Under SUBMARINE_BASE_PATH when one is set (without the trailing slashes the
# server drops too), or /health answers 404 and the app counts as unhealthy.
HEALTHCHECK --interval=30s --timeout=5s --start-period=90s --retries=3 \
    CMD curl -fsS -o /dev/null "http://127.0.0.1:8080$(printf '%s' "${SUBMARINE_BASE_PATH:-}" | sed 's#[[:space:]/]*$##; s#^[[:space:]]*##')/health" || exit 1
ENTRYPOINT ["submarine-entrypoint"]
CMD ["submarine-sync-server", "serve"]
```

The `HEALTHCHECK` lines must be byte for byte the same as in PHP `Dockerfile`. Check it: `diff <(sed -n '/^HEALTHCHECK/,/health/p' Dockerfile) <(sed -n '/^HEALTHCHECK/,/health/p' /home/suddy/submarine-sync-server/Dockerfile)` prints nothing.

- [ ] **Step 4: `.dockerignore`** (a whitelist: only what the build needs is sent to Docker)

```
# Only what the image is built from; everything else stays out (.env and
# config.toml hold secrets, target/ is large).
*
!Cargo.toml
!Cargo.lock
!schema.sql
!config.example.toml
!src
!docker/entrypoint.sh
```

- [ ] **Step 5: `Caddyfile`**

Copy PHP `Caddyfile` unchanged: `cp /home/suddy/submarine-sync-server/Caddyfile Caddyfile`.

- [ ] **Step 6: `docker-compose.yml`**: copy PHP `docker-compose.yml`, then apply these edits

1. In the header comment, after the line `#   ./setup.sh                              # makes .env with random secrets`, add this line:
   ```
   #   docker compose pull                     # the server's image (or: docker compose build)
   ```
2. app: replace
   ```yaml
       build: .
       image: ${SUBMARINE_IMAGE:-submarine-sync-server:local}
       restart: unless-stopped
   ```
   with
   ```yaml
       build: .
       image: ${SUBMARINE_IMAGE:-ghcr.io/lxtsuddy/submarine-sync-server-rs:1.0.0}
       restart: unless-stopped
       # serve finishes the requests in flight for up to 30 s after SIGTERM.
       stop_grace_period: 35s
   ```
3. app: replace
   ```yaml
       tmpfs:
         - /tmp
         - /var/run/apache2
         - /var/lock/apache2
   ```
   with
   ```yaml
       tmpfs:
         - /tmp
   ```
4. cron: replace `image: ${SUBMARINE_IMAGE:-submarine-sync-server:local}` with `image: ${SUBMARINE_IMAGE:-ghcr.io/lxtsuddy/submarine-sync-server-rs:1.0.0}`. Replace `pull_policy: never   # built by the app service` with `pull_policy: never   # the app service's image, pulled or built for it`.
5. cron: replace `command: ["php", "bin/cron.php", "--loop"]` with `command: ["submarine-sync-server", "cron", "--loop"]`.

Nothing else changes. `diff /home/suddy/submarine-sync-server/docker-compose.yml docker-compose.yml` must show only these five hunks.

- [ ] **Step 7: Build the image and check it**

```bash
docker build -t submarine-sync-server:dev .
docker run --rm submarine-sync-server:dev submarine-sync-server help; echo "exit $?"
docker run --rm --entrypoint id submarine-sync-server:dev -un
docker run --rm --entrypoint printenv submarine-sync-server:dev SUBMARINE_IN_DOCKER
```

Expected:
- the build succeeds;
- the usage text is printed, followed by `exit 0`;
- `www-data`;
- `1`.

- [ ] **Step 8: Check the cross-compiled arm64 binary**

```bash
docker buildx build --platform linux/arm64 --target bin --output type=local,dest=target/docker-arm64 .
file target/docker-arm64/submarine-sync-server
```

Expected: `ELF 64-bit LSB pie executable, ARM aarch64`. The build stage runs on the build platform, so no emulation is needed.

If the default builder refuses a foreign `--platform`, create one first with `docker buildx create --name submarine-cross --use` and run the build again; then switch back with `docker buildx use default` and remove it with `docker buildx rm submarine-cross`.

- [ ] **Step 9: Compose file is valid**

```bash
SUBMARINE_DB_PASSWORD=x MARIADB_ROOT_PASSWORD=y SUBMARINE_TOKEN_PEPPER=z docker compose --env-file /dev/null config -q && echo ok
```

Expected: `ok`.

- [ ] **Step 10: Commit**

```bash
git add Cargo.toml Cargo.lock Dockerfile .dockerignore docker/entrypoint.sh docker-compose.yml Caddyfile
git commit -m "The Docker image, its entrypoint, and the compose file for the Rust server

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 5: The Docker end-to-end suite

**Files:**
- Create: `tests/docker/e2e.sh`, `tests/docker/runner.Dockerfile`, `tests/docker/Caddyfile.test`, `tests/docker/https-test.yml`, `tests/docker/README.md`

- [ ] **Step 1: Copy the unchanged files**

```bash
mkdir -p tests/docker
cp /home/suddy/submarine-sync-server/tests/docker/Caddyfile.test /home/suddy/submarine-sync-server/tests/docker/https-test.yml tests/docker/
```

- [ ] **Step 2: `tests/docker/runner.Dockerfile`**

```dockerfile
# The parity runner (PHP 8.4 CLI) with Docker's command line, so the PHP test
# scripts can run in a container and reach the stack under test through the
# host's Docker. tests/docker/e2e.sh builds it.
FROM submarine-parity-runner
COPY --from=docker:29-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker:29-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
```

- [ ] **Step 3: `tests/docker/e2e.sh`** (copy PHP `tests/docker/e2e.sh`, then make it this file)

```sh
#!/bin/sh
# End-to-end check of the Docker setup, from the repository's folder, on a
# machine with Docker, openssl and curl (the PHP test scripts run in a
# container):
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh
#
# It runs its own compose project ("submarine-e2e") with its own settings file
# (made in a temporary folder, random secrets, a test admin password), its own
# image tag (submarine-sync-server:e2e, built here) and its own ports
# (127.0.0.1:18080, and 18443 for Caddy with its own test CA). It never reads
# or changes .env, and it never touches the project you run for real. At the
# end it removes its containers and volumes (keep them with SUBMARINE_E2E_KEEP=1).
# tests/docker/README.md lists how it differs from the PHP repo's.
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This starts and removes a test stack (project submarine-e2e). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
secret() { openssl rand -hex "$1" 2>/dev/null || head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }

WORK=$(mktemp -d)
ENVF="$WORK/e2e.env"
ADMIN_PW="e2e admin $(secret 8)"
cat > "$ENVF" <<EOF
SUBMARINE_IMAGE=submarine-sync-server:e2e
SUBMARINE_DB_PASSWORD=$(secret 16)
MARIADB_ROOT_PASSWORD=$(secret 16)
SUBMARINE_TOKEN_PEPPER=$(secret 32)
SUBMARINE_HTTP_PORT=18080
SUBMARINE_TRUSTED_PROXIES=caddy
SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1
SUBMARINE_TOKEN_TTL_DAYS=30
SUBMARINE_QUOTA_RECORDS=12345
SUBMARINE_QUOTA_PROFILES=77
SUBMARINE_QUOTA_SHARES=7
SUBMARINE_MAIL_PER_HOUR=66
SUBMARINE_SMTP_VERIFY_PEER=false
SUBMARINE_KEYS_NEED_PASSWORD=false
EOF
chmod 600 "$ENVF"
dc="docker compose -p submarine-e2e --env-file $ENVF -f docker-compose.yml"
dch="$dc -f tests/docker/https-test.yml --profile https"
cleanup() {
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        $dch down -v --remove-orphans >/dev/null 2>&1
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT
healthy() {
    for i in $(seq 1 60); do
        [ "$(docker inspect -f '{{.State.Health.Status}}' "$($dc ps -q app)" 2>/dev/null)" = healthy ] && return 0
        sleep 3
    done
    return 1
}

# The PHP smoke test runs in a container (there is no PHP here): the parity
# runner with Docker's command line, on the host's network, with this folder
# and $WORK at the same paths, so $dc works the same inside it.
docker build -q -t submarine-parity-runner tests/parity >/dev/null || exit 1
docker build -q -t submarine-e2e-runner -f tests/docker/runner.Dockerfile tests/docker >/dev/null || exit 1
smoke() {  # $1: the server's address; $2: 1 to accept Caddy's test CA
    docker run --rm --network host -v /var/run/docker.sock:/var/run/docker.sock \
        -v "$PWD:$PWD" -v "$WORK:$WORK" -w "$PWD" \
        -e SUBMARINE_TEST_URL="$1" -e SUBMARINE_TEST_INSECURE="${2:-}" \
        -e SUBMARINE_TEST_ADMIN_CMD="$dc exec -T app submarine-sync-server admin" \
        submarine-e2e-runner php tests/parity/smoke-test.php
}

echo "---- build and start (project submarine-e2e)"
$dc build -q app || exit 1
$dc up -d || exit 1
healthy
HASH=$(printf '%s\n%s\n' "$ADMIN_PW" "$ADMIN_PW" | $dc run --rm -T --no-deps app submarine-sync-server admin hash-password \
    | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
echo "SUBMARINE_ADMIN_PASSWORD_HASH='$HASH'" >> "$ENVF"
$dc up -d
healthy
is "app healthy" "$(docker inspect -f '{{.State.Health.Status}}' "$($dc ps -q app)")" healthy

echo "---- every setting reaches the app"
ENVS=$($dc exec -T app env | tr -d '\r')
for kv in SUBMARINE_TOKEN_TTL_DAYS=30 SUBMARINE_QUOTA_RECORDS=12345 SUBMARINE_QUOTA_PROFILES=77 \
    SUBMARINE_QUOTA_SHARES=7 SUBMARINE_MAIL_PER_HOUR=66 SUBMARINE_SMTP_VERIFY_PEER=false \
    SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 SUBMARINE_KEYS_NEED_PASSWORD=false SUBMARINE_TRUSTED_PROXIES=caddy; do
  is "$kv in the app's environment" "$(printf '%s\n' "$ENVS" | grep -cx "$kv")" 1
done
is "the admin password hash in the app's environment" "$(printf '%s\n' "$ENVS" | grep -c '^SUBMARINE_ADMIN_PASSWORD_HASH=.2y.12.')" 1

echo "---- smoke test over http://127.0.0.1:18080"
smoke http://127.0.0.1:18080 || fails=$((fails + 1))

echo "---- what is served"
for p in /.htaccess /.user.ini /index.php /src/api.php /bin/admin.php /config.example.php /schema.sql /../config.php; do
  c=$(code "http://127.0.0.1:18080$p")
  case "$c" in 403|404) pass "$p not served ($c)";; *) fail "$p answered $c";; esac
done
is "an unknown path is the API's JSON 404" "$(curl -s http://127.0.0.1:18080/nothing | head -c 20)" '{"error":"no_route",'
is "no Server header" "$(curl -s -D - -o /dev/null http://127.0.0.1:18080/health | grep -ci '^server:')" 0
is "no X-Powered-By" "$(curl -s -D - -o /dev/null http://127.0.0.1:18080/health | grep -ci '^x-powered-by')" 0
is "TRACE does not echo the request" "$(curl -s -X TRACE -H 'X-E2e-Marker: e2e-trace-7f3a' http://127.0.0.1:18080/health | grep -c 'e2e-trace-7f3a')" 0
is "a sync body over 6 MB is refused" "$(head -c 7000000 /dev/zero | curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' --data-binary @- http://127.0.0.1:18080/sync)" 413

echo "---- the admin panel over plain http (SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 here)"
is "at http://127.0.0.1:18080/admin (this machine): the sign-in page" "$(curl -s http://127.0.0.1:18080/admin | grep -c 'Admin password')" 1
is "with another host name: refused" "$(code -H 'Host: sync.example.test' http://127.0.0.1:18080/admin)" 403
is "through a proxy (X-Forwarded-For), even to localhost: refused" "$(code -H 'X-Forwarded-For: 203.0.113.9' http://127.0.0.1:18080/admin)" 403
# (The PHP suite also compared Util::dockerGateway() with the gateway here; that is a Rust
# unit test now. The sign-in page above shows the rule works for the host.)
is "another container saying Host: localhost is not this machine" \
  "$($dc exec -T db bash -c 'exec 3<>/dev/tcp/app/8080 && printf "GET /admin HTTP/1.0\r\nHost: localhost\r\n\r\n" >&3 && head -n 1 <&3' 2>/dev/null | tr -d '\r' | cut -d' ' -f2)" 403

echo "---- the container"
for s in app db cron; do
  is "$s keeps at most 3 log files of 10 MB" "$(docker inspect -f '{{.HostConfig.LogConfig.Type}} {{index .HostConfig.LogConfig.Config "max-size"}} {{index .HostConfig.LogConfig.Config "max-file"}}' "$($dc ps -q $s)")" "json-file 10m 3"
done
is "runs as www-data" "$($dc exec -T app id -un | tr -d '\r')" www-data
is "read-only file system" "$($dc exec -T app sh -c 'touch /usr/local/bin/x 2>/dev/null && echo writable || echo read-only' | tr -d '\r')" read-only
is "the database has no published port" "$(docker inspect -f '{{json .HostConfig.PortBindings}}' "$($dc ps -q db)")" "{}"
is "the app port is on 127.0.0.1 only" "$(docker port "$($dc ps -q app)" 8080 | head -1 | cut -d: -f1)" 127.0.0.1
is "the access log leaves out query strings" "$($dc logs --no-color app 2>/dev/null | grep -c 'token=')" 0
is "the access log has the verify request" "$([ "$($dc logs --no-color app 2>/dev/null | grep -c '/auth/verify ')" -gt 0 ] && echo yes)" yes
is "the access log is in Apache's format" "$([ "$($dc logs --no-color --no-log-prefix app 2>/dev/null | grep -cE '^[0-9a-f.:]+ \[[0-9]{2}/[A-Z][a-z]{2}/[0-9]{4}:[0-9]{2}:[0-9]{2}:[0-9]{2} \+0000\] "GET /health HTTP/1\.1" 200 [0-9]+ [0-9]+us$')" -gt 0 ] && echo yes)" yes
is "cron ran" "$([ "$($dc logs --no-color cron 2>/dev/null | grep -c 'expired sign-ins')" -gt 0 ] && echo yes)" yes

echo "---- through Caddy (https profile, test CA)"
$dch up -d caddy
for i in $(seq 1 30); do
  [ "$(code -k https://localhost:18443/health)" = 200 ] && break
  sleep 2
done
is "https://localhost:18443/health" "$(code -k https://localhost:18443/health)" 200
is "Caddy runs with no capabilities but NET_BIND_SERVICE" "$(docker inspect -f '{{json .HostConfig.CapDrop}} {{json .HostConfig.CapAdd}}' "$($dch ps -q caddy)")" '["ALL"] ["NET_BIND_SERVICE"]'
smoke https://localhost:18443 1 || fails=$((fails + 1))
CADDY_IP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$($dch ps -q caddy)")
curl -sk -o /dev/null https://localhost:18443/health
ROWS=$($dc exec -T db sh -c 'mariadb -uroot -p"$MARIADB_ROOT_PASSWORD" -N -e "SELECT bucket FROM submarine.rate_limits WHERE bucket LIKE \"global:ip:%\""' | tr -d '\r')
case "$ROWS" in *"global:ip:$CADDY_IP"*) fail "rate limits count Caddy's address ($CADDY_IP), not the client's";; *) pass "rate limits count the client's address, not Caddy's ($CADDY_IP)";; esac
R='--resolve sync.example.test:18443:127.0.0.1'
is "the panel over HTTPS with a real host name" "$(curl -sk $R https://sync.example.test:18443/admin | grep -c 'Admin password')" 1
J="$WORK/cookies"
curl -sk $R -c "$J" -o /dev/null --data-urlencode "do=login" --data-urlencode "password=$ADMIN_PW" https://sync.example.test:18443/admin
is "signed in: a __Host- cookie, Secure" "$(grep -c '__Host-submarine_admin' "$J") $(awk '$6=="__Host-submarine_admin"{print $4}' "$J")" "1 TRUE"
is "the dashboard" "$(curl -sk $R -b "$J" https://sync.example.test:18443/admin | grep -c 'Invite someone')" 1
is "admin check lists the client addresses it saw" "$($dc exec -T app submarine-sync-server admin check | grep -c '^Client addresses in the last hour')" 1

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails
```

- [ ] **Step 4: Run it**

Run: `SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh`
Expected: every line `PASS`, ending in `ALL PASS`. The first build takes several minutes.

If a check fails, fix the cause in the image or the compose file, not in the check. The exceptions are the checks this task changed on purpose, which are listed in Step 5.

- [ ] **Step 5: `tests/docker/README.md`**

```markdown
# Docker suites

Run from the repository's folder, on a machine with Docker, curl and openssl. Both suites start
and remove their own stacks; neither touches `.env` or the project you run for real.

    SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh        # the image, compose, Caddy
    SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh   # setup.sh and the submarine-sync command

Each prints `PASS`/`FAIL` lines and ends with `ALL PASS` or `N FAILED` (the exit code is the number of
failures). `SUBMARINE_E2E_KEEP=1` keeps the stack for a look afterwards.

## e2e.sh against the PHP repo's

`e2e.sh` is PHP `tests/docker/e2e.sh` (commit `8fcd6f5`) with these changes, in the four kinds of
`tests/parity/README.md`:

- **PHP runs in a container.** The host has no PHP. `smoke-test.php` (the copy in `tests/parity/`)
  runs in `submarine-e2e-runner` (`runner.Dockerfile`: the parity runner plus Docker's command line),
  on the host's network, with Docker's socket, and with this folder and the temporary folder at the
  same paths, so `SUBMARINE_TEST_ADMIN_CMD` is the same `docker compose … exec` command as before.
  `e2e.sh` builds both images itself.
- **PHP commands become Rust ones** (kind 3):
  - the admin password hash comes from `submarine-sync-server admin hash-password`, with the
    password on its standard input twice, instead of `php -r password_hash(…)`;
  - `php bin/admin.php` becomes `submarine-sync-server admin`.
- **In-process PHP checks** (kind 4):
  - "every setting reaches the app" ran PHP's `Config::load` inside the container. It now checks
    that the container's environment has the values (compose's part); the environment-to-settings
    mapping is `tests/deploy_test.rs` and the config unit tests.
  - The `Util::dockerGateway()` comparison is gone: it is the unit test
    `util::tests::the_gateway_rule_is_only_for_the_docker_image` (phase 2). The two behaviour checks
    around it stay: the host gets the sign-in page, and another container gets 403.
- **Apache's settings become the server's own:**
  - "Server header says only Apache" became "no Server header";
  - the 7 MB body is refused by the server's own cap for `/sync`, not by Apache's `LimitRequestBody`;
  - new: TRACE doesn't echo the request (Apache's `TraceEnable Off`);
  - new: the access log is in Apache's format.
- The read-only check touches `/usr/local/bin/x` (the program's folder) instead of `/var/www/submarine/x`.
- The image is built here as `submarine-sync-server:e2e`; nothing is pulled from ghcr.io.

The PHP-only paths in "what is served" (`/.htaccess`, `/index.php`, …) stay: the Rust server answers
404 for them, as it should.
```

- [ ] **Step 6: Commit**

```bash
chmod 755 tests/docker/e2e.sh
git add tests/docker
git commit -m "Docker end-to-end suite, from the PHP repo's, for the Rust image

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 6: `submarine-sync`, `install.sh`, `setup.sh`, `.env.example` and the backup timer

**Files:**
- Create: `submarine-sync`, `install.sh`, `setup.sh`, `.env.example`, `deploy/systemd/submarine-sync-backup.service`, `deploy/systemd/submarine-sync-backup.timer`

- [ ] **Step 1: Copy them**

```bash
P=/home/suddy/submarine-sync-server
cp $P/submarine-sync $P/install.sh $P/setup.sh $P/.env.example .
mkdir -p deploy/systemd && cp $P/deploy/systemd/submarine-sync-backup.service $P/deploy/systemd/submarine-sync-backup.timer deploy/systemd/
chmod 755 submarine-sync install.sh setup.sh
```

The two systemd files stay unchanged.

- [ ] **Step 2: Edit `submarine-sync`** (exactly these replacements)

1. `Accounts (the same as php bin/admin.php in the app container)` → `Accounts (the same as submarine-sync-server admin in the app container)`
2. `# Wait for the app to be healthy (it runs migrate.php first). $1: seconds.` → `# Wait for the app to be healthy (it runs submarine-sync-server migrate first). $1: seconds.`
3. After the `need_docker()` function (before `dc() { docker compose "$@"; }`), insert:
   ```bash
   # The app's image: the release's, from its registry; where that can't be
   # reached, built here from this folder (slower, and it needs more memory).
   image_get() {
       dc pull --quiet app && return 0
       warn "Couldn't download the server image; building it here instead (a few minutes; about 2 GB of memory or swap)."
       dc build app
   }
   ```
4. In `cmd_admin`:
   - `cmd_admin() {  # bin/admin.php in the app container` → `cmd_admin() {  # submarine-sync-server admin in the app container`
   - `dc run --rm -T --no-deps app php bin/admin.php check` → `dc run --rm -T --no-deps app submarine-sync-server admin check`
   - `healthy|unhealthy|starting) dc_exec app php bin/admin.php "$@" ;;` → `healthy|unhealthy|starting) dc_exec app submarine-sync-server admin "$@" ;;`
5. In `cmd_admin_password`, replace these two lines
   ```bash
       # The password goes to PHP on its standard input, never on a command line.
       hash=$(printf '%s' "$pw" | dc run --rm -T --no-deps app php -r 'echo password_hash(stream_get_contents(STDIN), PASSWORD_DEFAULT);')
   ```
   with
   ```bash
       # The password goes to the program on its standard input (twice: it asks
       # for it again), never on a command line.
       hash=$(printf '%s\n%s\n' "$pw" "$pw" | dc run --rm -T --no-deps app submarine-sync-server admin hash-password \
           | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
   ```
6. In `cmd_update`:
   - `[ -n "$target" ] || target=origin/main` → `[ -n "$target" ] || target=origin/master`
   - replace
     ```bash
         # --pull: the base images' newest builds (security fixes) for the same
         # pinned versions; without it when Docker Hub can't be reached.
         dc pull --quiet db >/dev/null 2>&1 || true
         if https_on; then dc pull --quiet caddy >/dev/null 2>&1 || true; fi
         if ! { { dc build --pull app || dc build app; } && dc up -d --remove-orphans && wait_healthy 240; }; then
     ```
     with
     ```bash
         # The database's and Caddy's newest builds (security fixes) for the same
         # pinned versions; skipped when Docker Hub can't be reached.
         dc pull --quiet db >/dev/null 2>&1 || true
         if https_on; then dc pull --quiet caddy >/dev/null 2>&1 || true; fi
         if ! { image_get && dc up -d --remove-orphans && wait_healthy 240; }; then
     ```
   - `dc build app && dc up -d --remove-orphans && wait_healthy 240 \` → `image_get && dc up -d --remove-orphans && wait_healthy 240 \`
   - `docker image prune -f --filter "label=org.opencontainers.image.source=https://github.com/SinaXhpm/submarine-sync-server" >/dev/null 2>&1 || true` → the same line with `https://github.com/lxtsuddy/submarine-sync-server-rs`.

Afterwards `grep -n 'php\|SinaXhpm\|origin/main' submarine-sync` prints nothing.

- [ ] **Step 3: Edit `install.sh`** (exactly these replacements)

1. `#   curl -fsSLO https://raw.githubusercontent.com/SinaXhpm/submarine-sync-server/main/install.sh` → `#   curl -fsSLO https://raw.githubusercontent.com/lxtsuddy/submarine-sync-server-rs/master/install.sh`
2. `#   6. builds and starts the server, its database, the hourly clean-up and` → `#   6. gets the server's image (or builds it) and starts it, its database, the hourly clean-up and`
3. `REPO_URL=${SUBMARINE_REPO_URL:-https://github.com/SinaXhpm/submarine-sync-server.git}` → `REPO_URL=${SUBMARINE_REPO_URL:-https://github.com/lxtsuddy/submarine-sync-server-rs.git}`
4. `# --- 6. Build and start ------------------------------------------------------` → `# --- 6. The image, and start ------------------------------------------------`
5. replace
   ```bash
   say "Building the server (a few minutes the first time)"
   (cd "$DIR" && run_logged "Building the server image" docker compose build app)
   ```
   with
   ```bash
   say "Getting the server image"
   if ! (cd "$DIR" && docker compose pull --quiet app >> "$LOG" 2>&1); then
       warn "Couldn't download the server image; building it here instead (a few minutes; about 2 GB of memory or swap)."
       (cd "$DIR" && run_logged "Building the server image" docker compose build app)
   fi
   ```

Afterwards `grep -n 'SinaXhpm\|php' install.sh` prints nothing.

- [ ] **Step 4: Edit `setup.sh`**

`echo "  docker compose exec app php bin/admin.php invite you@example.com"` → `echo "  docker compose exec app submarine-sync-server admin invite you@example.com"`

- [ ] **Step 5: Edit `.env.example`**

1. `# invite: people you invite (docker compose exec app php bin/admin.php invite <email>)` → `# invite: people you invite (docker compose exec app submarine-sync-server admin invite <email>)`
2. `# Make the hash with:  docker compose run --rm app php bin/admin.php hash-password` → `# Make the hash with:  docker compose run --rm app submarine-sync-server admin hash-password`
3. `# Failed sign-ins are answered at this many ms (see php bin/admin.php check).` → `# Failed sign-ins are answered at this many ms (see submarine-sync-server admin check).`

The mail transport line already says `# off or smtp`; leave it. Afterwards `grep -n php .env.example setup.sh` prints nothing.

- [ ] **Step 6: Check them**

```bash
bash -n submarine-sync && bash -n install.sh && sh -n setup.sh && echo syntax-ok
for f in submarine-sync install.sh setup.sh .env.example; do echo "== $f"; diff /home/suddy/submarine-sync-server/$f $f; done
docker run --rm -v "$PWD:/mnt:ro" -w /mnt koalaman/shellcheck:stable -S warning submarine-sync install.sh setup.sh > target/shellcheck-rs.txt; echo "rs $?"
docker run --rm -v /home/suddy/submarine-sync-server:/mnt:ro -w /mnt koalaman/shellcheck:stable -S warning submarine-sync install.sh setup.sh > target/shellcheck-php.txt; echo "php $?"
```

Expected:
- `syntax-ok`;
- the diffs show only the edits from Steps 2–5;
- shellcheck finds no warning in the Rust copies that it doesn't also find in PHP's. Compare the two files by eye; line numbers shift by the inserted `image_get`.

- [ ] **Step 7: Commit**

```bash
git add submarine-sync install.sh setup.sh .env.example deploy/systemd/submarine-sync-backup.service deploy/systemd/submarine-sync-backup.timer
git commit -m "submarine-sync, install.sh, setup.sh, .env.example for the Rust image

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 7: The ops suite (`submarine-sync` against a real stack)

**Files:**
- Create: `tests/docker/ops-test.sh`, `tests/docker/ops.Dockerfile`

- [ ] **Step 1: `tests/docker/ops.Dockerfile`**

```dockerfile
# What the submarine-sync command needs (bash, git, curl, openssl, flock, tar)
# and Docker's command line, for tests/docker/ops-test.sh.
FROM debian:trixie-slim
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends bash ca-certificates curl git openssl util-linux tar gzip; \
    rm -rf /var/lib/apt/lists/*
COPY --from=docker:29-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker:29-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
COPY --from=docker:29-cli /usr/local/libexec/docker/cli-plugins/docker-buildx /usr/local/libexec/docker/cli-plugins/docker-buildx
```

- [ ] **Step 2: `tests/docker/ops-test.sh`**

```sh
#!/bin/sh
# setup.sh and the submarine-sync command against a real Docker stack, from
# the repository's folder, on a machine with Docker, git and curl:
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh
#
# It works on a copy of this folder's tracked files in a temporary folder.
# The copy is made a git repository with two release tags (v0.0.1, v0.0.2),
# and its origin is a bare repository next to it. It has its own compose
# project (submarine-ops), image name and port (127.0.0.1:18081), so it never
# touches .env or the project you run for real. The commands run in a
# container (tests/docker/ops.Dockerfile) as you, with Docker's socket. The
# image name points at a registry nobody can reach, so "update" has to fall
# back to building the image. At the end it removes its containers, volumes,
# image name and folder (keep them with SUBMARINE_E2E_KEEP=1).
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This starts and removes a test stack (project submarine-ops). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }

IMG=localhost:1/submarine-ops:test
WORK=$(mktemp -d)
D=$WORK/srv
cleanup() {
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        docker compose -p submarine-ops down -v --remove-orphans >/dev/null 2>&1
        docker rmi -f "$IMG" >/dev/null 2>&1
        rm -rf "$WORK"
    fi
}
trap cleanup EXIT

echo "---- a copy with two releases"
mkdir -p "$D"
git ls-files -z | tar --null -T - -cf - 2>/dev/null | tar -xf - -C "$D"
g() { git -C "$D" -c user.name=ops-test -c user.email=ops-test@example.invalid "$@"; }
g init -q -b master && g add -A && g commit -qm "ops-test v0.0.1" && g tag v0.0.1 || exit 1
git clone -q --bare "$D" "$WORK/origin.git" || exit 1
g remote add origin "$WORK/origin.git"
printf '\n<!-- ops-test -->\n' >> "$D/README.md"
g commit -qam "ops-test v0.0.2" && g tag v0.0.2 && g push -q origin master v0.0.2 || exit 1
g checkout -q --detach v0.0.1

docker build -q -t submarine-ops-runner -f tests/docker/ops.Dockerfile tests/docker >/dev/null || exit 1
docker build -q -t "$IMG" . >/dev/null || exit 1
GID=$(stat -c %g /var/run/docker.sock)
ss() {  # submarine-sync (or another command) in the copy, in the container, as this user
    docker run --rm -i --network host --user "$(id -u):$GID" -e HOME=/tmp \
        -e COMPOSE_PROJECT_NAME=submarine-ops \
        -v /var/run/docker.sock:/var/run/docker.sock -v "$WORK:$WORK" -w "$D" \
        submarine-ops-runner "$@"
}

echo "---- setup.sh"
ss sh ./setup.sh >/dev/null
is "setup.sh made .env with the three secrets" "$(grep -cE '^(SUBMARINE_DB_PASSWORD|MARIADB_ROOT_PASSWORD|SUBMARINE_TOKEN_PEPPER)=[0-9a-f]{48,64}$' "$D/.env")" 3
is ".env is private" "$(stat -c %a "$D/.env")" 600
ss ./submarine-sync set "SUBMARINE_IMAGE=$IMG" SUBMARINE_HTTP_PORT=18081 "SUBMARINE_BACKUP_DIR=$WORK/backups" SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 >/dev/null
is "set wrote the port" "$(grep -cx 'SUBMARINE_HTTP_PORT=18081' "$D/.env")" 1

echo "---- start, status, invite"
ss ./submarine-sync start > "$WORK/start.out" 2>&1
is "start" "$?" 0
is "status: the server answers" "$(ss ./submarine-sync status | grep -c '^Server:   answers on 127.0.0.1:18081')" 1
is "invite" "$(ss ./submarine-sync invite a@example.test | grep -c '^Invitation for a@example.test.')" 1

echo "---- admin-password"
OUT=$(ss ./submarine-sync admin-password --generate 2>&1)
is "admin-password --generate" "$?" 0
PW=$(printf '%s\n' "$OUT" | sed -n 's/^ *Password: //p')
PANEL=$(printf '%s\n' "$OUT" | sed -n 's#^ *Address: *http://127\.0\.0\.1:18081##p')
is "the hash in .env is bcrypt with cost 12" "$(grep -c "^SUBMARINE_ADMIN_PASSWORD_HASH='.2y.12." "$D/.env")" 1
is "the panel moved off /admin" "$(printf '%s' "$PANEL" | grep -cE '^/admin-[0-9a-f]{12}$')" 1
is "the panel signs in with that password" "$(curl -s -o /dev/null -D - --data-urlencode do=login --data-urlencode "password=$PW" "http://127.0.0.1:18081$PANEL" | tr -d '\r' | grep -ci '^set-cookie: submarine_admin=')" 1

echo "---- backup and restore"
ss ./submarine-sync backup >/dev/null
is "backup" "$?" 0
B=$(ls -1t "$WORK/backups"/submarine-sync-*.tar.gz 2>/dev/null | sed -n 1p)
is "backups lists it" "$(ss ./submarine-sync backups | grep -c "$B")" 1
is "the backup holds db.sql, env and info" "$(tar -tzf "$B" | sort | tr '\n' ' ')" "db.sql env info "
ss ./submarine-sync invite b@example.test >/dev/null
ss ./submarine-sync restore --yes "$B" >/dev/null 2>&1
is "restore" "$?" 0
L=$(ss ./submarine-sync list)
is "after the restore: the account from before the backup" "$(printf '%s\n' "$L" | grep -c 'a@example.test')" 1
is "after the restore: none from after it" "$(printf '%s\n' "$L" | grep -c 'b@example.test')" 0

echo "---- set and restart"
ss ./submarine-sync set SUBMARINE_QUOTA_MB=7 >/dev/null
ss ./submarine-sync restart >/dev/null 2>&1
is "restart" "$?" 0
is "the app has the new setting" "$(docker compose -p submarine-ops --project-directory "$D" exec -T app env | tr -d '\r' | grep -cx SUBMARINE_QUOTA_MB=7)" 1

echo "---- update: the image can't be downloaded, so it is built here"
docker rmi -f "$IMG" >/dev/null
OUT=$(ss ./submarine-sync update --yes v0.0.2 2>&1)
is "update to v0.0.2" "$?" 0
is "it said it builds here" "$(printf '%s\n' "$OUT" | grep -c "building it here instead")" 1
is "version" "$(ss ./submarine-sync version)" v0.0.2
is "a backup from before the update" "$(ls "$WORK/backups" | grep -c 'before-update')" 1
is "the server answers after the update" "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18081/health)" 200

echo "---- uninstall --purge"
ss ./submarine-sync uninstall --purge --yes --no-backup >/dev/null 2>&1
is "uninstall --purge" "$?" 0
is "no containers left" "$(docker ps -aq --filter label=com.docker.compose.project=submarine-ops | wc -l | tr -d ' ')" 0
is "the folder is gone" "$([ -e "$D" ] && echo there || echo gone)" gone

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails
```

- [ ] **Step 3: Run it**

Run: `SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh`
Expected: all `PASS`, ending in `ALL PASS`.

If a check fails, find out first whether the fault is in `submarine-sync` (fix it, but only where the change follows from Task 6's edits) or in the test's own assumptions, for example an output line the script prints differently. If the PHP-identical part of `submarine-sync` behaves differently in this environment, report it; don't rewrite PHP logic.

- [ ] **Step 4: Note it in `tests/docker/README.md`**

Append:

```markdown
## ops-test.sh

New; the PHP repo has no automated test of `submarine-sync`. It works on a git copy of this folder with
two release tags and a local bare repository as origin, and runs the command in `ops.Dockerfile`'s
container as you. In order:

1. `setup.sh`;
2. `set`;
3. `start`, `status` and `invite`;
4. `admin-password --generate`, then signing in to the panel with the printed password;
5. `backup`, `backups` and `restore --yes`, checking that the accounts are those of the backup;
6. `set` and `restart`;
7. `update --yes v0.0.2`, with an image name whose registry can't be reached, so the image is built
   here; this checks the version and the backup from before the update;
8. `uninstall --purge`.

`install.sh` (root, packages, firewall, DNS) is not tested here.
```

- [ ] **Step 5: Commit**

```bash
chmod 755 tests/docker/ops-test.sh
git add tests/docker
git commit -m "ops suite: setup.sh and submarine-sync against a real stack, update included

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 8: systemd units for running without Docker

**Files:**
- Create: `deploy/systemd/submarine-sync-server.service`, `deploy/systemd/submarine-sync-server-cron.service`, `deploy/systemd/submarine-sync-server-cron.timer`

- [ ] **Step 1: `deploy/systemd/submarine-sync-server.service`**

```ini
# Submarine sync server — the server, without Docker (README: Run without
# Docker). Put it in /etc/systemd/system with submarine-sync-server-cron.service
# and submarine-sync-server-cron.timer, then:
#   systemctl enable --now submarine-sync-server submarine-sync-server-cron.timer
# Its access log and errors go to the journal: journalctl -u submarine-sync-server

[Unit]
Description=Submarine sync server
Wants=network-online.target
After=network-online.target mariadb.service mysql.service

[Service]
Type=exec
User=submarine-sync
Group=submarine-sync
Environment=SUBMARINE_CONFIG_FILE=/etc/submarine-sync-server/config.toml
# Makes or updates the tables first, waiting up to 90 s for the database.
ExecStartPre=/usr/local/bin/submarine-sync-server migrate --wait=90
ExecStart=/usr/local/bin/submarine-sync-server serve
Restart=on-failure
RestartSec=5
TimeoutStartSec=120
# serve finishes the requests in flight for up to 30 s after SIGTERM.
TimeoutStopSec=35
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
CapabilityBoundingSet=
SystemCallArchitectures=native
SystemCallFilter=@system-service
UMask=0077

[Install]
WantedBy=multi-user.target
```

- [ ] **Step 2: `deploy/systemd/submarine-sync-server-cron.service`**

```ini
# Submarine sync server — the hourly clean-up (expired sign-ins and codes, old
# logs), without Docker. Started by submarine-sync-server-cron.timer; run one
# by hand: systemctl start submarine-sync-server-cron

[Unit]
Description=Submarine sync server clean-up
After=network-online.target mariadb.service mysql.service

[Service]
Type=oneshot
User=submarine-sync
Group=submarine-sync
Environment=SUBMARINE_CONFIG_FILE=/etc/submarine-sync-server/config.toml
ExecStart=/usr/local/bin/submarine-sync-server cron
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
CapabilityBoundingSet=
SystemCallArchitectures=native
SystemCallFilter=@system-service
UMask=0077
```

- [ ] **Step 3: `deploy/systemd/submarine-sync-server-cron.timer`**

```ini
# Submarine sync server — the clean-up once an hour. An hour the machine was
# off is made up for when it starts (Persistent).

[Unit]
Description=Hourly Submarine sync server clean-up

[Timer]
OnCalendar=hourly
RandomizedDelaySec=5min
Persistent=true

[Install]
WantedBy=timers.target
```

- [ ] **Step 4: Verify them with systemd**

```bash
docker run --rm -v "$PWD/deploy/systemd:/units:ro" debian:trixie sh -c '
  apt-get update -qq && apt-get install -y -qq systemd >/dev/null 2>&1 &&
  printf "#!/bin/sh\n" > /usr/local/bin/submarine-sync-server && chmod 755 /usr/local/bin/submarine-sync-server &&
  useradd --system --no-create-home --shell /usr/sbin/nologin submarine-sync &&
  cp /units/submarine-sync-server* /etc/systemd/system/ &&
  systemd-analyze verify /etc/systemd/system/submarine-sync-server.service \
    /etc/systemd/system/submarine-sync-server-cron.service /etc/systemd/system/submarine-sync-server-cron.timer &&
  echo verified'
```

Expected: `verified`, with no warnings about these units. (Warnings about units outside these three files are environment noise; ignore them.)

- [ ] **Step 5: Commit**

```bash
git add deploy/systemd
git commit -m "systemd units to run the server and its clean-up without Docker

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 9: Kubernetes manifests and their e2e suite

**Files:**
- Create: everything under `deploy/kubernetes/`, plus `tests/kubernetes/e2e.sh` and `tests/kubernetes/overlay/kustomization.yaml`

- [ ] **Step 1: `deploy/kubernetes/base/kustomization.yaml`**

```yaml
# Submarine sync server on Kubernetes, with a database of your own (an
# external MariaDB 10.6+ or MySQL 8). For a MariaDB in the cluster too, apply
# overlays/with-mariadb instead. See README, "Kubernetes".
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: submarine-sync
resources:
  - namespace.yaml
  - config.yaml
  - deployment.yaml
  - service.yaml
  - cronjob.yaml
images:
  - name: ghcr.io/lxtsuddy/submarine-sync-server-rs
    newTag: "1.0.0"
```

- [ ] **Step 2: `deploy/kubernetes/base/namespace.yaml`**

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: submarine-sync
```

- [ ] **Step 3: `deploy/kubernetes/base/config.yaml`**

```yaml
# The settings that aren't secret (README, "Settings"). Empty: the server's
# default. The secret ones are in the Secret submarine-sync-secrets
# (secret.example.yaml).
apiVersion: v1
kind: ConfigMap
metadata:
  name: submarine-sync-config
data:
  # Your database. overlays/with-mariadb points this at the cluster's own.
  SUBMARINE_DB_HOST: ""
  SUBMARINE_DB_PORT: "3306"
  SUBMARINE_DB_NAME: submarine
  SUBMARINE_DB_USER: submarine
  # invite: people you invite; open: anyone, with a code by mail (needs mail).
  SUBMARINE_SIGNUP: invite
  SUBMARINE_MAX_ACCOUNTS: "0"
  SUBMARINE_BASE_PATH: ""
  SUBMARINE_TOKEN_TTL_DAYS: ""
  # The proxies in front (your ingress controller's pods), as IP addresses or
  # CIDR ranges, e.g. the cluster's pod range 10.244.0.0/16. Empty: nobody is
  # believed about the client's address, and every user shares the
  # controller's rate limits.
  SUBMARINE_TRUSTED_PROXIES: ""
  SUBMARINE_CLIENT_IP_HEADER: X-Forwarded-For
  SUBMARINE_KEYS_NEED_PASSWORD: ""
  # off or smtp
  SUBMARINE_MAIL_TRANSPORT: "off"
  SUBMARINE_MAIL_FROM: ""
  SUBMARINE_MAIL_FROM_NAME: Submarine sync
  SUBMARINE_SMTP_HOST: ""
  SUBMARINE_SMTP_PORT: "587"
  SUBMARINE_SMTP_SECURITY: starttls
  SUBMARINE_SMTP_USER: ""
  SUBMARINE_SMTP_VERIFY_PEER: ""
  SUBMARINE_MAIL_PER_HOUR: ""
  SUBMARINE_ADMIN_PATH: /admin
  # 1: the panel over plain http for a connection from inside the pod, as
  # kubectl port-forward makes (README, "Kubernetes"). Leave it off with a
  # service mesh, whose sidecar hands every request on from 127.0.0.1.
  SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL: ""
  SUBMARINE_QUOTA_MB: "5"
  SUBMARINE_QUOTA_RECORDS: ""
  SUBMARINE_QUOTA_PROFILES: ""
  SUBMARINE_QUOTA_SHARES: ""
  SUBMARINE_LOGIN_FLOOR_MS: "1000"
```

- [ ] **Step 4: `deploy/kubernetes/secret.example.yaml`**

```yaml
# The secret settings. Copy this file out of the repository (to secret.yaml,
# kept private and out of git), fill it in, and apply it once the namespace
# is there:
#   kubectl create namespace submarine-sync
#   kubectl apply -f secret.yaml
apiVersion: v1
kind: Secret
metadata:
  name: submarine-sync-secrets
  namespace: submarine-sync
type: Opaque
stringData:
  # The database password (openssl rand -hex 24).
  SUBMARINE_DB_PASSWORD: ""
  # Only for overlays/with-mariadb: its root password (openssl rand -hex 24).
  MARIADB_ROOT_PASSWORD: ""
  # Mixed into every stored token hash (openssl rand -hex 32). Never change it
  # afterwards: that signs everybody out.
  SUBMARINE_TOKEN_PEPPER: ""
  SUBMARINE_SMTP_PASSWORD: ""
  # The admin panel is off while this is empty. Make it with
  # "submarine-sync-server admin hash-password" (README, "Kubernetes") and
  # put here what is between its single quotes.
  SUBMARINE_ADMIN_PASSWORD_HASH: ""
```

- [ ] **Step 5: `deploy/kubernetes/base/deployment.yaml`**

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: submarine-sync-server
  labels:
    app.kubernetes.io/name: submarine-sync-server
spec:
  # More replicas work: rate limits, sessions and locks are in the database.
  replicas: 1
  selector:
    matchLabels:
      app.kubernetes.io/name: submarine-sync-server
  template:
    metadata:
      labels:
        app.kubernetes.io/name: submarine-sync-server
    spec:
      securityContext:
        runAsNonRoot: true
        runAsUser: 33
        runAsGroup: 33
        seccompProfile:
          type: RuntimeDefault
      # serve finishes the requests in flight for up to 30 s after SIGTERM.
      terminationGracePeriodSeconds: 35
      initContainers:
        # Makes or updates the tables, waiting up to 90 s for the database.
        - name: migrate
          image: ghcr.io/lxtsuddy/submarine-sync-server-rs
          command: ["submarine-sync-server", "migrate", "--wait=90"]
          envFrom:
            - configMapRef:
                name: submarine-sync-config
          env:
            - name: SUBMARINE_DB_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_DB_PASSWORD}
            - name: SUBMARINE_TOKEN_PEPPER
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_TOKEN_PEPPER}
            - name: SUBMARINE_SMTP_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_SMTP_PASSWORD, optional: true}
            - name: SUBMARINE_ADMIN_PASSWORD_HASH
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_ADMIN_PASSWORD_HASH, optional: true}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: [ALL]
          volumeMounts:
            - {name: tmp, mountPath: /tmp}
      containers:
        - name: app
          image: ghcr.io/lxtsuddy/submarine-sync-server-rs
          command: ["submarine-sync-server", "serve"]
          ports:
            - {name: http, containerPort: 8080}
          envFrom:
            - configMapRef:
                name: submarine-sync-config
          env:
            # The image's "the Docker gateway is this machine" rule for the
            # admin panel is for Docker only: here traffic from the node can
            # come from the pod's gateway too.
            - name: SUBMARINE_IN_DOCKER
              value: ""
            - name: SUBMARINE_DB_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_DB_PASSWORD}
            - name: SUBMARINE_TOKEN_PEPPER
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_TOKEN_PEPPER}
            - name: SUBMARINE_SMTP_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_SMTP_PASSWORD, optional: true}
            - name: SUBMARINE_ADMIN_PASSWORD_HASH
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_ADMIN_PASSWORD_HASH, optional: true}
          # Under SUBMARINE_BASE_PATH when you set one: <base path>/health.
          readinessProbe:
            httpGet: {path: /health, port: http}
            periodSeconds: 10
            timeoutSeconds: 5
          # Only whether it listens: a database that is down makes /health fail,
          # and restarting the server doesn't help that.
          livenessProbe:
            tcpSocket: {port: http}
            initialDelaySeconds: 10
            periodSeconds: 20
          resources:
            requests: {cpu: 50m, memory: 64Mi}
            limits: {memory: 256Mi}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: [ALL]
          volumeMounts:
            - {name: tmp, mountPath: /tmp}
      volumes:
        - name: tmp
          emptyDir: {}
```

- [ ] **Step 6: `deploy/kubernetes/base/service.yaml`**

```yaml
apiVersion: v1
kind: Service
metadata:
  name: submarine-sync-server
  labels:
    app.kubernetes.io/name: submarine-sync-server
spec:
  selector:
    app.kubernetes.io/name: submarine-sync-server
  ports:
    - {name: http, port: 8080, targetPort: http}
```

- [ ] **Step 7: `deploy/kubernetes/base/cronjob.yaml`**

```yaml
# The clean-up once an hour (expired sign-ins and codes, old logs). One run
# at a time; GET_LOCK in the database keeps it so across clusters too.
apiVersion: batch/v1
kind: CronJob
metadata:
  name: submarine-sync-server-cron
  labels:
    app.kubernetes.io/name: submarine-sync-server-cron
spec:
  schedule: "7 * * * *"
  concurrencyPolicy: Forbid
  successfulJobsHistoryLimit: 1
  failedJobsHistoryLimit: 3
  jobTemplate:
    spec:
      backoffLimit: 2
      template:
        metadata:
          labels:
            app.kubernetes.io/name: submarine-sync-server-cron
        spec:
          restartPolicy: OnFailure
          securityContext:
            runAsNonRoot: true
            runAsUser: 33
            runAsGroup: 33
            seccompProfile:
              type: RuntimeDefault
          containers:
            - name: cron
              image: ghcr.io/lxtsuddy/submarine-sync-server-rs
              command: ["submarine-sync-server", "cron"]
              envFrom:
                - configMapRef:
                    name: submarine-sync-config
              env:
                - name: SUBMARINE_DB_PASSWORD
                  valueFrom:
                    secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_DB_PASSWORD}
                - name: SUBMARINE_TOKEN_PEPPER
                  valueFrom:
                    secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_TOKEN_PEPPER}
                - name: SUBMARINE_SMTP_PASSWORD
                  valueFrom:
                    secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_SMTP_PASSWORD, optional: true}
                - name: SUBMARINE_ADMIN_PASSWORD_HASH
                  valueFrom:
                    secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_ADMIN_PASSWORD_HASH, optional: true}
              securityContext:
                allowPrivilegeEscalation: false
                readOnlyRootFilesystem: true
                capabilities:
                  drop: [ALL]
              volumeMounts:
                - {name: tmp, mountPath: /tmp}
          volumes:
            - name: tmp
              emptyDir: {}
```

- [ ] **Step 8: The MariaDB component**

`deploy/kubernetes/components/mariadb/kustomization.yaml`:

```yaml
# A MariaDB in the cluster, as docker-compose.yml has one: a single replica
# with a 5 GiB volume. Its passwords come from submarine-sync-secrets.
apiVersion: kustomize.config.k8s.io/v1alpha1
kind: Component
resources:
  - statefulset.yaml
  - service.yaml
patches:
  - target:
      kind: ConfigMap
      name: submarine-sync-config
    patch: |-
      - op: replace
        path: /data/SUBMARINE_DB_HOST
        value: mariadb
```

`deploy/kubernetes/components/mariadb/statefulset.yaml`:

```yaml
apiVersion: apps/v1
kind: StatefulSet
metadata:
  name: mariadb
  labels:
    app.kubernetes.io/name: mariadb
spec:
  serviceName: mariadb
  replicas: 1
  selector:
    matchLabels:
      app.kubernetes.io/name: mariadb
  template:
    metadata:
      labels:
        app.kubernetes.io/name: mariadb
    spec:
      containers:
        - name: mariadb
          image: mariadb:11.4.12
          env:
            - {name: MARIADB_DATABASE, value: submarine}
            - {name: MARIADB_USER, value: submarine}
            - name: MARIADB_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: SUBMARINE_DB_PASSWORD}
            - name: MARIADB_ROOT_PASSWORD
              valueFrom:
                secretKeyRef: {name: submarine-sync-secrets, key: MARIADB_ROOT_PASSWORD}
            - {name: MARIADB_AUTO_UPGRADE, value: "1"}
          ports:
            - {name: mysql, containerPort: 3306}
          readinessProbe:
            exec:
              command: ["healthcheck.sh", "--connect", "--innodb_initialized"]
            periodSeconds: 10
            timeoutSeconds: 5
          volumeMounts:
            - {name: data, mountPath: /var/lib/mysql}
  volumeClaimTemplates:
    - metadata:
        name: data
      spec:
        accessModes: [ReadWriteOnce]
        resources:
          requests:
            storage: 5Gi
```

`deploy/kubernetes/components/mariadb/service.yaml`:

```yaml
apiVersion: v1
kind: Service
metadata:
  name: mariadb
  labels:
    app.kubernetes.io/name: mariadb
spec:
  clusterIP: None
  selector:
    app.kubernetes.io/name: mariadb
  ports:
    - {name: mysql, port: 3306, targetPort: mysql}
```

`deploy/kubernetes/overlays/with-mariadb/kustomization.yaml`:

```yaml
# The server and a MariaDB of its own (components/mariadb), in the namespace
# submarine-sync. Make the Secret first (secret.example.yaml), then:
#   kubectl apply -k deploy/kubernetes/overlays/with-mariadb
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: submarine-sync
resources:
  - ../../base
components:
  - ../../components/mariadb
```

- [ ] **Step 9: `deploy/kubernetes/examples/ingress.yaml`**

```yaml
# HTTPS in front, with ingress-nginx and cert-manager (a ClusterIssuer named
# letsencrypt). Change the host name, then: kubectl apply -f ingress.yaml
# The client's address: set SUBMARINE_TRUSTED_PROXIES (config.yaml) to the
# controller's pod addresses, e.g. the cluster's pod range, or every user
# shares the controller's rate limits. ingress-nginx sends X-Forwarded-For.
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: submarine-sync-server
  namespace: submarine-sync
  annotations:
    cert-manager.io/cluster-issuer: letsencrypt
    # The longest sync request is 4 MB of JSON.
    nginx.ingress.kubernetes.io/proxy-body-size: 6m
spec:
  ingressClassName: nginx
  tls:
    - hosts: [sync.example.com]
      secretName: submarine-sync-tls
  rules:
    - host: sync.example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: submarine-sync-server
                port:
                  number: 8080
```

- [ ] **Step 10: The test overlay** `tests/kubernetes/overlay/kustomization.yaml`

```yaml
# For tests/kubernetes/e2e.sh: overlays/with-mariadb with the image built
# here, and the panel's plain http for connections from inside the pod on.
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - ../../../deploy/kubernetes/overlays/with-mariadb
images:
  - name: ghcr.io/lxtsuddy/submarine-sync-server-rs
    newName: submarine-sync-server
    newTag: e2e
patches:
  - target:
      kind: ConfigMap
      name: submarine-sync-config
    patch: |-
      - op: replace
        path: /data/SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL
        value: "1"
```

- [ ] **Step 11: Pin kind and kubectl**

Look up the current stable versions and their official SHA-256 sums:

```bash
curl -fsSL https://dl.k8s.io/release/stable.txt                        # kubectl version, e.g. v1.35.0
curl -fsSL https://api.github.com/repos/kubernetes-sigs/kind/releases/latest | sed -n 's/.*"tag_name": "\(.*\)".*/\1/p'
for a in amd64 arm64; do
  curl -fsSL "https://dl.k8s.io/release/<KUBECTL_VERSION>/bin/linux/$a/kubectl.sha256"; echo " kubectl $a"
  curl -fsSL "https://github.com/kubernetes-sigs/kind/releases/download/<KIND_VERSION>/kind-linux-$a.sha256sum"
done
```

Replace `<KUBECTL_VERSION>` and `<KIND_VERSION>` with the versions found. Put the versions and the four hashes into the variables at the top of `e2e.sh` (Step 12). Use the values from the official sums files. Never compute them from a file you downloaded yourself.

- [ ] **Step 12: `tests/kubernetes/e2e.sh`**

Write this file with the four `*_SHA256_*` values and the two versions filled in from Step 11:

```sh
#!/bin/sh
# End-to-end check of deploy/kubernetes on a throwaway kind cluster, from the
# repository's folder, on a machine with Docker, curl and openssl:
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/kubernetes/e2e.sh
#
# It downloads kind and kubectl (the versions below, checked against their
# SHA-256) into target/k8s-tools, builds the image as submarine-sync-server:e2e,
# makes the cluster submarine-k8s-e2e, applies tests/kubernetes/overlay
# (overlays/with-mariadb, the image built here, the panel's local http on)
# with a Secret of random values, and runs the checks. At the end it deletes
# the cluster (keep it with SUBMARINE_E2E_KEEP=1).
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This makes and deletes a kind cluster (submarine-k8s-e2e). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
KIND_VERSION=vX.Y.Z
KIND_SHA256_AMD64=0000000000000000000000000000000000000000000000000000000000000000
KIND_SHA256_ARM64=0000000000000000000000000000000000000000000000000000000000000000
KUBECTL_VERSION=vX.Y.Z
KUBECTL_SHA256_AMD64=0000000000000000000000000000000000000000000000000000000000000000
KUBECTL_SHA256_ARM64=0000000000000000000000000000000000000000000000000000000000000000

fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
secret() { openssl rand -hex "$1" 2>/dev/null || head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }

T=$PWD/target/k8s-tools
mkdir -p "$T"
case "$(uname -m)" in
    x86_64|amd64) a=amd64; kind_sha=$KIND_SHA256_AMD64; kubectl_sha=$KUBECTL_SHA256_AMD64 ;;
    aarch64|arm64) a=arm64; kind_sha=$KIND_SHA256_ARM64; kubectl_sha=$KUBECTL_SHA256_ARM64 ;;
    *) echo "No kind for $(uname -m)" >&2; exit 2 ;;
esac
fetch() {  # $1: name, $2: URL, $3: SHA-256
    if [ ! -x "$T/$1" ] || [ "$(sha256sum "$T/$1" | cut -d' ' -f1)" != "$3" ]; then
        curl -fsSLo "$T/$1.part" "$2" || exit 1
        [ "$(sha256sum "$T/$1.part" | cut -d' ' -f1)" = "$3" ] || { echo "$1: the SHA-256 doesn't match" >&2; exit 1; }
        chmod 755 "$T/$1.part" && mv "$T/$1.part" "$T/$1"
    fi
}
fetch kind "https://github.com/kubernetes-sigs/kind/releases/download/$KIND_VERSION/kind-linux-$a" "$kind_sha"
fetch kubectl "https://dl.k8s.io/release/$KUBECTL_VERSION/bin/linux/$a/kubectl" "$kubectl_sha"

CLUSTER=submarine-k8s-e2e
KCFG=$T/kubeconfig
k() { "$T/kubectl" --kubeconfig "$KCFG" -n submarine-sync "$@"; }
WORK=$(mktemp -d)
PF=
cleanup() {
    [ -n "$PF" ] && kill "$PF" 2>/dev/null
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        "$T/kind" delete cluster --name "$CLUSTER" >/dev/null 2>&1
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

echo "---- image and cluster"
docker build -q -t submarine-sync-server:e2e . >/dev/null || exit 1
docker build -q -t submarine-parity-runner tests/parity >/dev/null || exit 1
"$T/kind" create cluster --name "$CLUSTER" --kubeconfig "$KCFG" --wait 180s || exit 1
"$T/kind" load docker-image submarine-sync-server:e2e --name "$CLUSTER" || exit 1

echo "---- apply"
ADMIN_PW="k8s admin $(secret 8)"
HASH=$(printf '%s\n%s\n' "$ADMIN_PW" "$ADMIN_PW" | docker run --rm -i submarine-sync-server:e2e submarine-sync-server admin hash-password \
    | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
k create namespace submarine-sync >/dev/null || exit 1
k create secret generic submarine-sync-secrets \
    --from-literal=SUBMARINE_DB_PASSWORD="$(secret 16)" \
    --from-literal=MARIADB_ROOT_PASSWORD="$(secret 16)" \
    --from-literal=SUBMARINE_TOKEN_PEPPER="$(secret 32)" \
    --from-literal=SUBMARINE_SMTP_PASSWORD= \
    --from-literal=SUBMARINE_ADMIN_PASSWORD_HASH="$HASH" >/dev/null || exit 1
k apply -k tests/kubernetes/overlay >/dev/null || exit 1
k rollout status statefulset/mariadb --timeout=300s >/dev/null
k rollout status deployment/submarine-sync-server --timeout=300s >/dev/null
is "the server is ready" "$?" 0
is "migrate (the init container) succeeded" \
  "$(k get pod -l app.kubernetes.io/name=submarine-sync-server -o jsonpath='{.items[0].status.initContainerStatuses[0].state.terminated.exitCode}')" 0

echo "---- through kubectl port-forward"
"$T/kubectl" --kubeconfig "$KCFG" -n submarine-sync port-forward svc/submarine-sync-server 18082:8080 > "$WORK/pf.log" 2>&1 &
PF=$!
for i in $(seq 1 30); do [ "$(code http://127.0.0.1:18082/health)" = 200 ] && break; sleep 1; done
is "/health" "$(code http://127.0.0.1:18082/health)" 200
docker run --rm --network host -v "$PWD:$PWD:ro" -v "$T:/k8s:ro" -w "$PWD" \
    -e SUBMARINE_TEST_URL=http://127.0.0.1:18082 \
    -e SUBMARINE_TEST_ADMIN_CMD="/k8s/kubectl --kubeconfig /k8s/kubeconfig -n submarine-sync exec -i deploy/submarine-sync-server -c app -- submarine-sync-server admin" \
    submarine-parity-runner php tests/parity/smoke-test.php || fails=$((fails + 1))

echo "---- the clean-up job"
k create job --from=cronjob/submarine-sync-server-cron cron-e2e >/dev/null
k wait --for=condition=complete job/cron-e2e --timeout=180s >/dev/null
is "it completed" "$?" 0
is "it cleaned up" "$(k logs job/cron-e2e | grep -c 'expired sign-ins')" 1

echo "---- the container"
is "runs as uid 33" "$(k exec deploy/submarine-sync-server -c app -- id -u | tr -d '\r')" 33
is "read-only file system" "$(k exec deploy/submarine-sync-server -c app -- sh -c 'touch /usr/local/bin/x 2>/dev/null && echo writable || echo read-only' | tr -d '\r')" read-only
is "SUBMARINE_IN_DOCKER is empty (no Docker gateway rule)" "$(k exec deploy/submarine-sync-server -c app -- printenv SUBMARINE_IN_DOCKER | tr -d '\r')" ""

echo "---- the admin panel"
is "through port-forward (127.0.0.1 in the pod): the sign-in page" "$(curl -s http://127.0.0.1:18082/admin | grep -c 'Admin password')" 1
is "another pod saying Host: localhost is not this machine" \
  "$(k run curl-e2e --rm -i --quiet --restart=Never --image=submarine-sync-server:e2e --command -- \
      curl -s -o /dev/null -w '%{http_code}' -H 'Host: localhost' http://submarine-sync-server:8080/admin 2>/dev/null | tr -d '\r')" 403

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails
```

- [ ] **Step 13: Render the manifests**

```bash
target/k8s-tools/kubectl kustomize deploy/kubernetes/base > /dev/null && \
target/k8s-tools/kubectl kustomize deploy/kubernetes/overlays/with-mariadb > /dev/null && \
target/k8s-tools/kubectl kustomize tests/kubernetes/overlay | grep -E 'namespace: submarine-sync|image:' | sort | uniq -c
```

(The kubectl from Step 11 is in `target/k8s-tools` after the first `e2e.sh` run. Before that, download it the same way by hand.)

Expected:
- all three render;
- every object of the test overlay has `namespace: submarine-sync`;
- the images are `submarine-sync-server:e2e` and `mariadb:11.4.12`.

- [ ] **Step 14: Run the suite**

Run: `SUBMARINE_TEST_DISPOSABLE=1 sh tests/kubernetes/e2e.sh`
Expected: all `PASS`, ending in `ALL PASS`.

This development machine is an LXC container without `/dev/kmsg`. If `kind create cluster` itself fails, that is the environment, not the manifests, and the suite cannot run here:
- save the error output to `target/k8s-e2e-kind-failure.txt`;
- report the task as DONE_WITH_CONCERNS, naming the kind failure;
- leave the suite to run in CI (`release.yml`, Task 11).

Any failure after the cluster is up is a real failure: fix the cause.

- [ ] **Step 15: Commit**

```bash
chmod 755 tests/kubernetes/e2e.sh
git add deploy/kubernetes tests/kubernetes
git commit -m "Kubernetes manifests (kustomize, optional MariaDB) and a kind e2e suite

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 10: README, its settings test, and the repository files

**Files:**
- Create: `README.md`, `SECURITY.md`, `LICENSE`, `.gitattributes`, `tests/deploy_test.rs`
- Modify: `.gitignore`

- [ ] **Step 1: Write the failing test `tests/deploy_test.rs`**

```rust
//! config-test.php's first half (phase 1 ported the rest): every setting the README's table
//! lists reaches the settings, docker-compose.yml passes it to the app, and deploy/kubernetes
//! has it too. And the version is the same in Cargo.toml, the compose file, the kustomization
//! and every image reference in the docs and deploy files.

use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use submarine_sync_server::config;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The names in the README's settings table ("`SUBMARINE_SMTP_HOST`, `_PORT`").
fn readme_names() -> Vec<String> {
    let tick = Regex::new("`([A-Z_]+)`").unwrap();
    let last = Regex::new("_[A-Z]+$").unwrap();
    let mut names: Vec<String> = Vec::new();
    for line in read("README.md").lines() {
        if !line.starts_with("| `SUBMARINE_") {
            continue;
        }
        let cell = line.split('|').nth(1).unwrap();
        let found: Vec<&str> = tick
            .captures_iter(cell)
            .map(|c| c.get(1).unwrap().as_str())
            .collect();
        let first = found[0];
        for n in found.iter() {
            let name = if n.starts_with("SUBMARINE_") {
                n.to_string()
            } else {
                format!("{}{n}", last.replace(first, ""))
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// A value for each, where it must land, and what it must be there.
fn cases() -> Vec<(&'static str, String, Vec<&'static str>, Value)> {
    let pepper = "ab".repeat(20);
    vec![
        ("SUBMARINE_DB_HOST", "db.example".into(), vec!["db", "host"], json!("db.example")),
        ("SUBMARINE_DB_PORT", "3307".into(), vec!["db", "port"], json!(3307)),
        ("SUBMARINE_DB_NAME", "n1".into(), vec!["db", "name"], json!("n1")),
        ("SUBMARINE_DB_USER", "u1".into(), vec!["db", "user"], json!("u1")),
        ("SUBMARINE_DB_PASSWORD", "p1".into(), vec!["db", "password"], json!("p1")),
        ("SUBMARINE_TOKEN_PEPPER", pepper.clone(), vec!["security", "token_pepper"], json!(pepper)),
        ("SUBMARINE_SIGNUP", "open".into(), vec!["signup"], json!("open")),
        ("SUBMARINE_MAX_ACCOUNTS", "12".into(), vec!["max_accounts"], json!(12)),
        ("SUBMARINE_BASE_PATH", "/sub/".into(), vec!["base_path"], json!("/sub")),
        ("SUBMARINE_TRUSTED_PROXIES", "10.0.0.1, caddy".into(), vec!["security", "trusted_proxies"], json!(["10.0.0.1", "caddy"])),
        ("SUBMARINE_CLIENT_IP_HEADER", "X-Real-IP".into(), vec!["security", "client_ip_header"], json!("X-Real-IP")),
        ("SUBMARINE_KEYS_NEED_PASSWORD", "1".into(), vec!["security", "keys_need_password"], json!(true)),
        ("SUBMARINE_MAIL_TRANSPORT", "smtp".into(), vec!["mail", "transport"], json!("smtp")),
        ("SUBMARINE_MAIL_FROM", "a@b.example".into(), vec!["mail", "from_address"], json!("a@b.example")),
        ("SUBMARINE_MAIL_FROM_NAME", "Name\r\nX: y".into(), vec!["mail", "from_name"], json!("NameX: y")),
        ("SUBMARINE_SMTP_HOST", "smtp.example".into(), vec!["mail", "smtp_host"], json!("smtp.example")),
        ("SUBMARINE_SMTP_PORT", "465".into(), vec!["mail", "smtp_port"], json!(465)),
        ("SUBMARINE_SMTP_SECURITY", "TLS".into(), vec!["mail", "smtp_security"], json!("tls")),
        ("SUBMARINE_SMTP_USER", "user".into(), vec!["mail", "smtp_user"], json!("user")),
        ("SUBMARINE_SMTP_PASSWORD", "secret".into(), vec!["mail", "smtp_password"], json!("secret")),
        ("SUBMARINE_SMTP_VERIFY_PEER", "false".into(), vec!["mail", "smtp_verify_peer"], json!(false)),
        ("SUBMARINE_MAIL_PER_HOUR", "55".into(), vec!["mail", "per_hour"], json!(55)),
        ("SUBMARINE_ADMIN_PASSWORD_HASH", "$2y$10$abc".into(), vec!["admin", "password_hash"], json!("$2y$10$abc")),
        ("SUBMARINE_ADMIN_PATH", "/manage/".into(), vec!["admin", "path"], json!("/manage")),
        ("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "yes".into(), vec!["admin", "allow_http_local"], json!(true)),
        ("SUBMARINE_QUOTA_MB", "7".into(), vec!["quota", "bytes"], json!(7 * 1024 * 1024)),
        ("SUBMARINE_QUOTA_RECORDS", "300".into(), vec!["quota", "records"], json!(300)),
        ("SUBMARINE_QUOTA_PROFILES", "9".into(), vec!["quota", "profiles"], json!(9)),
        ("SUBMARINE_QUOTA_SHARES", "4".into(), vec!["quota", "shares"], json!(4)),
        ("SUBMARINE_TOKEN_TTL_DAYS", "30".into(), vec!["token_ttl_seconds"], json!(30 * 86400)),
        ("SUBMARINE_LOGIN_FLOOR_MS", "1500".into(), vec!["limits", "login_fail_floor_ms"], json!(1500)),
    ]
}

#[test]
fn every_readme_setting_reaches_the_config_compose_and_kubernetes() {
    let names = readme_names();
    assert!(names.len() > 20, "the README lists settings: {names:?}");
    let compose = read("docker-compose.yml");
    let k8s = format!(
        "{}\n{}",
        read("deploy/kubernetes/base/config.yaml"),
        read("deploy/kubernetes/secret.example.yaml")
    );
    let cases = cases();
    let mut fails = Vec::new();
    for name in &names {
        let Some((_, value, path, want)) = cases.iter().find(|c| c.0 == name) else {
            fails.push(format!("{name} has a case in this test"));
            continue;
        };
        let env: config::Env = [(name.clone(), value.clone())].into_iter().collect();
        let all = config::load_value(&env, None).unwrap();
        let got = path.iter().fold(&all, |v, k| &v[*k]);
        if got != want {
            fails.push(format!("{name} reaches {}: got {got}, expected {want}", path.join(".")));
        }
        let key = Regex::new(&format!(r"(?m)^\s+{name}:")).unwrap();
        if !key.is_match(&compose) {
            fails.push(format!("{name} is passed by docker-compose.yml"));
        }
        if !key.is_match(&k8s) {
            fails.push(format!("{name} is in deploy/kubernetes (config.yaml or secret.example.yaml)"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn env_example_mentions_the_main_settings() {
    let env = read(".env.example");
    for n in [
        "SUBMARINE_DB_PASSWORD",
        "SUBMARINE_TOKEN_PEPPER",
        "SUBMARINE_SIGNUP",
        "SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL",
        "SUBMARINE_KEYS_NEED_PASSWORD",
    ] {
        assert!(env.contains(&format!("{n}=")), ".env.example mentions {n}");
    }
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files_under(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn the_version_is_the_same_everywhere() {
    let version = Regex::new(r#"(?m)^version = "([0-9.]+)"$"#)
        .unwrap()
        .captures(&read("Cargo.toml"))
        .unwrap()[1]
        .to_string();
    let image = Regex::new(r"ghcr\.io/lxtsuddy/submarine-sync-server-rs:([0-9][0-9A-Za-z.-]*)").unwrap();
    let compose = read("docker-compose.yml");
    assert_eq!(image.captures_iter(&compose).count(), 2, "app and cron name the image");
    let tag = Regex::new(r#"newTag: "([^"]+)""#)
        .unwrap()
        .captures(&read("deploy/kubernetes/base/kustomization.yaml"))
        .unwrap()[1]
        .to_string();
    assert_eq!(tag, version, "kustomization newTag");
    let mut files = vec![root().join("README.md"), root().join("docker-compose.yml")];
    files_under(&root().join("deploy"), &mut files);
    if root().join("docs/RELEASING.md").exists() {
        files.push(root().join("docs/RELEASING.md"));
    }
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        for c in image.captures_iter(&text) {
            assert_eq!(&c[1], version, "{}: {}", f.display(), &c[0]);
        }
    }
}
```

Check `src/config.rs`'s tests for config-test.php's two remaining checks: "a shared profile follows the account quotas" (QUOTA_MB=3, QUOTA_RECORDS=111 → share_bytes 3 MiB, share_records 111) and "an empty value keeps the default" (TOKEN_TTL_DAYS and SMTP_VERIFY_PEER empty → 90 days, true). If either is missing there, add it to `deploy_test.rs` as a `#[test]` that uses `config::load_value`.

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test --test deploy_test`
Expected: FAIL. `README.md` doesn't exist yet.

- [ ] **Step 3: `README.md`**: copy PHP `README.md`, then rewrite it section by section

Copy: `cp /home/suddy/submarine-sync-server/README.md README.md`. Then make these changes. After them, `grep -n 'php\|PHP\|SinaXhpm/submarine-sync-server\b\|config\.php\|Apache' README.md` may only show:
- the link to the PHP server in the intro;
- the "Moving from the PHP server" section;
- `SinaXhpm/Submarine`, the app.

1. **Intro**: replace the third paragraph (`This is the same code as Submarine's own sync server, …`) with:
   ```
   This is a Rust rewrite of the [PHP sync server](https://github.com/SinaXhpm/submarine-sync-server) that works the same: the same protocol, database, settings and commands. A server can move between the two either way (see [Moving from the PHP server](#moving-from-the-php-server)), and the app needs no changes.
   ```
2. **Contents**: replace `- [Install on PHP hosting without Docker](#install-on-php-hosting-without-docker)` with three lines: `- [Run without Docker](#run-without-docker)`, `- [Kubernetes](#kubernetes)`, `- [Moving from the PHP server](#moving-from-the-php-server)`.
3. **What you need**:
   - In the second bullet, replace the sub-bullet `**PHP hosting** with PHP 8.1+ and MariaDB 10.6+ (MySQL 8.0 works too; …harmless).` with:
     ```
       - a Linux machine with MariaDB 10.6+ or MySQL 8.0, to [run the program itself](#run-without-docker) (MySQL from 8.0.20 logs deprecation notes about `VALUES()` in the sync queries, which are harmless);
       - a [Kubernetes](#kubernetes) cluster.
     ```
   - In the first sub-bullet, replace `a small VPS with 1 GB of memory` with `a small VPS with 512 MB of memory (1 GB if the image has to be built there)`.
4. **Install on a server with one command**:
   - URL: `https://raw.githubusercontent.com/lxtsuddy/submarine-sync-server-rs/master/install.sh`.
   - In the last paragraph, replace `but the images (PHP, MariaDB, Caddy) still come from Docker Hub` with `but the images still come from Docker Hub (MariaDB, Caddy) and ghcr.io (the server; where that can't be reached, it is built on the machine, which takes a few minutes and about 2 GB of memory or swap)`.
5. **Manage the server** table, `update` row: replace `rebuild and restart` with `get its image and restart`.
6. **Install by hand with Docker**: replace the code block with:
   ```sh
   git clone https://github.com/lxtsuddy/submarine-sync-server-rs.git
   cd submarine-sync-server-rs
   ./setup.sh                 # makes .env with random secrets
   docker compose pull        # the server's image (where ghcr.io can't be reached: docker compose build)
   docker compose up -d       # the server, the database and the hourly clean-up
   docker compose exec app submarine-sync-server admin invite you@example.com
   ```
   In the next code block, `docker compose exec app php bin/admin.php check` → `docker compose exec app submarine-sync-server admin check`. Building needs BuildKit, which is Docker's default since version 23; add that sentence to the paragraph after the block.
7. **HTTPS**, **Accounts and invitations**, **The web admin panel**:
   - every `php bin/admin.php` becomes `submarine-sync-server admin`;
   - `docker compose run --rm app php bin/admin.php hash-password` becomes `docker compose run --rm app submarine-sync-server admin hash-password`;
   - in Accounts, `or \`php bin/admin.php ...\` in the server's folder without Docker` becomes ``or `submarine-sync-server admin ...` without Docker``.
8. **Mail**: delete the last sentence (`On plain PHP hosting, \`mail\` uses the host's own mail system instead (\`SUBMARINE_MAIL_TRANSPORT=mail\`).`).
9. **Replace the whole section `## Install on PHP hosting without Docker`** with:
   ````markdown
   ## Run without Docker

   On a Linux machine with MariaDB 10.6+ or MySQL 8.0:

   1. **The program.** Build it with Rust 1.90 or newer (`cargo build --release`, then `target/release/submarine-sync-server`), or take it out of the image without a Rust toolchain: `docker buildx build --target bin --output type=local,dest=. .` in this folder. Put it in `/usr/local/bin/`.
   2. **Database.** Make a database and a user with all rights on it.
   3. **Settings.** Copy `config.example.toml` to `/etc/submarine-sync-server/config.toml` and fill in the database, a token pepper (`openssl rand -hex 32`) and the rest you need. `SUBMARINE_*` environment variables override it ([Settings](#settings)). `listen` (or `SUBMARINE_LISTEN`) is where the server listens, `0.0.0.0:8080` by default; `[::]:8080` takes IPv6 too.
   4. **A user and the services.**
      ```sh
      sudo useradd --system --no-create-home --shell /usr/sbin/nologin submarine-sync
      sudo chown root:submarine-sync /etc/submarine-sync-server/config.toml
      sudo chmod 640 /etc/submarine-sync-server/config.toml
      sudo cp deploy/systemd/submarine-sync-server.service deploy/systemd/submarine-sync-server-cron.* /etc/systemd/system/
      sudo systemctl daemon-reload
      sudo systemctl enable --now submarine-sync-server submarine-sync-server-cron.timer
      ```
      The service makes the tables when it starts (`submarine-sync-server migrate`), and the timer runs the clean-up every hour. The access log and errors go to the journal: `journalctl -u submarine-sync-server`.
   5. **HTTPS.** Put a reverse proxy with a certificate in front (Caddy, nginx), as in [HTTPS](#https), and set `security.trusted_proxies` to its address (`127.0.0.1` when it is on the same machine).
   6. **Check and invite.** `SUBMARINE_CONFIG_FILE=/etc/submarine-sync-server/config.toml submarine-sync-server admin check`, then the same with `admin invite you@example.com`. Without a terminal, switch on the [web admin panel](#the-web-admin-panel) and invite from there.

   The server reads its settings when it starts: after a change, `sudo systemctl restart submarine-sync-server`. If a setting is wrong, it doesn't start and says which one (`journalctl -u submarine-sync-server`).
   ````
10. **Insert, after that section,** a `## Kubernetes` section. Write it to cover:
    - the files under `deploy/kubernetes`: base, secret.example.yaml, components/mariadb, overlays/with-mariadb, examples/ingress.yaml;
    - the order: `kubectl create namespace submarine-sync`, fill in and apply a copy of `secret.example.yaml`, then `kubectl apply -k deploy/kubernetes/overlays/with-mariadb` (or `deploy/kubernetes/base` with your own database, after setting `SUBMARINE_DB_HOST` in `config.yaml`, or better, in an overlay of your own that patches the ConfigMap; show a five-line example overlay);
    - making the admin hash: `docker run --rm -it ghcr.io/lxtsuddy/submarine-sync-server-rs:1.0.0 submarine-sync-server admin hash-password`;
    - inviting: `kubectl -n submarine-sync exec -it deploy/submarine-sync-server -- submarine-sync-server admin invite you@example.com`;
    - HTTPS through the example Ingress, and `SUBMARINE_TRUSTED_PROXIES`;
    - the panel through `kubectl -n submarine-sync port-forward svc/submarine-sync-server 8080:8080` with `SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1`, and not with a service mesh;
    - more replicas are fine;
    - the clean-up CronJob;
    - backups with the same dump as the compose one: `kubectl -n submarine-sync exec statefulset/mariadb -- sh -c 'MYSQL_PWD="$MARIADB_ROOT_PASSWORD" exec mariadb-dump -uroot --single-transaction --quick --skip-lock-tables --default-character-set=utf8mb4 submarine' > submarine-backup.sql`; keep the Secret's token pepper with it.
11. **Insert** a `## Moving from the PHP server` section:
    ````markdown
    ## Moving from the PHP server

    The database, `.env` and the backups are the same for both servers, so a server moves in place, either way.

    **Installed with `install.sh`** (the `submarine-sync` command):

    ```sh
    sudo git -C /opt/submarine-sync remote set-url origin https://github.com/lxtsuddy/submarine-sync-server-rs.git
    sudo submarine-sync update v1.0.0
    ```

    `update` makes a backup first, then moves to this version and restarts. The PHP version's `update` builds the image on the machine (a few minutes, about 2 GB of memory or swap); after this, updates download it. Back to PHP: the same two commands with `https://github.com/SinaXhpm/submarine-sync-server.git` and its release.

    **By hand with Docker:** in the server's folder, `git remote set-url origin https://github.com/lxtsuddy/submarine-sync-server-rs.git`, `git fetch --tags`, `git checkout v1.0.0`, `docker compose pull`, `docker compose up -d`.

    **PHP hosting:** make a backup of the database (`mariadb-dump`), set up this server [without Docker](#run-without-docker) or with Docker, load the backup into its database, and copy the settings from `config.php` to `config.toml` (the same names, in TOML) or `.env`. Keep the token pepper, or every device has to sign in again.
    ````
12. **Settings**:
    - the first paragraph becomes: `Docker reads them from \`.env\`. Without Docker, use \`config.toml\` (copied from \`config.example.toml\`, next to the program or where \`SUBMARINE_CONFIG_FILE\` says); environment variables override it. The server reads them when it starts.`;
    - the table header `| Environment variable | In config.php | Default | What it does |` → `| Environment variable | In config.toml | Default | What it does |`;
    - the `SUBMARINE_MAIL_TRANSPORT` row's last cell: `` `off` or `smtp`. ``;
    - the `SUBMARINE_ADMIN_PASSWORD_HASH` row: `` From `submarine-sync-server admin hash-password`. ``;
    - the `SUBMARINE_LOGIN_FLOOR_MS` row: `` `bin/admin.php check` `` → `` `submarine-sync-server admin check` ``;
    - check every default in the table against `config::defaults()` in `src/config.rs`, and fix any that differ.

    Keep the table's other rows as they are: the test reads them.

    The paragraph `The rate limits and code lifetimes are in \`src/lib/Config.php\` and can be changed in \`config.php\` under \`limits\`.` → `The rate limits and code lifetimes are in \`src/config.rs\` and can be changed in \`config.toml\` under \`[limits]\`.`

    The last paragraph becomes: `If a setting is wrong, the server doesn't start and lists what is wrong: \`submarine-sync check\` (or \`docker compose logs app\`) says which setting, as does \`submarine-sync-server admin check\` without Docker.`
13. **Backups and upgrades**:
    - in the bullet `sudo submarine-sync update makes a backup, moves to the newest release, rebuilds the image with the newest builds of its base images, and restarts.`, replace `rebuilds the image with the newest builds of its base images` with `downloads its image (and the newest builds of the database's and Caddy's)`;
    - "To upgrade" code block: `git pull`, `docker compose pull`, `docker compose up -d`;
    - the last paragraph: `The app container runs \`submarine-sync-server migrate\` when it starts: it makes missing tables and applies the changes a new version brings to existing ones. Without Docker, replace the program and restart the service, which runs it too.`
14. **Limits**: append `Server side: at most 32 database connections at once, each request waits up to 5 s for one (then it is answered 503 \`db_unavailable\`), and a connection that sends nothing for 60 s, while its request is being sent or between requests, is closed.`
15. **Security**:
    - **Docker defaults** paragraph: keep `runs as \`www-data\``, and replace `and its access log leaves out query strings` with `and its access log (Apache's format, on stdout) leaves out query strings, without Docker too`;
    - **Keep it up to date**: `(PHP, MariaDB, Caddy)` → `(the server's, MariaDB's, Caddy's)`.
16. **Tests**: replace the paragraph with:
    ```
    `cargo test` runs the unit and integration tests (the database ones need `eval "$(scripts/dev-db.sh)"` first). `scripts/parity.sh` runs the PHP server's own end-to-end suites against this one, `tests/docker/e2e.sh` and `tests/docker/ops-test.sh` check the Docker setup and the `submarine-sync` command, and `tests/kubernetes/e2e.sh` the Kubernetes files. They start their own databases and stacks; see `tests/parity/README.md` and `tests/docker/README.md`. Never point a suite at a real server's database: they empty it.
    ```
17. **Help**: `Problems with this server: open an issue in this repository.` stays. Add `- The PHP server: [submarine-sync-server](https://github.com/SinaXhpm/submarine-sync-server).`.

- [ ] **Step 4: `SECURITY.md`, `LICENSE`, `.gitattributes`, `.gitignore`**

`SECURITY.md`: copy PHP `SECURITY.md`, then:
- replace the first paragraph under "Reporting a problem" with: `Please report security problems privately through this repository's **Security** tab (**Report a vulnerability**), not as a public issue. Say what you found, how to see it, and which version or commit it is in. You get an answer within a few days, and a fix as soon as it is ready. Tell me if you want to be named in the release notes.`;
- replace its second paragraph with: `This covers the code in this repository. Problems in the Submarine app go to [its repository](https://github.com/SinaXhpm/Submarine); problems in the PHP server to [that one](https://github.com/SinaXhpm/submarine-sync-server).`;
- `Keep \`.env\` or \`config.php\` private` → `Keep \`.env\` or \`config.toml\` private`;
- `(by hand: \`git pull\`, \`docker compose build --pull\`, \`docker compose up -d\`)` → `(by hand: \`git pull\`, \`docker compose pull\`, \`docker compose up -d\`)`.

`LICENSE`: copy PHP `LICENSE`. Below the line `Copyright (c) 2026 Sina Xhpm`, add the line `Copyright (c) 2026 lxtsuddy`.

`.gitattributes`: copy PHP `.gitattributes`. Change the comment to `# Unix line endings everywhere (shell scripts and the program's sources run on Linux).`

`.gitignore`: keep its two lines, then add:

```
/.env
/config.toml
/.submarine-sync.lock
```

- [ ] **Step 5: Run the tests**

Run: `cargo test --test deploy_test`
Expected: all PASS.

Then check the anchors: every `](#…)` link in README.md must point at a heading that exists:

```bash
for a in $(grep -o '](#[a-z0-9-]*)' README.md | sed 's/](#//; s/)//' | sort -u); do
  grep -qiE "^#+ $(echo "$a" | sed 's/-/[ -]/g')\$" README.md || echo "missing anchor: $a"
done
```

Expected: no output. (Headings with punctuation are matched loosely; check any reported anchor by hand.)

- [ ] **Step 6: fmt, clippy, full test, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add README.md SECURITY.md LICENSE .gitattributes .gitignore tests/deploy_test.rs
git commit -m "README for the Rust server, its settings-table test, and the repository files

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 11: CI, release, and the release notes for maintainers

**Files:**
- Create: `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `docs/RELEASING.md`

- [ ] **Step 1: `.github/workflows/ci.yml`**

```yaml
name: ci
on:
  push:
  pull_request:
jobs:
  test:
    runs-on: ubuntu-latest
    services:
      mariadb:
        image: mariadb:11.4.12
        env:
          MARIADB_DATABASE: submarine_test
          MARIADB_USER: submarine
          MARIADB_PASSWORD: submarine
          MARIADB_ROOT_PASSWORD: root
        ports: ["13306:3306"]
        options: >-
          --health-cmd "healthcheck.sh --connect --innodb_initialized"
          --health-interval 2s --health-timeout 5s --health-retries 60
    env:
      SUBMARINE_TEST_DB_URL: mysql://submarine:submarine@127.0.0.1:13306/submarine_test
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@master
        with:
          toolchain: "1.97"
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2
      - run: cargo fmt --check
      - run: cargo clippy --all-targets -- -D warnings
      - run: cargo test
  parity:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@master
        with:
          toolchain: "1.97"
      - uses: Swatinem/rust-cache@v2
      - run: scripts/parity.sh
```

- [ ] **Step 2: `.github/workflows/release.yml`**

```yaml
# A tag vX.Y.Z: check it matches the version, run the Docker and Kubernetes
# suites, then push ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z (amd64 and
# arm64) and make the GitHub release. By hand (workflow_dispatch): the checks
# and suites only.
name: release
on:
  push:
    tags: ["v*"]
  workflow_dispatch:
permissions:
  contents: write
  packages: write
jobs:
  version:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: The tag is the version in Cargo.toml
        if: github.ref_type == 'tag'
        run: |
          want=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
          [ "${GITHUB_REF_NAME#v}" = "$want" ] || { echo "Tag $GITHUB_REF_NAME, but Cargo.toml says $want" >&2; exit 1; }
  e2e:
    needs: version
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh
      - run: SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh
      - run: SUBMARINE_TEST_DISPOSABLE=1 sh tests/kubernetes/e2e.sh
  publish:
    needs: e2e
    if: github.ref_type == 'tag'
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - id: v
        run: echo "version=${GITHUB_REF_NAME#v}" >> "$GITHUB_OUTPUT"
      # The program is cross-compiled; the arm64 image's own "apt-get install
      # curl" runs under emulation.
      - uses: docker/setup-qemu-action@v3
      - uses: docker/setup-buildx-action@v3
      - uses: docker/login-action@v3
        with:
          registry: ghcr.io
          username: ${{ github.actor }}
          password: ${{ secrets.GITHUB_TOKEN }}
      - uses: docker/build-push-action@v6
        with:
          context: .
          platforms: linux/amd64,linux/arm64
          push: true
          tags: ghcr.io/lxtsuddy/submarine-sync-server-rs:${{ steps.v.outputs.version }}
      - name: GitHub release
        env:
          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}
        run: gh release create "$GITHUB_REF_NAME" --verify-tag --generate-notes
```

- [ ] **Step 3: Check the workflow syntax**

```bash
docker run --rm -v "$PWD:/repo" -w /repo rhysd/actionlint:latest -color
```

Expected: no errors. (`shellcheck` findings in `run:` blocks count as errors; fix them.)

- [ ] **Step 4: `docs/RELEASING.md`**

```markdown
# Releasing

`install.sh` and `submarine-sync update` install the newest `vX.Y.Z` tag, and that tag's
`docker-compose.yml` names the image `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`. So the image
must be on ghcr.io before anyone updates: the tag's workflow pushes it.

1. Set the new version in three places:
   - `Cargo.toml` (`version = "X.Y.Z"`), then run `cargo build` so that `Cargo.lock` follows;
   - `docker-compose.yml` (both `ghcr.io/lxtsuddy/submarine-sync-server-rs:X.Y.Z`);
   - `deploy/kubernetes/base/kustomization.yaml` (`newTag: "X.Y.Z"`).

   The README and `deploy/` files that name the image need the new version too.
   `cargo test --test deploy_test` finds any place you missed.
2. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (with
   `eval "$(scripts/dev-db.sh)"`), `scripts/parity.sh`.
3. Commit on `master`, then `git tag vX.Y.Z` and `git push origin master vX.Y.Z`.
4. The `release` workflow checks the tag against `Cargo.toml` and runs the Docker and Kubernetes
   suites. Then it pushes the image for amd64 and arm64, and makes the GitHub release.
5. The first time only: on GitHub, make the package `submarine-sync-server-rs` public (Package
   settings → Change visibility), or nobody can pull it without signing in.

A release that fails after the tag was pushed: fix it, delete the tag (`git push origin :vX.Y.Z`,
`git tag -d vX.Y.Z`), and tag again. No image was pushed unless the `publish` job ran.
```

- [ ] **Step 5: Run the version test, then commit**

Run: `cargo test --test deploy_test`
Expected: PASS. `docs/RELEASING.md` names no versioned image, so it passes trivially.

```bash
git add .github docs/RELEASING.md
git commit -m "CI and release workflows; how to release

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 12: Docs in step with the code, and the acceptance run

**Files:**
- Modify: `CLAUDE.md`, `docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`, `docs/superpowers/phase1-followups.md`

- [ ] **Step 1: Phase 1 spec**

In `docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`, under `### 刻意不同之處`:
- to the end of item 4, add: `在 Docker 映像裡，如果 \`SUBMARINE_LISTEN\` 沒設、而且容器有 IPv6（\`/proc/net/if_inet6\` 存在），entrypoint 會把它設成 \`[::]:8080\`，對應 Apache \`Listen 8080\` 的雙棧行為（第三期）。`
- after item 5, add item 6: `6. **\`serve\` 自己寫 access log**（第三期）。PHP 版的 access log 由 Apache 寫；Rust 版由 \`serve\` 照 Apache 的格式 \`%a %t "%m %U %H" %>s %B %Dus\` 寫到 stdout，只記路徑，不記 query string。細節見 \`docs/superpowers/specs/2026-12-03-phase3-deployment-design.md\` 第 2 節。`

In the execution-model part (the bullet list that has `- **log** 寫到 stderr…`), after that bullet add:
`- **連線**（第三期）：\`src/http/conn.rs\` 自己的 accept loop，只開 HTTP/1。讀 request head（含 keep-alive 閒置）和每次等 body 資料都是 60 秒逾時，對應 Apache 的 \`Timeout 60\`。`

- [ ] **Step 2: `CLAUDE.md`**

1. In "Decided deviations", after the bullet `**There is no \`mail.transport = mail\`.** …`, insert two bullets:
   ```markdown
   - **A `listen` setting** (`SUBMARINE_LISTEN`, default `0.0.0.0:8080`): Apache listened for PHP. In the Docker image the entrypoint sets `[::]:8080` when the container has IPv6 at all, as Apache's `Listen 8080` took both.
   - **`serve` writes the access log itself**, on stdout, in Apache's format `%a %t "%m %U %H" %>s %B %Dus` (the path without the query string, the TCP peer as `%a`). PHP's came from Apache (`docker/apache.conf`).
   ```
   Move the "Command names in text" bullet so it comes after them. The order must match the spec: config file, refuses to start, mail, listen, command names, access log. Renumber nothing (the CLAUDE.md list is unnumbered), but keep that order.
2. In "Commands", add:
   ```markdown
   - `SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh`, `… tests/docker/ops-test.sh`, `… tests/kubernetes/e2e.sh`: the Docker image and compose stack, the `submarine-sync` command, and the Kubernetes manifests on kind (see `tests/docker/README.md`). Each builds what it needs and ends with `ALL PASS`.
   ```
3. In "Schema, migrations, CLI", replace the bullet `The deployment scripts (\`Dockerfile\`, …) call \`php bin/*.php\`. They would need to call the Rust binaries.` with:
   ```markdown
   - Deployment (phase 3): `Dockerfile`, `docker-compose.yml`, `install.sh`, `submarine-sync`, `setup.sh` and `.env.example` are the PHP repo's files with only the edits in the phase 3 spec. Diff them against PHP when you change them. The image is `ghcr.io/lxtsuddy/submarine-sync-server-rs`; releases are in `docs/RELEASING.md`. `deploy/kubernetes` and `deploy/systemd/submarine-sync-server*` are this repo's own.
   ```
4. In the intro list, after "The design for each phase is in `docs/superpowers/specs/`", nothing changes. In "Request pipeline" item 4 nothing changes.

- [ ] **Step 3: `docs/superpowers/phase1-followups.md`**

1. Delete the whole `## Before phase 3 (deployment)` section, with its three bullets. All three are done:
   - the pool: decided, no setting;
   - the README/compose checks: `tests/deploy_test.rs`;
   - the gateway test: `SUBMARINE_IN_DOCKER` is set only in the image's final stage, and tests don't run there.
2. Add these rows to the "Known small differences from PHP" table:
   ```markdown
   | Connection whose request head times out | Closed, no log line. | Apache answers 408 and logs it. |
   | Kept-alive idle connection | Closed after 60 s (the head timeout). | `KeepAliveTimeout 5`, `MaxKeepAliveRequests 100`. |
   | Access log `%U` of a broken %-escape | Kept as it is. | Apache answers 400 before it gets that far. |
   ```

- [ ] **Step 4: The acceptance run**

Run each, in order, and keep the output:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
eval "$(scripts/dev-db.sh)" && cargo test
scripts/parity.sh && grep -cE '[0-9a-f]{48}' target/parity/server.log
scripts/parity.sh
SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh
SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh
SUBMARINE_TEST_DISPOSABLE=1 sh tests/kubernetes/e2e.sh
```

Expected:
- fmt and clippy are clean;
- every test passes;
- `ALL SUITES PASS` twice, and the grep count is `0`;
- each shell suite ends with `ALL PASS`.

The k8s suite is the exception described in Task 9 Step 14: if kind can't start here, record that and say so.

- [ ] **Step 5: Commit**

```bash
git add CLAUDE.md docs/superpowers/specs/2026-12-02-phase1-core-server-design.md docs/superpowers/phase1-followups.md
git commit -m "Phase 3 docs: deviations 4 and 6, CLAUDE.md, followups

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

The two manual checks from the spec are left to the user and listed in the final report:
- `install.sh --no-https` on a throwaway machine;
- moving a PHP install to this one.

Both need a fresh VM with systemd and network access, and the pushed GitHub repository.

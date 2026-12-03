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
            "/late",
            post(|body: Body| async move {
                // Server-side work (auth, rate limits, pool waits) before the body is read.
                tokio::time::sleep(Duration::from_millis(800)).await;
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
    let h = tokio::spawn(conn::serve(
        l,
        app,
        SHORT,
        stop.clone(),
        Duration::from_secs(2),
    ));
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
    let mut s = send(
        addr,
        b"GET /peer HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("closed");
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
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("closed");
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
    assert!(text.ends_with("\r\n\r\n4"), "{text}");
}

/// The idle timer counts the client's silence, not the server's own time before it reads.
#[tokio::test]
async fn server_time_before_the_first_body_read_is_not_client_silence() {
    let (addr, _stop, _h) = start(app()).await;
    let mut s = send(
        addr,
        b"POST /late HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 4\r\n\r\n",
    )
    .await;
    // The handler starts reading at 800 ms (over body_idle) and finds nothing yet; the body
    // arrives 200 ms into its wait. Only the time since that first read counts.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    s.write_all(b"abcd").await.unwrap();
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("closed");
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
    assert!(text.ends_with("\r\n\r\n4"), "{text}");
}

#[tokio::test]
async fn stop_finishes_the_request_in_flight_and_takes_no_new_ones() {
    let (addr, stop, h) = start(app()).await;
    let mut s = send(
        addr,
        b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.cancel();
    let out = read_to_close(&mut s, Duration::from_secs(3))
        .await
        .expect("closed");
    assert!(String::from_utf8_lossy(&out).ends_with("done"));
    tokio::time::timeout(Duration::from_secs(3), h)
        .await
        .unwrap()
        .unwrap();
    assert!(TcpStream::connect(addr).await.is_err());
}

/// In the image the server listens on [::]:8080, where IPv4 clients arrive as ::ffff:a.b.c.d.
/// The rate limits (and clientIp, the panel) must still see the IPv4 address.
#[tokio::test]
async fn ipv4_through_a_dual_stack_listener_is_keyed_as_ipv4() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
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
    let out = read_to_close(&mut s, Duration::from_secs(10))
        .await
        .unwrap();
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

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
                // A peer that went away before we accepted it: just try the next one.
                Err(e) if is_connection_error(&e) => continue,
                // Out of file descriptors and the like: wait a second (as axum::serve does),
                // but not past a stop.
                Err(_) => {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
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

fn is_connection_error(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        e.kind(),
        ConnectionRefused | ConnectionAborted | ConnectionReset
    )
}

/// A request body that fails when the client sends nothing more for `idle`. The clock starts
/// at the first read, not when the request arrives: the server's own work before the handler
/// reads the body (rate limits, auth, waiting for a pooled connection) is not client silence.
struct IdleTimeout<B> {
    inner: B,
    idle: Duration,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl<B> IdleTimeout<B> {
    fn new(inner: B, idle: Duration) -> Self {
        IdleTimeout {
            inner,
            idle,
            sleep: None,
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
                // Re-armed from the next read.
                this.sleep = None;
                Poll::Ready(r.map(|f| f.map_err(Into::into)))
            }
            Poll::Pending => match this
                .sleep
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(this.idle)))
                .as_mut()
                .poll(cx)
            {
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

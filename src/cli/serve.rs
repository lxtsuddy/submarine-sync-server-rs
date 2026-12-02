//! `submarine-sync-server serve`: run the HTTP server until SIGTERM or Ctrl-C.

pub async fn run(_args: &[String]) -> i32 {
    let config = match crate::config::load(&crate::config::env_snapshot()) {
        Ok(c) => c,
        Err(problems) => {
            for p in problems {
                eprintln!("[submarine] config: {p}");
            }
            return 1;
        }
    };
    let pool = crate::db::pool(&config);
    let listener = match tokio::net::TcpListener::bind(config.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[submarine] could not listen on {}: {e}", config.listen);
            return 1;
        }
    };
    let state = std::sync::Arc::new(crate::http::pipeline::AppState {
        config: std::sync::Arc::new(config),
        pool,
        tasks: Default::default(),
    });
    let app = crate::http::pipeline::router(state.clone())
        .into_make_service_with_connect_info::<std::net::SocketAddr>();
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
    let serving = std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(stop.clone().cancelled_owned()),
    );
    tokio::pin!(serving);
    let first = tokio::select! {
        r = &mut serving => Some(r),
        _ = stop.cancelled() => None,
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let served = match first {
        Some(r) => r,
        None => tokio::time::timeout_at(deadline, serving)
            .await
            .unwrap_or(Ok(())),
    };
    state.tasks.close();
    let _ = tokio::time::timeout_at(deadline, state.tasks.wait()).await;
    if let Err(e) = served {
        eprintln!("[submarine] {e}");
        return 1;
    }
    0
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
}

mod common;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::Request;
use std::{net::SocketAddr, sync::Arc};
use submarine_sync_server::{config, http::pipeline};
use tower::ServiceExt;

async fn app(extra: &[(&str, &str)]) -> Option<axum::Router> {
    let pool = common::test_pool().await?;
    let mut env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    for (k, v) in extra {
        env.insert(k.to_string(), v.to_string());
    }
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let state = Arc::new(pipeline::AppState {
        config: Arc::new(c),
        pool,
        tasks: Default::default(),
    });
    Some(
        pipeline::router(state).layer(MockConnectInfo(SocketAddr::from((
            [203, 0, 113, rand::random_range(1..=254)],
            5555,
        )))),
    )
}

async fn get(app: &axum::Router, path: &str) -> (u16, serde_json::Value) {
    let r = app
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn health_and_routing() {
    let Some(app) = app(&[]).await else { return };
    let (s, b) = get(&app, "/health").await;
    assert_eq!((s, b["ok"].as_bool()), (200, Some(true)));
    assert_eq!(get(&app, "/api/health").await.0, 200);
    let (s, b) = get(&app, "/nope").await;
    assert_eq!((s, b["error"].as_str()), (404, Some("no_route")));
    let r = app
        .clone()
        .oneshot(Request::post("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn base_path() {
    let Some(app) = app(&[("SUBMARINE_BASE_PATH", "/submarine")]).await else {
        return;
    };
    assert_eq!(get(&app, "/submarine/health").await.0, 200);
    assert_eq!(get(&app, "/submarine/api/health").await.0, 200);
    assert_eq!(get(&app, "/health").await.0, 404);
    assert_eq!(get(&app, "/submarineX/health").await.0, 404);
}

#[tokio::test]
async fn global_limit_answers_429_and_audits_once() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let (max, window) = c.limits.rate_ip_global;
    let state = Arc::new(pipeline::AppState {
        config: Arc::new(c),
        pool: pool.clone(),
        tasks: Default::default(),
    });
    // An address of its own (198.18.0.0/15, the benchmarking range), so other tests' counts don't mix in.
    let ip = std::net::Ipv4Addr::new(
        198,
        18,
        rand::random_range(0..=255),
        rand::random_range(1..=254),
    );
    let app = pipeline::router(state).layer(MockConnectInfo(SocketAddr::from((ip, 5555))));
    for _ in 0..max {
        assert_eq!(get(&app, "/health").await.0, 200);
    }
    for _ in 0..2 {
        let r = app
            .clone()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()["retry-after"], window.to_string());
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let b: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(b["error"], "rate_limited");
        assert_eq!(
            b["message"],
            "Slow down (too many requests from this address)"
        );
    }
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_events WHERE ip_address = ? AND event = 'rate_limited' AND detail = 'global'")
        .bind(ip.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

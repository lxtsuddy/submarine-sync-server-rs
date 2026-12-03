mod common;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Request};
use std::{net::SocketAddr, sync::Arc};
use submarine_sync_server::{auth, config, http::pipeline};
use tower::ServiceExt;

const PW: &str = "admin pass phrase 1";

/// The router as a browser on this machine (127.0.0.1) sees it.
async fn panel_app(
    with_hash: bool,
    extra: &[(&str, &str)],
) -> Option<(axum::Router, sqlx::MySqlPool)> {
    let pool = common::test_pool().await?;
    let mut env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    if with_hash {
        env.insert(
            "SUBMARINE_ADMIN_PASSWORD_HASH".into(),
            auth::password_hash(PW).await,
        );
    }
    for (k, v) in extra {
        env.insert(k.to_string(), v.to_string());
    }
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let state = Arc::new(pipeline::AppState {
        config: Arc::new(c),
        pool: pool.clone(),
        tasks: Default::default(),
    });
    let router =
        pipeline::router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5555))));
    Some((router, pool))
}

struct Got {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Got {
    fn h(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap())
            .unwrap_or("")
    }
}

async fn send(app: &axum::Router, req: Request<Body>) -> Got {
    let r = app.clone().oneshot(req).await.unwrap();
    let status = r.status().as_u16();
    let headers = r.headers().clone();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap();
    Got {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn get(path: &str, cookie: &str, extra: &[(&str, &str)]) -> Request<Body> {
    let mut b = Request::get(path).header("host", "localhost");
    if !cookie.is_empty() {
        b = b.header("cookie", cookie);
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    b.body(Body::empty()).unwrap()
}

fn post(path: &str, cookie: &str, form: &str) -> Request<Body> {
    let mut b = Request::post(path)
        .header("host", "localhost")
        .header("content-type", "application/x-www-form-urlencoded");
    if !cookie.is_empty() {
        b = b.header("cookie", cookie);
    }
    b.body(Body::from(form.to_string())).unwrap()
}

#[tokio::test]
async fn off_without_a_hash_and_only_over_https_or_from_here() {
    let Some((app, _)) = panel_app(false, &[]).await else {
        return;
    };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 404);
    assert!(r.body.contains("no_route"));

    let Some((app, _)) = panel_app(true, &[]).await else {
        return;
    };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 403);
    assert!(r.body.contains("HTTPS needed"));
    assert!(r.body.contains("<code>submarine-sync-server admin</code>"));
    assert_eq!(r.h("content-type"), "text/html; charset=utf-8");
    assert_eq!(r.h("x-robots-tag"), "noindex, nofollow");
    assert_eq!(r.h("strict-transport-security"), "");

    let Some((app, _)) = panel_app(true, &[("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "1")]).await else {
        return;
    };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Admin password"));
    // The style's nonce is the CSP's.
    let csp = r.h("content-security-policy").to_string();
    let nonce = csp
        .split("'nonce-")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    assert!(r.body.contains(&format!("<style nonce=\"{nonce}\">")));
    assert!(!csp.contains("script-src") && !csp.contains("unsafe-inline"));
    for (k, v) in [
        ("x-forwarded-for", "203.0.113.9"),
        ("forwarded", "for=203.0.113.9"),
        ("via", "1.1 proxy"),
    ] {
        assert_eq!(
            send(&app, get("/admin", "", &[(k, v)])).await.status,
            403,
            "{k}"
        );
    }
    let r = send(
        &app,
        Request::get("/admin")
            .header("host", "sync.example.test")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, 403);
    assert_eq!(send(&app, get("/admin/", "", &[])).await.status, 200);
    assert_eq!(send(&app, get("/adminx", "", &[])).await.status, 404);
    let r = send(
        &app,
        Request::put("/admin")
            .header("host", "localhost")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!((r.status, r.h("allow")), (405, "GET, POST"));
    assert!(r.body.contains("<p>Method not allowed.</p>"));
}

#[tokio::test]
async fn sign_in_act_and_sign_out() {
    let Some((app, pool)) = panel_app(true, &[("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "1")]).await
    else {
        return;
    };
    sqlx::query("DELETE FROM rate_limits WHERE bucket LIKE 'admin:login:%'")
        .execute(&pool)
        .await
        .unwrap();

    let r = send(&app, post("/admin", "", "do=login&password=wrong")).await;
    assert_eq!(r.status, 401);
    assert!(r.body.contains("Wrong password."));

    let r = send(
        &app,
        post(
            "/admin",
            "",
            &format!("do=login&password={}", PW.replace(' ', "+")),
        ),
    )
    .await;
    assert_eq!((r.status, r.h("location")), (303, "/admin"));
    let set = r.h("set-cookie").to_string();
    assert!(
        set.starts_with("submarine_admin=")
            && set.ends_with("; path=/admin; HttpOnly; SameSite=Strict"),
        "{set}"
    );
    let jar = set.split(';').next().unwrap().to_string();

    let r = send(&app, get("/admin", &jar, &[])).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Invite someone") && r.body.contains("Accounts ("));
    let csrf = r.body.split("name=\"csrf\" value=\"").nth(1).unwrap()[..64].to_string();

    // Without the CSRF token nothing happens, and the next page says why.
    let r = send(&app, post("/admin", &jar, "do=invite&email=x%40stage.test")).await;
    assert_eq!(r.status, 303);
    assert!(
        send(&app, get("/admin", &jar, &[]))
            .await
            .body
            .contains("That form was out of date. Try again.")
    );

    // An invitation: its code is on the page at once.
    let email = format!("{}@stage.test", common::uniq("panel"));
    let r = send(
        &app,
        post(
            "/admin",
            &jar,
            &format!("do=invite&csrf={csrf}&email={}", email.replace('@', "%40")),
        ),
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains(&format!("<h2>Invitation for {email}</h2>")));

    // A multipart form works too; an unknown account is said so.
    let body = format!(
        "--XX\r\nContent-Disposition: form-data; name=\"do\"\r\n\r\nunsuspend\r\n--XX\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n--XX\r\nContent-Disposition: form-data; name=\"uid\"\r\n\r\n0\r\n--XX--\r\n"
    );
    let req = Request::post("/admin")
        .header("host", "localhost")
        .header("cookie", &jar)
        .header("content-type", "multipart/form-data; boundary=XX")
        .body(Body::from(body))
        .unwrap();
    assert_eq!(send(&app, req).await.status, 303);
    assert!(
        send(&app, get("/admin", &jar, &[]))
            .await
            .body
            .contains("There is no such account.")
    );

    // Sign out: the cookie is cleared and the sign-in page is back.
    let r = send(
        &app,
        post("/admin", &jar, &format!("do=logout&csrf={csrf}")),
    )
    .await;
    assert_eq!((r.status, r.h("location")), (303, "/admin"));
    assert_eq!(
        r.h("set-cookie"),
        "submarine_admin=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/admin; HttpOnly; SameSite=Strict"
    );
    assert!(
        send(&app, get("/admin", &jar, &[]))
            .await
            .body
            .contains("Admin password")
    );
}

//! The request pipeline (api.php:27-38, :164-205 and :793-808): the client address, the
//! global rate limit, the base path and `/api` prefix, then the routes.

use crate::config::Config;
use crate::http::response::{self, ApiError, ApiResult, Reply, err};
use crate::{audit, db, rate_limit, routes, util};
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::mysql::MySqlPool;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub struct AppState {
    pub config: Arc<Config>,
    pub pool: MySqlPool,
    /// Work that runs after the answer has gone out (`Reply::then`); `serve` waits for it on shutdown.
    pub tasks: tokio_util::task::TaskTracker,
}

pub struct Ctx {
    pub state: Arc<AppState>,
    pub start: tokio::time::Instant,
    pub method: Method,
    /// After the base path, before `/api` is taken off.
    pub route: String,
    /// What the handlers match on.
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub remote: String,
    pub ip: String,
    pub rl_ip: String,
    /// Util::enableCompression() for this request.
    pub compression: bool,
    /// A `Mutex` only so that `Ctx` is `Sync` (axum's `Body` is not); it is reached through `&mut self`, so never contended.
    body: std::sync::Mutex<Option<Body>>,
}

impl Ctx {
    pub fn cfg(&self) -> &Config {
        &self.state.config
    }

    pub fn pool(&self) -> &MySqlPool {
        &self.state.pool
    }

    /// The header's value; several lines of it are joined with ", ".
    pub fn header(&self, name: &str) -> Option<String> {
        joined(&self.headers, name)
    }

    pub async fn read_json(&mut self, max: usize) -> Result<Value, ApiError> {
        crate::http::body::read_json(
            self.body
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
            &self.headers,
            max,
            self.compression,
        )
        .await
    }

    pub fn enable_compression(&mut self) {
        self.compression = true;
    }

    pub async fn hold_until(&self, floor_ms: u64) {
        util::hold_until(self.start, floor_ms).await;
    }

    pub async fn audit(
        &self,
        user_id: Option<i64>,
        email: Option<&str>,
        event: &str,
        success: bool,
        detail: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        audit::log(
            self.pool(),
            audit::Mode::Web,
            user_id,
            email,
            &self.ip,
            event,
            success,
            detail,
        )
        .await
    }
}

fn joined(headers: &HeaderMap, name: &str) -> Option<String> {
    let lines: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(", "))
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new().fallback(handle).with_state(state)
}

async fn handle(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let start = tokio::time::Instant::now();
    let remote = match addr.ip() {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        ip => ip,
    }
    .to_string();
    let (parts, body) = req.into_parts();
    let cfg = state.config.clone();
    let mut resolver = util::Resolver::default();
    let header_value = joined(&parts.headers, &cfg.security.client_ip_header);
    let ip = util::client_ip(
        &remote,
        header_value.as_deref(),
        &cfg.security.trusted_proxies,
        &cfg.security.client_ip_header,
        &mut resolver,
    )
    .await;
    let rl_ip = util::rate_key_ip(&ip);
    let mut ctx = Ctx {
        state: state.clone(),
        start,
        method: parts.method,
        route: String::new(),
        path: String::new(),
        query: parts.uri.query().map(str::to_string),
        headers: parts.headers,
        remote,
        ip,
        rl_ip,
        compression: false,
        body: std::sync::Mutex::new(Some(body)),
    };
    let raw_path = parts.uri.path().to_string();
    let result = run(&mut ctx, &raw_path).await;
    let reply = match result {
        Ok(r) => r,
        Err(ApiError::Reply(r)) => r,
        Err(ApiError::Db(e)) => db_error_reply(&e),
    };
    let takes_gzip = response::client_takes_gzip(ctx.header("accept-encoding").as_deref());
    let (resp, after) = response::render(reply, ctx.compression, takes_gzip);
    if let Some(job) = after {
        state.tasks.spawn(job);
    }
    resp
}

async fn run(ctx: &mut Ctx, raw_path: &str) -> ApiResult {
    // Every address gets a request budget, whatever the endpoint (api.php:164-177).
    let (global_max, global_window) = ctx.cfg().limits.rate_ip_global;
    let count = rate_limit::hit(
        ctx.pool(),
        &format!("global:ip:{}", ctx.rl_ip),
        global_window,
    )
    .await?;
    if count > global_max {
        // Logged once per address and window, not once per refused request.
        if count == global_max + 1 {
            ctx.audit(None, None, "rate_limited", false, Some("global"))
                .await?;
        }
        let ApiError::Reply(r) = err(
            429,
            "rate_limited",
            "Slow down (too many requests from this address)",
        ) else {
            unreachable!()
        };
        return Err(ApiError::Reply(
            r.header("retry-after", global_window.to_string()),
        ));
    }

    // Routing (api.php:179-195).
    let raw = if raw_path.is_empty() { "/" } else { raw_path };
    let Some(route) = strip_base(raw, &ctx.cfg().base_path) else {
        return Err(err(404, "no_route", "Not found"));
    };
    ctx.path = strip_api(&route);
    ctx.route = route;

    // Phase 2: the admin panel (api.php:197-202), when admin.password_hash is set and
    // rtrim(route, '/') equals admin.path. Until then it falls through to the routes.

    routes::dispatch(ctx).await
}

/// The path with the server's base path taken off; `None` when the request is outside it.
pub fn strip_base(path: &str, base: &str) -> Option<String> {
    let path = if path.is_empty() { "/" } else { path };
    if base.is_empty() {
        Some(path.to_string())
    } else if path == base {
        Some("/".to_string())
    } else {
        path.strip_prefix(&format!("{base}/"))
            .map(|rest| format!("/{rest}"))
    }
}

/// An optional /api in front, as on Submarine's own server: `^/api(?=/|$)`.
pub fn strip_api(path: &str) -> String {
    let rest = match path.strip_prefix("/api") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => rest,
        _ => path,
    };
    if rest.is_empty() {
        "/".to_string()
    } else {
        rest.to_string()
    }
}

/// The catch block of api.php:794-808.
fn db_error_reply(e: &sqlx::Error) -> Reply {
    let failure = |status: u16, code: &str, message: &str| {
        Reply::json(status, json!({"error": code, "message": message}))
    };
    if matches!(db::error_number(e), Some(1020 | 1205 | 1213)) {
        eprintln!("[submarine] busy: {e}");
        failure(503, "busy", "The server was busy; try again.").header("retry-after", "1")
    } else if db::is_unavailable(e) {
        eprintln!("[submarine] database connection failed: {e}");
        failure(503, "db_unavailable", "The database is not reachable.")
    } else {
        eprintln!("[submarine] {e}");
        failure(500, "internal", "Internal server error")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base_path_and_api_prefix() {
        assert_eq!(strip_base("/health", ""), Some("/health".into()));
        assert_eq!(strip_base("/submarine", "/submarine"), Some("/".into()));
        assert_eq!(
            strip_base("/submarine/health", "/submarine"),
            Some("/health".into())
        );
        assert_eq!(strip_base("/submarineX/health", "/submarine"), None);
        assert_eq!(strip_base("/health", "/submarine"), None);
        assert_eq!(strip_api("/api/health"), "/health");
        assert_eq!(strip_api("/api"), "/");
        assert_eq!(strip_api("/apix/health"), "/apix/health");
        assert_eq!(strip_api("/health"), "/health");
    }
}

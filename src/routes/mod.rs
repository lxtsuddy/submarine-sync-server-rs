pub mod auth;
pub mod sharing;
pub mod sync;

use crate::http::pipeline::Ctx;
use crate::http::response::{ApiResult, Reply, err};
use axum::http::Method;
use serde_json::json;

/// api.php's routes, in its order. Each later task adds its arms here.
pub async fn dispatch(ctx: &mut Ctx) -> ApiResult {
    let m = ctx.method.clone();
    let path = ctx.path.clone();
    match (m, path.as_str()) {
        (Method::GET, "/health") => Ok(Reply::ok(json!({"ok": true, "time": crate::util::now()}))),
        (Method::POST, "/auth/signup") => auth::signup(ctx).await,
        (Method::GET | Method::POST, "/auth/verify") => auth::verify(ctx).await,
        (Method::POST, "/auth/set-password") => auth::set_password(ctx).await,
        (Method::POST, "/auth/login") => auth::login(ctx).await,
        (Method::POST, "/auth/logout") => auth::logout(ctx).await,
        (Method::POST, "/auth/delete-account") => auth::delete_account(ctx).await,
        (Method::POST, "/auth/request-reset") => auth::request_reset(ctx).await,
        (Method::POST, "/auth/reset-with-token") => auth::reset_with_token(ctx).await,
        (Method::POST, "/auth/request-login") => auth::request_login(ctx).await,
        (Method::POST, "/auth/login-with-link") => auth::login_with_link(ctx).await,
        (Method::GET, "/sync/profiles") => sync::profiles(ctx).await,
        (Method::POST, "/sync/delete") => sync::delete(ctx).await,
        (Method::POST, "/sync") => sync::sync(ctx).await,
        (_, p) if p.starts_with("/keys/") || p.starts_with("/shares/") => {
            sharing::handle(ctx).await
        }
        _ => Err(err(404, "no_route", "Not found")),
    }
}

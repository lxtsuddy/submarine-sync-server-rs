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
        _ => Err(err(404, "no_route", "Not found")),
    }
}

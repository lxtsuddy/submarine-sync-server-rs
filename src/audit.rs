//! Event log: one row per sign-in, sync, share change or admin action
//! (Audit.php). Never the contents of a profile.

use crate::{php, rate_limit, util};
use sqlx::mysql::MySqlPool;

/// Failed requests that belong to no account are logged at most this many
/// times an hour per address.
pub const ANON_FAILURES_PER_HOUR: i64 = 60;

/// `Web` is PHP's `$rl !== null` (the cap applies); the command line logs everything.
#[derive(Clone, Copy)]
pub enum Mode {
    Web,
    Cli,
}

#[allow(clippy::too_many_arguments)]
pub async fn log(
    pool: &MySqlPool,
    mode: Mode,
    user_id: Option<i64>,
    email: Option<&str>,
    ip: &str,
    event: &str,
    success: bool,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    if user_id.is_none()
        && !success
        && matches!(mode, Mode::Web)
        && rate_limit::hit(pool, &format!("audit:anon:{}", util::rate_key_ip(ip)), 3600).await?
            > ANON_FAILURES_PER_HOUR
    {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO auth_events (user_id, email, ip_address, event, success, detail, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(email.map(|e| php::mb_substr(e, 191)))
    .bind(php::mb_substr(ip, 45))
    .bind(php::mb_substr(event, 32))
    .bind(if success { 1_i64 } else { 0 })
    .bind(detail.map(|d| php::mb_substr(d, 255)))
    .bind(util::now())
    .execute(pool)
    .await?;
    Ok(())
}

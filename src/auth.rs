//! Sign-in tokens, password checks and the lockout (Auth.php).

use crate::config::Config;
use crate::db;
use crate::http::pipeline::Ctx;
use crate::http::response::{ApiError, err};
use crate::{php, util};
use axum::http::HeaderMap;
use sqlx::mysql::MySqlPool;

/// The cost PHP 8.4's `password_hash()` uses by default.
pub const BCRYPT_COST: u32 = 12;

/// A bcrypt hash of random text that no password matches (Auth::DUMMY_HASHES[12]). A check
/// with no real hash to test runs this one, so it takes as long as a real one.
pub const DUMMY_HASH: &str = "$2y$12$Ul8mg3GWqYwspSW2GscX4OqUNnC0XF6oNjrnmvy8y.lBlZ/YTiSDu";

pub async fn password_hash(password: &str) -> String {
    let pw = password.to_string();
    tokio::task::spawn_blocking(move || {
        bcrypt::hash_with_result(pw, BCRYPT_COST)
            .map(|h| h.format_for_version(bcrypt::Version::TwoY))
    })
    .await
    .expect("the bcrypt task did not panic")
    .expect("bcrypt takes any password it is given")
}

pub async fn password_verify(password: &str, hash: &str) -> bool {
    let (pw, hash) = (password.to_string(), hash.to_string());
    tokio::task::spawn_blocking(move || verify_now(&pw, &hash))
        .await
        .unwrap_or(false)
}

/// PHP's password_verify for the hashes PHP makes: bcrypt (`$2y$`) and argon2 (`$argon2i$`,
/// `$argon2id$`, which the admin password hash may be). The parameters come from the hash.
fn verify_now(pw: &str, hash: &str) -> bool {
    if hash.starts_with("$argon2i$") || hash.starts_with("$argon2id$") {
        use argon2::{Argon2, PasswordHash, PasswordVerifier};
        return PasswordHash::new(hash)
            .is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok());
    }
    bcrypt::verify(pw, hash).unwrap_or(false)
}

/// `password_needs_rehash($hash, PASSWORD_DEFAULT)`: not `$2y$` at cost 12.
pub fn needs_rehash(hash: &str) -> bool {
    !(hash.starts_with("$2y$12$") && hash.len() == 60)
}

pub struct Caller {
    pub user_id: i64,
    pub email: String,
    pub token_hash: String,
}

/// The header's value as PHP's `$_SERVER` holds it, or `""` when absent. Any other value,
/// `"0"` included, is there: under Apache/FPM the `getallheaders()` fallback gives PHP the
/// raw `"0"`.
fn read_header(headers: &HeaderMap, name: &str) -> String {
    crate::http::header_joined(headers, name).unwrap_or_default()
}

/// Auth::readAuthToken: `X-Auth-Token` first, then `Authorization: Bearer`; `""` when neither.
pub fn read_auth_token(headers: &HeaderMap) -> String {
    let xtok = read_header(headers, "x-auth-token");
    if !xtok.is_empty() {
        return php::trim(&xtok).to_string();
    }
    let auth = read_header(headers, "authorization");
    if auth.len() >= 7 && auth.as_bytes()[..7].eq_ignore_ascii_case(b"Bearer ") {
        return php::trim(&auth[7..]).to_string();
    }
    String::new()
}

/// Auth::requireAuth (Auth.php:50-103).
pub async fn require_auth(ctx: &Ctx) -> Result<Caller, ApiError> {
    let token = read_auth_token(&ctx.headers);
    if token.is_empty() {
        return Err(err(401, "invalid_token", "Missing auth token"));
    }
    if token.len() < 32 || token.len() > 128 {
        ctx.audit(None, None, "invalid_token", false, Some("malformed"))
            .await?;
        return Err(err(401, "invalid_token", "Malformed token"));
    }

    let token_hash = util::hash_token(&token, &ctx.cfg().security.token_pepper);

    let row = sqlx::query(
        "SELECT t.user_id, t.expires_at, u.email, u.status
               FROM auth_tokens t
               JOIN users u ON u.id = t.user_id
              WHERE t.token_hash = ?",
    )
    .bind(&token_hash)
    .fetch_optional(ctx.pool())
    .await?;
    let Some(row) = row else {
        ctx.audit(None, None, "invalid_token", false, Some("unknown"))
            .await?;
        return Err(err(401, "invalid_token", "Unknown token"));
    };
    let user_id = db::int(&row, "user_id");
    let email = db::string(&row, "email");
    if db::int(&row, "expires_at") < util::now() {
        ctx.audit(
            Some(user_id),
            Some(&email),
            "invalid_token",
            false,
            Some("expired"),
        )
        .await?;
        return Err(err(
            401,
            "invalid_token",
            "Token expired \u{2014} sign in again",
        ));
    }
    if db::string(&row, "status") == "banned" {
        ctx.audit(
            Some(user_id),
            Some(&email),
            "invalid_token",
            false,
            Some("banned"),
        )
        .await?;
        return Err(err(403, "account_banned", "Account suspended"));
    }

    // Touch last_used_at.
    sqlx::query("UPDATE auth_tokens SET last_used_at = ? WHERE token_hash = ?")
        .bind(util::now())
        .bind(&token_hash)
        .execute(ctx.pool())
        .await?;

    Ok(Caller {
        user_id,
        email,
        token_hash,
    })
}

/// Auth::recordFailedLogin (Auth.php:115-145): true when the account is now locked.
pub async fn record_failed_login(
    pool: &MySqlPool,
    cfg: &Config,
    user_id: i64,
) -> Result<bool, sqlx::Error> {
    let threshold = cfg.limits.login_fail_threshold;
    let lock_secs = cfg.limits.lock_duration_seconds;

    let mut tx = pool.begin().await?;
    let row = sqlx::query("SELECT failed_login_count FROM users WHERE id = ? FOR UPDATE")
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(false);
    };
    let mut new_count = db::int(&row, "failed_login_count") + 1;
    let mut locked_until: Option<i64> = None;
    let mut is_locked = false;
    if new_count >= threshold {
        locked_until = Some(util::now() + lock_secs);
        is_locked = true;
        new_count = 0;
    }
    sqlx::query("UPDATE users SET failed_login_count = ?, locked_until = ? WHERE id = ?")
        .bind(new_count)
        .bind(locked_until)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(is_locked)
}

/// Auth::confirmPassword (Auth.php:158-174).
pub async fn confirm_password(
    pool: &MySqlPool,
    cfg: &Config,
    user_id: i64,
    given: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT password_hash, locked_until FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    let stored = row
        .as_ref()
        .and_then(|r| db::opt_string(r, "password_hash"))
        .filter(|h| !h.is_empty());
    let real = stored.is_some();
    let hash = stored.unwrap_or_else(|| DUMMY_HASH.to_string());
    let locked = row
        .as_ref()
        .is_some_and(|r| db::opt_int(r, "locked_until").is_some_and(|t| t > util::now()));
    let usable = !given.is_empty() && given.len() <= 1024 && !given.contains('\0');
    let good = usable && password_verify(given, &hash).await && real && !locked;
    if !good && row.is_some() && !locked && !given.is_empty() {
        record_failed_login(pool, cfg, user_id).await?;
    }
    Ok(good)
}

/// Auth::clearFailedLogins (Auth.php:254-261).
pub async fn clear_failed_logins(
    pool: &MySqlPool,
    user_id: i64,
    ip: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE users SET failed_login_count = 0, locked_until = NULL,
                              last_login_at = ?, last_login_ip = ?
              WHERE id = ?",
    )
    .bind(util::now())
    .bind(ip)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[tokio::test]
    async fn new_hashes_are_2y_cost_12_and_php_hashes_verify() {
        let h = password_hash("correct horse 1").await;
        assert!(h.starts_with("$2y$12$") && h.len() == 60, "{h}");
        assert!(password_verify("correct horse 1", &h).await);
        assert!(!password_verify("wrong", &h).await);
        assert!(!needs_rehash(&h));
        assert!(needs_rehash(
            "$2y$10$ayFmJjNLWeoP6V0OuGZ.aODZVRCTu08j07Y4smSZH.QN7R2WE1LCe"
        ));
    }

    #[tokio::test]
    async fn the_dummy_hash_has_todays_cost_and_matches_nothing() {
        assert!(DUMMY_HASH.starts_with(&format!("$2y${BCRYPT_COST:02}$")));
        assert!(!password_verify("", DUMMY_HASH).await);
        assert!(!password_verify("password", DUMMY_HASH).await);
    }

    #[tokio::test]
    async fn bcrypt_reads_72_bytes_like_php() {
        let long = "a".repeat(100);
        let h = password_hash(&long[..72]).await;
        assert!(password_verify(&long, &h).await);
    }

    #[test]
    fn tokens_come_from_x_auth_token_first() {
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("Bearer bbb"));
        assert_eq!(read_auth_token(&h), "bbb");
        h.insert("x-auth-token", HeaderValue::from_static(" aaa "));
        assert_eq!(read_auth_token(&h), "aaa");
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("bearer ccc"));
        assert_eq!(read_auth_token(&h), "ccc");
        h.insert("authorization", HeaderValue::from_static("Basic x"));
        assert_eq!(read_auth_token(&h), "");
        let mut h = HeaderMap::new();
        h.insert("x-auth-token", HeaderValue::from_static("0"));
        h.insert("authorization", HeaderValue::from_static("Bearer ddd"));
        assert_eq!(
            read_auth_token(&h),
            "0",
            "under Apache/FPM, PHP's getallheaders() fallback gives the raw '0'"
        );
    }

    #[tokio::test]
    async fn php_argon2_hashes_verify() {
        const I: &str = "$argon2i$v=19$m=65536,t=4,p=1$VjRzMTJLbjhGc2NVanNzeQ$i0IjKpRm7gl6q+XamUd5xdgSXaJzyDrM/w59PrjoErs";
        const ID: &str = "$argon2id$v=19$m=65536,t=4,p=1$eUlyNVpXLmdsVkowZWIzSQ$H0Tl8VHcoVkEJWDKAFjgw+lrjP0ZgLRGpgkYpyzh950";
        assert!(password_verify("admin pass phrase 1", I).await);
        assert!(password_verify("admin pass phrase 1", ID).await);
        assert!(!password_verify("admin pass phrase 2", ID).await);
        assert!(
            !password_verify("admin pass phrase 1", "$argon2id$v=19$m=65536,t=4,p=1$junk").await
        );
        assert!(!password_verify("x", "$argon2i$").await);
    }
}

//! Fixed-window rate limiter kept in the database (RateLimit.php).

use crate::{db, util};
use sha2::{Digest, Sha256};
use sqlx::mysql::MySqlPool;

/// Past 120 characters a bucket name is cut and ends in a hash of the whole.
pub fn key(bucket: &str) -> String {
    if bucket.len() <= 120 {
        return bucket.to_string();
    }
    let cut = &bucket.as_bytes()[..55];
    format!(
        "{}#{}",
        String::from_utf8_lossy(cut),
        hex::encode(Sha256::digest(bucket.as_bytes()))
    )
}

fn window_start(window: i64) -> i64 {
    util::now() / window * window
}

/// One hit in the current window; the count this hit made. The upsert and
/// LAST_INSERT_ID() must run on one connection.
pub async fn hit(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query(
        "INSERT INTO rate_limits (bucket, window_start, hits) VALUES (?, ?, LAST_INSERT_ID(1))
             ON DUPLICATE KEY UPDATE hits = LAST_INSERT_ID(hits + 1)",
    )
    .bind(key(bucket))
    .bind(window_start(window))
    .execute(&mut *conn)
    .await?;
    let row = sqlx::query("SELECT LAST_INSERT_ID()")
        .fetch_one(&mut *conn)
        .await?;
    Ok(db::int(&row, 0))
}

pub async fn count(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(
        "SELECT COALESCE(SUM(hits), 0) FROM rate_limits WHERE bucket = ? AND window_start >= ?",
    )
    .bind(key(bucket))
    .bind(window_start(window))
    .fetch_one(pool)
    .await?;
    Ok(db::int(&row, 0))
}

pub async fn reset(pool: &MySqlPool, bucket: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM rate_limits WHERE bucket = ?")
        .bind(key(bucket))
        .execute(pool)
        .await?;
    Ok(())
}

/// Count a hit; past `max` in the window, 429 (the bucket isn't named: it can hold an email or an address).
pub async fn enforce(
    pool: &MySqlPool,
    bucket: &str,
    max: i64,
    window: i64,
) -> Result<(), crate::http::response::ApiError> {
    if hit(pool, bucket, window).await? > max {
        let crate::http::response::ApiError::Reply(r) =
            crate::http::response::err(429, "rate_limited", "Too many requests, slow down")
        else {
            unreachable!()
        };
        return Err(crate::http::response::ApiError::Reply(
            r.header("retry-after", window.to_string()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::key;
    #[test]
    fn bucket_keys() {
        let short = "login:email:alice@example.com";
        assert_eq!(key(short), short);
        let long = format!("signup:email:{}@example.com", "a".repeat(160));
        let (k1, k2) = (key(&long), key(&format!("{long}x")));
        assert!(k1.len() <= 191);
        assert_ne!(k1, k2);
        assert_eq!(k1, key(&long));
        assert!(key(&format!("loginlink:email:{}", "b".repeat(191))).len() <= 191);
    }
}

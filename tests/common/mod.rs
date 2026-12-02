#![allow(dead_code)]
use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions};
use std::str::FromStr;

pub async fn test_pool() -> Option<MySqlPool> {
    let Ok(url) = std::env::var("SUBMARINE_TEST_DB_URL") else {
        eprintln!("SUBMARINE_TEST_DB_URL is not set: skipped (eval \"$(scripts/dev-db.sh)\")");
        return None;
    };
    let opts = submarine_sync_server::db::tune(
        MySqlConnectOptions::from_str(&url).expect("a mysql:// URL"),
    );
    let pool = MySqlPoolOptions::new()
        .max_connections(8)
        .after_connect(|c, _| {
            Box::pin(async move { submarine_sync_server::db::fix_sql_mode(c).await })
        })
        .connect_with(opts)
        .await
        .expect("the test database");
    submarine_sync_server::cli::migrate::apply_schema(&pool)
        .await
        .expect("schema");
    Some(pool)
}

pub fn uniq(prefix: &str) -> String {
    format!("{prefix}-{}", submarine_sync_server::util::random_token(6))
}

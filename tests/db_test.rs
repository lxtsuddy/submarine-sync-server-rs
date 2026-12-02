mod common;
use submarine_sync_server::db;

#[tokio::test]
async fn session_behaves_like_pdo() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let mode: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        !mode.contains("PIPES_AS_CONCAT") && !mode.contains("ANSI_QUOTES"),
        "{mode}"
    );
    let tz: String = sqlx::query_scalar("SELECT @@SESSION.time_zone")
        .fetch_one(&pool)
        .await
        .unwrap();
    let global: String = sqlx::query_scalar("SELECT @@GLOBAL.time_zone")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tz, global);
}

#[tokio::test]
async fn row_helpers_decode_every_integer_kind() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let row = sqlx::query(
        "SELECT CAST(7 AS UNSIGNED) AS u, COUNT(*) AS n, COALESCE(SUM(LENGTH('ab')), 0) AS s, \
         CAST(5 AS SIGNED) AS i, NULL AS z, 'x' AS t, CAST('2026-01-02 03:04:05' AS DATETIME) AS d",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(db::int(&row, "u"), 7);
    assert_eq!(db::int(&row, "n"), 1);
    assert_eq!(db::int(&row, "s"), 2);
    assert_eq!(db::int(&row, "i"), 5);
    assert_eq!(db::opt_int(&row, "z"), None);
    assert_eq!(db::string(&row, "t"), "x");
    assert_eq!(db::datetime(&row, "d"), "2026-01-02 03:04:05");
    let id_row = sqlx::query("SELECT id, failed_login_count FROM users LIMIT 1")
        .fetch_optional(&pool)
        .await
        .unwrap();
    if let Some(r) = id_row {
        assert!(db::int(&r, "id") > 0); // INT UNSIGNED
    }
}

#[tokio::test]
async fn upserts_report_changed_rows_like_pdo() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let email = format!("{}@example.com", common::uniq("rc"));
    let q = r#"INSERT INTO users (email, status) VALUES (?, "pending") ON DUPLICATE KEY UPDATE id = id"#;
    assert_eq!(
        sqlx::query(q)
            .bind(&email)
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    assert_eq!(
        sqlx::query(q)
            .bind(&email)
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected(),
        0
    );
}

#[tokio::test]
async fn schema_applies_twice() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let (_, changed, tables) = submarine_sync_server::cli::migrate::apply_schema(&pool)
        .await
        .unwrap();
    assert!(changed.is_empty());
    assert!(tables >= 15);
}

#[tokio::test]
async fn string_helper_renders_integers_and_booleans_like_pdo() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let row = sqlx::query("SELECT CAST(1 AS UNSIGNED) AS u")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db::string(&row, "u"), "1");
    let ip = common::uniq("bool");
    sqlx::query(
        r#"INSERT INTO auth_events (ip_address, event, success, created_at) VALUES (?, "t", 1, 1)"#,
    )
    .bind(&ip)
    .execute(&pool)
    .await
    .unwrap();
    let row = sqlx::query("SELECT success FROM auth_events WHERE ip_address = ?")
        .bind(&ip)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db::string(&row, "success"), "1");
    assert_eq!(db::int(&row, "success"), 1);
}

#[tokio::test]
async fn bad_credentials_count_as_unavailable() {
    use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions};
    use std::str::FromStr;
    let Ok(url) = std::env::var("SUBMARINE_TEST_DB_URL") else {
        return;
    };
    let opts = db::tune(
        MySqlConnectOptions::from_str(&url)
            .unwrap()
            .password("definitely-wrong"),
    );
    let err = MySqlPoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap_err();
    assert!(db::is_unavailable(&err), "{err:?}");
}

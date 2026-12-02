mod common;
use submarine_sync_server::{auth, config};

#[tokio::test]
async fn five_failures_lock_and_reset_the_count() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    let cfg = config::typed(&config::load_value(&env, None).unwrap());
    let email = format!("{}@example.com", common::uniq("lock"));
    let id = sqlx::query(r#"INSERT INTO users (email, status) VALUES (?, "active")"#)
        .bind(&email)
        .execute(&pool)
        .await
        .unwrap()
        .last_insert_id() as i64;
    for _ in 0..4 {
        assert!(!auth::record_failed_login(&pool, &cfg, id).await.unwrap());
    }
    assert!(auth::record_failed_login(&pool, &cfg, id).await.unwrap());
    let n: u32 = sqlx::query_scalar("SELECT failed_login_count FROM users WHERE id = ?")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

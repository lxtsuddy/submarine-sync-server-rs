mod common;
use submarine_sync_server::{audit, rate_limit};

#[tokio::test]
async fn hits_count_up_and_count_reads() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let b = common::uniq("rl");
    assert_eq!(rate_limit::hit(&pool, &b, 60).await.unwrap(), 1);
    assert_eq!(rate_limit::hit(&pool, &b, 60).await.unwrap(), 2);
    assert_eq!(rate_limit::count(&pool, &b, 60).await.unwrap(), 2);
    rate_limit::reset(&pool, &b).await.unwrap();
    assert_eq!(rate_limit::count(&pool, &b, 60).await.unwrap(), 0);
}

#[tokio::test]
async fn parallel_hits_each_see_their_own_count() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let b = common::uniq("rlp");
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (p, b) = (pool.clone(), b.clone());
        set.spawn(async move { rate_limit::hit(&p, &b, 3600).await.unwrap() });
    }
    let mut got: Vec<i64> = set.join_all().await;
    got.sort();
    assert_eq!(got, (1..=20).collect::<Vec<_>>());
}

#[tokio::test]
async fn anonymous_failures_are_capped_per_hour_on_the_web_only() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let ip = format!("198.51.100.{}", rand_octet());
    sqlx::query("DELETE FROM rate_limits WHERE bucket = ?")
        .bind(format!("audit:anon:{ip}"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM auth_events WHERE ip_address = ?")
        .bind(&ip)
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..65 {
        audit::log(
            &pool,
            audit::Mode::Web,
            None,
            None,
            &ip,
            "invalid_token",
            false,
            Some("unknown"),
        )
        .await
        .unwrap();
    }
    audit::log(&pool, audit::Mode::Cli, None, None, &ip, "x", false, None)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_events WHERE ip_address = ?")
        .bind(&ip)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 61);
}

fn rand_octet() -> u8 {
    rand::random_range(1..=254)
}

mod common;
use submarine_sync_server::{account, admin::Admin, audit, config};

#[tokio::test]
async fn totals_count_accounts_profiles_shares_and_bytes() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    let cfg = config::typed(&config::load_value(&env, None).unwrap());
    let admin = Admin::new(&pool, &cfg, audit::Mode::Cli, "cli");
    let before = admin.totals().await.unwrap();

    let mut ids = Vec::new();
    for status in ["active", "pending", "banned"] {
        let email = format!("{}@stage.test", common::uniq("totals"));
        let r = sqlx::query("INSERT INTO users (email, status) VALUES (?, ?)")
            .bind(&email)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        ids.push(r.last_insert_id() as i64);
    }
    // Two profiles of the active account: three records, two with a blob (10 + 4 hex digits).
    for (profile, uuid, blob) in [
        ("p1", "u1", Some("aaaaaaaaaa")),
        ("p1", "u2", None),
        ("p2", "u3", Some("bbbb")),
    ] {
        sqlx::query(
            "INSERT INTO sync_records (user_id, profile, uuid, entity_type, updated_at, deleted, `blob`)
             VALUES (?, ?, ?, 'servers', '000000000000001:00000:a', ?, ?)",
        )
        .bind(ids[0])
        .bind(profile)
        .bind(uuid)
        .bind(i64::from(blob.is_none()))
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }
    // One share with two records (4 + 2 hex digits).
    let share = common::uniq("share");
    sqlx::query("INSERT INTO shared_profiles (share_id, owner_user_id, name, created_at) VALUES (?, ?, 'S', 0)")
        .bind(&share)
        .bind(ids[0])
        .execute(&pool)
        .await
        .unwrap();
    for (uuid, blob) in [("s1", "cccc"), ("s2", "dd")] {
        sqlx::query(
            "INSERT INTO shared_records (share_id, uuid, entity_type, updated_at, `blob`)
             VALUES (?, ?, 'servers', '000000000000001:00000:a', ?)",
        )
        .bind(&share)
        .bind(uuid)
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }

    let after = admin.totals().await.unwrap();
    assert_eq!(after.active - before.active, 1);
    assert_eq!(after.pending - before.pending, 1);
    assert_eq!(after.banned - before.banned, 1);
    assert_eq!(after.profiles - before.profiles, 2);
    assert_eq!(after.shares - before.shares, 1);
    assert_eq!(after.records - before.records, 5);
    // 20 more hex digits: 10 more bytes, whatever the old total was (intdiv by 2).
    assert_eq!(after.bytes - before.bytes, 10);

    for q in [
        "DELETE FROM shared_records WHERE share_id = ?",
        "DELETE FROM shared_profiles WHERE share_id = ?",
    ] {
        sqlx::query(q).bind(&share).execute(&pool).await.unwrap();
    }
    for id in ids {
        account::delete(&pool, id).await.unwrap();
    }
}

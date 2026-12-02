//! `migrate [--wait=N]`: bin/migrate.php. Make or bring up to date the database tables.

use crate::{config, db};
use regex::Regex;
use sqlx::MySqlPool;
use std::time::{Duration, Instant};

pub async fn run(args: &[String]) -> i32 {
    let wait_re = Regex::new("^--wait=([0-9]+)$").unwrap();
    let mut wait: u64 = 0;
    for arg in args {
        if let Some(m) = wait_re.captures(arg) {
            wait = m[1].parse().unwrap_or(u64::MAX);
        } else {
            eprintln!("Unknown option: {arg}");
            return 2;
        }
    }

    let config = match config::load(&config::env_snapshot()) {
        Ok(c) => c,
        Err(problems) => {
            eprintln!(
                "The settings need attention:\n  - {}",
                problems.join("\n  - ")
            );
            return 1;
        }
    };

    let deadline = Instant::now() + Duration::from_secs(wait.min(86_400 * 365));
    let pool = loop {
        match db::cli_pool(&config).await {
            Ok(p) => break p,
            Err(e) => {
                if Instant::now() >= deadline {
                    eprintln!("Could not connect to the database: {e}");
                    return 1;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    };

    match apply_schema(&pool).await {
        Ok((done, changed, tables)) => {
            let updated = if changed.is_empty() {
                String::new()
            } else {
                format!("; updated: {}", changed.join(", "))
            };
            println!("Database ready: {done} statements run, {tables} tables{updated}.");
            0
        }
        Err(e) => {
            eprintln!("migrate: {e}");
            1
        }
    }
}

/// Runs schema.sql and the upgrade steps for tables an older version made.
/// Returns (statements run, columns/tables changed, table count).
pub async fn apply_schema(pool: &MySqlPool) -> Result<(usize, Vec<String>, usize), sqlx::Error> {
    let sql = include_str!("../../schema.sql");
    let sql = Regex::new(r"(?m)^\s*--.*$").unwrap().replace_all(sql, "");
    let mut done = 0usize;
    for stmt in Regex::new(r";\s*(?:\r?\n|$)").unwrap().split(&sql) {
        let stmt = stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.to_string()))
            .execute(pool)
            .await?;
        done += 1;
    }

    // Changes to tables an older version made. Each step looks first, so running
    // it again does nothing.
    let name: String = sqlx::query_scalar("SELECT DATABASE()")
        .fetch_one(pool)
        .await?;
    let mut changed: Vec<String> = Vec::new();

    // 1. Invitation codes are a kind of their own.
    let col_type = column(pool, &name, "verify_tokens", "purpose")
        .await?
        .map(|c| c.0)
        .unwrap_or_default();
    if !col_type.contains("'invite'") {
        sqlx::raw_sql("ALTER TABLE verify_tokens MODIFY purpose ENUM('verify','invite','claim','reset','login') NOT NULL")
            .execute(pool)
            .await?;
        changed.push("verify_tokens.purpose".to_string());
    }

    // 2. Ids and stamps compare byte by byte ("Work" and "work" are two profiles,
    //    and updated_at sorts the way PHP's strcmp does).
    for t in [
        "sync_records",
        "sync_revs",
        "user_keys",
        "profile_members",
        "shared_records",
        "shared_revs",
        "deleted_shares",
    ] {
        let collation: Option<String> =
            sqlx::query_scalar("SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?")
                .bind(&name)
                .bind(t)
                .fetch_optional(pool)
                .await?
                .flatten();
        if collation.unwrap_or_default() != "ascii_bin" {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE `{t}` CONVERT TO CHARACTER SET ascii COLLATE ascii_bin"
            )))
            .execute(pool)
            .await?;
            changed.push(t.to_string());
        }
    }
    let coll = column(pool, &name, "sync_profiles", "profile")
        .await?
        .and_then(|c| c.1)
        .unwrap_or_default();
    if coll != "ascii_bin" {
        sqlx::raw_sql("ALTER TABLE sync_profiles MODIFY profile VARCHAR(32) CHARACTER SET ascii COLLATE ascii_bin NOT NULL")
            .execute(pool)
            .await?;
        changed.push("sync_profiles.profile".to_string());
    }
    let coll = column(pool, &name, "shared_profiles", "share_id")
        .await?
        .and_then(|c| c.1)
        .unwrap_or_default();
    if coll != "ascii_bin" {
        sqlx::raw_sql("ALTER TABLE shared_profiles MODIFY share_id VARCHAR(64) CHARACTER SET ascii COLLATE ascii_bin NOT NULL")
            .execute(pool)
            .await?;
        changed.push("shared_profiles.share_id".to_string());
    }

    // 3. Account deletion finds the records a user wrote last into others' shares
    //    (and its update of them must use this index: src/account.rs).
    let idx = sqlx::query(
        "SELECT COUNT(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND INDEX_NAME = ?",
    )
    .bind(&name)
    .bind("shared_records")
    .bind("idx_writer")
    .fetch_one(pool)
    .await?;
    if db::int(&idx, 0) == 0 {
        sqlx::raw_sql("ALTER TABLE shared_records ADD INDEX idx_writer (last_writer)")
            .execute(pool)
            .await?;
        changed.push("shared_records.idx_writer".to_string());
    }

    let tables = sqlx::query("SHOW TABLES").fetch_all(pool).await?.len();
    Ok((done, changed, tables))
}

/// (COLUMN_TYPE, COLLATION_NAME) of a column, or None when there is no such column.
async fn column(
    pool: &MySqlPool,
    schema: &str,
    table: &str,
    col: &str,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT COLUMN_TYPE, COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND COLUMN_NAME = ?",
    )
    .bind(schema)
    .bind(table)
    .bind(col)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| (db::string(&r, 0), db::opt_string(&r, 1))))
}

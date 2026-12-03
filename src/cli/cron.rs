//! `cron [--loop]`: bin/cron.php. Clean-up: expired sign-ins and codes, pending accounts that never
//! finished signing up, old rate-limit counters, event log rows and admin sessions.

use crate::{config, db, util};
use sqlx::MySqlPool;

pub async fn run(args: &[String]) -> i32 {
    let looping = args.iter().any(|a| a == "--loop");
    if !looping {
        return pass().await;
    }
    // In a container this is PID 1, which nothing ends on SIGTERM by default. SIGTERM and
    // SIGINT are both taken here before the first pass, and both end the loop between passes;
    // one that arrives during a pass ends it after. Each stream buffers its signal until the
    // select reads it.
    use tokio::signal::unix::{SignalKind, signal};
    let (mut term, mut int) = match (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) {
        (Ok(t), Ok(i)) => (t, i),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("[cron] {e}");
            return 1;
        }
    };
    loop {
        pass().await;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
            _ = term.recv() => return 0,
            _ = int.recv() => return 0,
        }
    }
}

async fn pass() -> i32 {
    let config = match config::load(&config::env_snapshot()) {
        Ok(c) => c,
        Err(problems) => {
            eprintln!(
                "[cron] The settings need attention:\n  - {}",
                problems.join("\n  - ")
            );
            return 1;
        }
    };
    let pool = match db::cli_pool(&config).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[cron] {e}");
            return 1;
        }
    };
    let code = locked_pass(&pool, &config).await;
    pool.close().await;
    code
}

async fn locked_pass(pool: &MySqlPool, config: &config::Config) -> i32 {
    // One pass at a time, also across containers or hosts.
    match sqlx::query("SELECT GET_LOCK('submarine_cron', 0)")
        .fetch_one(pool)
        .await
    {
        Ok(row) if db::int(&row, 0) == 1 => {}
        Ok(_) => {
            println!("[cron] another pass is running; skipped");
            return 0;
        }
        Err(e) => {
            eprintln!("[cron] {e}");
            return 1;
        }
    }
    let result = clean_up(pool, config).await;
    let _ = sqlx::query("SELECT RELEASE_LOCK('submarine_cron')")
        .execute(pool)
        .await;
    match result {
        Ok(report) => {
            println!(
                "[cron {} UTC] {}",
                chrono::Utc::now().format("%Y-%m-%d %H:%M"),
                report.join(", ")
            );
            0
        }
        Err(e) => {
            eprintln!("[cron] {e}");
            1
        }
    }
}

async fn run_one(
    pool: &MySqlPool,
    report: &mut Vec<String>,
    label: &str,
    sql: &'static str,
    args: &[i64],
) -> Result<(), sqlx::Error> {
    let mut st = sqlx::query(sql);
    for a in args {
        st = st.bind(*a);
    }
    let n = st.execute(pool).await?.rows_affected();
    report.push(format!("{label}: {n}"));
    Ok(())
}

async fn clean_up(pool: &MySqlPool, config: &config::Config) -> Result<Vec<String>, sqlx::Error> {
    let now = util::now();
    let l = &config.limits;
    let mut report: Vec<String> = Vec::new();
    run_one(
        pool,
        &mut report,
        "expired sign-ins",
        "DELETE FROM auth_tokens WHERE expires_at < ?",
        &[now],
    )
    .await?;
    run_one(
        pool,
        &mut report,
        "expired codes",
        "DELETE FROM verify_tokens WHERE expires_at < ?",
        &[now],
    )
    .await?;
    run_one(
        pool,
        &mut report,
        "used codes over a week old",
        "DELETE FROM verify_tokens WHERE used_at IS NOT NULL AND used_at < ?",
        &[now - 7 * 86400],
    )
    .await?;
    // An account that never chose a password (sign-up or invitation not
    // finished). Its codes go with it (ON DELETE CASCADE).
    run_one(
        pool,
        &mut report,
        "unfinished accounts",
        "DELETE FROM users WHERE status = \"pending\" AND password_hash IS NULL AND created_at < FROM_UNIXTIME(?)",
        &[now - l.pending_user_max_age],
    )
    .await?;
    run_one(
        pool,
        &mut report,
        "old rate-limit counters",
        "DELETE FROM rate_limits WHERE window_start < ?",
        &[now - l.rate_limit_retain_seconds],
    )
    .await?;
    run_one(
        pool,
        &mut report,
        "old event log rows",
        "DELETE FROM auth_events WHERE created_at < ?",
        &[now - l.audit_retain_seconds],
    )
    .await?;
    // Failures that belong to no account (unknown tokens, codes, emails):
    // anyone can make those, so they are kept a shorter time.
    // In batches of 5000, each its own statement, so a large backlog
    // never holds its locks for long.
    let mut gone: u64 = 0;
    for _ in 0..200 {
        let n = sqlx::query("DELETE FROM auth_events WHERE user_id IS NULL AND success = 0 AND created_at < ? LIMIT 5000")
            .bind(now - l.audit_anon_retain_seconds)
            .execute(pool)
            .await?
            .rows_affected();
        gone += n;
        if n < 5000 {
            break;
        }
    }
    report.push(format!("old failures of no account: {gone}"));
    run_one(
        pool,
        &mut report,
        "old admin sessions",
        "DELETE FROM admin_sessions WHERE seen_at < ?",
        &[now - 86400],
    )
    .await?;
    // Rows that outlived their share: a deleted share's id can never be
    // used again, so a record, counter or membership that still names one
    // (a push or an invitation that crossed the deletion) is of no use to
    // anyone. The join starts from deleted_shares and finds the rows by
    // their primary key, so this doesn't read the record tables through.
    let mut left: u64 = 0;
    for t in ["shared_records", "shared_revs", "profile_members"] {
        let sql = format!("DELETE t FROM `{t}` t JOIN deleted_shares d ON d.share_id = t.share_id");
        left += sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await?
            .rows_affected();
    }
    report.push(format!("rows of deleted shares: {left}"));
    Ok(report)
}

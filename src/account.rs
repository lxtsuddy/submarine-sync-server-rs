//! What is done to an account as a whole (Account.php): the app's own account
//! deletion, the admin panel and the command line all use `delete`, so a table
//! added later is added here once.

use crate::{db, util};
use sqlx::mysql::{MySqlConnection, MySqlPool};

/// Deletes a user and everything held for them: the sync partitions and their
/// revision counters, the sharing key, the sign-ins and the event log rows
/// (their own, and the ones that name only their address).
///
/// Shares the user owns go for every member (nobody is left to manage them),
/// and their ids can't be taken again. Their memberships in other people's
/// shares go. What they wrote into other people's shares stays, with no writer
/// named: those records belong to the share.
///
/// One transaction: either everything of the user is gone or nothing is.
pub async fn delete(pool: &MySqlPool, uid: i64) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    match delete_in(&mut tx, uid).await {
        Ok(()) => tx.commit().await,
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn delete_in(tx: &mut MySqlConnection, uid: i64) -> Result<(), sqlx::Error> {
    // Locks in the order the other paths take them: the account's row (sync,
    // shares/create), its profiles' revision counters (sync), the counters of
    // the shares it owns (shares/sync, shares/delete), and only then the share
    // rows. Taken the other way round, a sync running at the same moment could
    // deadlock with this.
    let email: Option<String> = sqlx::query("SELECT email FROM users WHERE id = ? FOR UPDATE")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await?
        .and_then(|r| db::opt_string(&r, 0));
    sqlx::query("SELECT rev FROM sync_revs WHERE user_id = ? FOR UPDATE")
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    let owned_ids: Vec<String> =
        sqlx::query("SELECT share_id FROM shared_profiles WHERE owner_user_id = ?")
            .bind(uid)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(|r| db::string(r, 0))
            .collect();
    // The counters of every share this touches: the ones it owns, and the ones
    // whose records name it as their last writer (cleared below; idx_writer
    // finds them). Locked in one sorted order, as a share's sync locks its
    // counter before its records.
    let writers: Vec<String> =
        sqlx::query("SELECT DISTINCT share_id FROM shared_records WHERE last_writer = ?")
            .bind(uid)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(|r| db::string(r, 0))
            .collect();
    let mut touched: Vec<String> = Vec::new();
    for sid in owned_ids.iter().chain(writers.iter()) {
        if !touched.contains(sid) {
            touched.push(sid.clone());
        }
    }
    touched.sort();
    for sid in &touched {
        sqlx::query("SELECT rev FROM shared_revs WHERE share_id = ? FOR UPDATE")
            .bind(sid)
            .execute(&mut *tx)
            .await?;
    }
    for sid in &owned_ids {
        for sql in [
            "DELETE FROM `shared_records` WHERE share_id = ?",
            "DELETE FROM `shared_revs` WHERE share_id = ?",
            "DELETE FROM `profile_members` WHERE share_id = ?",
            "DELETE FROM `shared_profiles` WHERE share_id = ?",
        ] {
            sqlx::query(sql).bind(sid).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT IGNORE INTO deleted_shares (share_id, deleted_at) VALUES (?, ?)")
            .bind(sid)
            .bind(util::now())
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM profile_members WHERE member_user_id = ?")
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    // The id could be given to someone else after a database restart.
    sqlx::query("UPDATE shared_records FORCE INDEX (idx_writer) SET last_writer = NULL WHERE last_writer = ?")
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    for sql in [
        "DELETE FROM `sync_records` WHERE user_id = ?",
        "DELETE FROM `sync_revs` WHERE user_id = ?",
        "DELETE FROM `sync_profiles` WHERE user_id = ?",
        "DELETE FROM `user_keys` WHERE user_id = ?",
        "DELETE FROM `auth_tokens` WHERE user_id = ?",
        "DELETE FROM `auth_events` WHERE user_id = ?",
    ] {
        sqlx::query(sql).bind(uid).execute(&mut *tx).await?;
    }
    // Log rows that name the address but no account: a mail to it that failed
    // or was held back, a sign-in tried before the account was there. Found by
    // a plain read and deleted by their key: a delete by the address would lock
    // a gap in that index for other addresses' rows too.
    if let Some(email) = email {
        let ids: Vec<i64> =
            sqlx::query("SELECT id FROM auth_events WHERE email = ? AND user_id IS NULL")
                .bind(&email)
                .fetch_all(&mut *tx)
                .await?
                .iter()
                .map(|r| db::int(r, 0))
                .collect();
        for id in ids {
            sqlx::query("DELETE FROM auth_events WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    // verify_tokens go with the user row (ON DELETE CASCADE).
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

//! Sharing routes: /keys/* and /shares/* (src/sharing.php).
//!
//! The server never sees a profile's key or contents:
//!   - public_key is public by definition.
//!   - wrapped_privkey is the account's X25519 private key, encrypted with a
//!     key made from the user's separate sharing passphrase, which never
//!     reaches the server.
//!   - a profile's data key reaches the server only sealed to a member's
//!     public key (sealed_dek).

use crate::http::pipeline::Ctx;
use crate::http::response::{ApiResult, Reply, err};
use crate::{auth, db, mailer, php, rate_limit, util};
use regex::Regex;
use serde_json::json;
use sqlx::mysql::{MySqlConnection, MySqlPool};
use std::sync::LazyLock;

static PUBLIC_KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());
static WRAPPED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]+$").unwrap());
static SALT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{2,64}$").unwrap());

/// A deleted share's id is kept (deleted_shares) so that nobody can register it
/// again. Without this, a former member who knows the id could re-create it as
/// its owner and invite the old members' devices into a share sealed to a key
/// they hold.
// Task 17 (/shares/*) uses this.
#[allow(dead_code)]
pub(crate) async fn share_deleted(pool: &MySqlPool, share_id: &str) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM deleted_shares WHERE share_id = ?").bind(share_id).fetch_optional(pool).await?;
    Ok(row.is_some())
}

/// My membership row for a share: role, status, sealed_dek.
// Task 17 (/shares/*) reads these fields.
#[allow(dead_code)]
pub(crate) struct Membership {
    pub role: String,
    pub status: String,
    pub sealed_dek: String,
}

const SHARE_ROLE_SQL: &str = "SELECT m.role, m.status, m.sealed_dek
           FROM profile_members m
           JOIN shared_profiles s ON s.share_id = m.share_id
          WHERE m.share_id = ? AND m.member_user_id = ?";

fn membership(row: Option<sqlx::mysql::MySqlRow>) -> Option<Membership> {
    row.map(|r| Membership { role: db::string(&r, "role"), status: db::string(&r, "status"), sealed_dek: db::string(&r, "sealed_dek") })
}

/// My membership row for a share, or none. Only for a share that still exists:
/// a membership row that outlived its share (an invitation that crossed the
/// share's deletion) opens nothing, and the cron job removes it.
// Task 17 (/shares/*) uses this.
#[allow(dead_code)]
pub(crate) async fn share_role(pool: &MySqlPool, share_id: &str, uid: i64) -> Result<Option<Membership>, sqlx::Error> {
    Ok(membership(sqlx::query(SHARE_ROLE_SQL).bind(share_id).bind(uid).fetch_optional(pool).await?))
}

/// The same, on a transaction's connection (used inside the /shares/sync transaction).
// Task 17 (/shares/*) uses this.
#[allow(dead_code)]
pub(crate) async fn share_role_conn(conn: &mut MySqlConnection, share_id: &str, uid: i64) -> Result<Option<Membership>, sqlx::Error> {
    Ok(membership(sqlx::query(SHARE_ROLE_SQL).bind(share_id).bind(uid).fetch_optional(&mut *conn).await?))
}

pub async fn handle(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    let (u_max, u_window) = ctx.cfg().limits.rate_user_global;
    rate_limit::enforce(ctx.pool(), &format!("user:{}:global", c.user_id), u_max, u_window).await?;

    let post = ctx.method == axum::http::Method::POST;
    let get = ctx.method == axum::http::Method::GET;
    let path = ctx.path.clone();

    // ------------------------------------------------------------------
    // POST /keys/publish  — publish (or restore-on-new-device) my identity key.
    // ------------------------------------------------------------------
    if post && path == "/keys/publish" {
        let body = ctx.read_json(256 * 1024).await?;
        let public = php::str_of(&body, "public_key");
        let wpk = php::str_of(&body, "wrapped_privkey");
        let salt = php::str_of(&body, "enc_salt");
        // NB: PCRE caps {n,m} at 65535, so bound wrapped_privkey's length with
        // strlen, not a huge quantifier (which would fail to COMPILE → always 400).
        if !PUBLIC_KEY_RE.is_match(&public)
            || !WRAPPED_RE.is_match(&wpk)
            || wpk.len() < 2
            || wpk.len() > 100000
            || !SALT_RE.is_match(&salt)
        {
            return Err(err(400, "invalid_input", "public_key (32-byte hex), wrapped_privkey (hex), enc_salt (hex) required"));
        }
        // Idempotent upsert, gated by account auth. Changing the public key is
        // allowed (e.g. the user reset a forgotten encryption passphrase and had to
        // regenerate), but it's a real event: a new key can't open grants sealed to
        // the OLD key, so the rotation flow (S4) is responsible for re-sealing every
        // grant to the new key. We record a distinct audit event when the public key
        // actually changes so there's a trail of any identity rotation.
        let had = sqlx::query("SELECT public_key, wrapped_privkey, enc_salt FROM user_keys WHERE user_id = ?")
            .bind(c.user_id)
            .fetch_optional(ctx.pool())
            .await?;
        let prev = had.as_ref().map(|r| db::string(r, "public_key"));
        let rotated = prev.as_ref().is_some_and(|p| *p != public);
        let given = php::str_of(&body, "current_password");

        // A password check here is the account's password, so it has the same
        // cap as signing in from one account: 5 tries an hour, counted before the
        // check (parallel tries can't slip past the lockout).
        macro_rules! check_password {
            () => {{
                rate_limit::enforce(ctx.pool(), &format!("keys-password:user:{}", c.user_id), 5, 3600).await?;
                if !auth::confirm_password(ctx.pool(), ctx.cfg(), c.user_id, &given).await? {
                    ctx.audit(
                        Some(c.user_id),
                        Some(&c.email),
                        "keys_replace_denied",
                        false,
                        Some(if given.is_empty() { "no_password" } else { "bad_password" }),
                    )
                    .await?;
                    return Err(err(403, "reauth_required", "Setting your sharing key needs your account password (current_password)."));
                }
            }};
        }

        if let Some(had) = &had {
            if db::string(had, "public_key") == public && db::string(had, "wrapped_privkey") == wpk && db::string(had, "enc_salt") == salt {
                // The same key again (a retry): nothing changes, nothing is asked.
                return Ok(Reply::ok(json!({"ok": true, "created": false, "rotated": false})));
            }
            // Replacing a key that is already published (a new key, or the same
            // one wrapped differently) takes the account password, not only a
            // token: whoever holds a stolen token must not be able to swap the key
            // that everything shared with this account is sealed to. A wrong
            // password counts as a failed login (Auth::confirmPassword).
            check_password!();
        } else if !given.is_empty() || ctx.cfg().security.keys_need_password {
            // The first key: checked when the app sends the password (or when the
            // server requires it). Released apps send only the token here; see
            // README, Security, for what that leaves open and how to close it.
            check_password!();
        }
        if had.is_none() {
            // A plain insert: two first publishes at once can't both win, and the
            // second can't overwrite the first without the password.
            let ins = sqlx::query("INSERT INTO user_keys (user_id, public_key, wrapped_privkey, enc_salt, updated_at) VALUES (?, ?, ?, ?, ?)")
                .bind(c.user_id)
                .bind(&public)
                .bind(&wpk)
                .bind(&salt)
                .bind(util::now())
                .execute(ctx.pool())
                .await;
            if let Err(e) = ins {
                if db::sqlstate(&e).as_deref() != Some("23000") {
                    return Err(e.into());
                }
                return Err(err(409, "key_exists", "A sharing key was set up at the same moment. Try again."));
            }
            ctx.audit(Some(c.user_id), Some(&c.email), "keys_publish", true, Some(if !given.is_empty() { "new password_checked" } else { "new" })).await?;
            // Whoever owns the mailbox hears about it, when mail is on: a key set
            // up with a stolen token doesn't go unnoticed.
            let answer = json!({"ok": true, "created": true, "rotated": false});
            if mailer::enabled(ctx.cfg()) {
                let (state, email, ip) = (ctx.state.clone(), c.email.clone(), ctx.ip.clone());
                return Ok(Reply::ok(answer).header("connection", "close").then(async move {
                    mailer::send_key_notice(&state.pool, &state.config, &email, &ip).await;
                }));
            }
            return Ok(Reply::ok(answer));
        }
        sqlx::query("UPDATE user_keys SET public_key = ?, wrapped_privkey = ?, enc_salt = ?, updated_at = ? WHERE user_id = ?")
            .bind(&public)
            .bind(&wpk)
            .bind(&salt)
            .bind(util::now())
            .bind(c.user_id)
            .execute(ctx.pool())
            .await?;
        ctx.audit(Some(c.user_id), Some(&c.email), if rotated { "keys_rotate" } else { "keys_publish" }, true, Some("update")).await?;
        return Ok(Reply::ok(json!({"ok": true, "created": false, "rotated": rotated})));
    }

    // ------------------------------------------------------------------
    // GET /keys/me  — fetch my own key material to restore on a new device.
    // ------------------------------------------------------------------
    if get && path == "/keys/me" {
        let row = sqlx::query("SELECT public_key, wrapped_privkey, enc_salt FROM user_keys WHERE user_id = ?")
            .bind(c.user_id)
            .fetch_optional(ctx.pool())
            .await?;
        let Some(row) = row else {
            return Ok(Reply::ok(json!({"exists": false})));
        };
        return Ok(Reply::ok(json!({
            "exists": true,
            "public_key": db::string(&row, "public_key"),
            "wrapped_privkey": db::string(&row, "wrapped_privkey"),
            "enc_salt": db::string(&row, "enc_salt"),
        })));
    }

    // ------------------------------------------------------------------
    // POST /keys/lookup  — resolve an email to its public key, to share with it.
    // POST (not GET) so the email isn't logged in the query string.
    // ------------------------------------------------------------------
    if post && path == "/keys/lookup" {
        let body = ctx.read_json(4096).await?;
        let email = php::trim(&php::str_of(&body, "email")).to_ascii_lowercase();
        if !util::valid_email(&email) {
            return Err(err(400, "invalid_input", "valid email required"));
        }
        // Join users→user_keys. A uniform 404 for "no such user" and "user hasn't
        // published a key" so this endpoint can't enumerate registered emails.
        let row = sqlx::query(
            r#"SELECT u.id AS uid, u.email AS email, k.public_key AS public_key
           FROM users u
           JOIN user_keys k ON k.user_id = u.id
          WHERE u.email = ? AND u.status = "active""#,
        )
        .bind(&email)
        .fetch_optional(ctx.pool())
        .await?;
        // An answer still says whether an address has a key here, so one account
        // gets 60 an hour. Looking up someone it already shares a profile with is
        // free: replacing a share's key after a member leaves looks up every
        // member left, and that must not run out halfway.
        let mut co_member = false;
        if let Some(row) = &row {
            let co = sqlx::query(
                "SELECT 1 FROM profile_members a
               JOIN profile_members b ON b.share_id = a.share_id
              WHERE a.member_user_id = ? AND b.member_user_id = ?
              LIMIT 1",
            )
            .bind(c.user_id)
            .bind(db::int(row, "uid"))
            .fetch_optional(ctx.pool())
            .await?;
            co_member = co.is_some();
        }
        if !co_member {
            rate_limit::enforce(ctx.pool(), &format!("user:{}:lookup", c.user_id), 60, 3600).await?;
        }
        let Some(row) = row else {
            return Err(err(404, "not_found", "No shareable account for that email"));
        };
        return Ok(Reply::ok(json!({
            "user_id": db::int(&row, "uid"),
            "email": db::string(&row, "email"),
            "public_key": db::string(&row, "public_key"),
        })));
    }

    // Fall through — anything under /keys/* or /shares/* we don't handle.
    Err(err(404, "not_found", "Unknown sharing endpoint"))
}

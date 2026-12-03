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
use crate::http::response::{ApiError, ApiResult, Reply, err, err_with_header};
use crate::sync_delta::{self, Part, Rec};
use crate::{auth, db, mailer, php, rate_limit, util};
use regex::Regex;
use serde_json::{Map, Value, json};
use sqlx::mysql::{MySqlConnection, MySqlPool};
use std::sync::LazyLock;
use std::time::Duration;

static PUBLIC_KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());
static WRAPPED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]+$").unwrap());
static SALT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{2,64}$").unwrap());
static SHARE_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{16,64}$").unwrap());
static NAME_STRIP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{Cc}\x{061C}\x{200E}\x{200F}\x{202A}-\x{202E}\x{2066}-\x{2069}]").unwrap()
});

/// A deleted share's id is kept (deleted_shares) so that nobody can register it
/// again. Without this, a former member who knows the id could re-create it as
/// its owner and invite the old members' devices into a share sealed to a key
/// they hold.
pub(crate) async fn share_deleted(pool: &MySqlPool, share_id: &str) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM deleted_shares WHERE share_id = ?")
        .bind(share_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

/// The same, on a transaction's connection (used inside the /shares/create transaction).
pub(crate) async fn share_deleted_conn(
    conn: &mut MySqlConnection,
    share_id: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM deleted_shares WHERE share_id = ?")
        .bind(share_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.is_some())
}

/// My membership row for a share: role, status, sealed_dek.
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
    row.map(|r| Membership {
        role: db::string(&r, "role"),
        status: db::string(&r, "status"),
        sealed_dek: db::string(&r, "sealed_dek"),
    })
}

/// My membership row for a share, or none. Only for a share that still exists:
/// a membership row that outlived its share (an invitation that crossed the
/// share's deletion) opens nothing, and the cron job removes it.
pub(crate) async fn share_role(
    pool: &MySqlPool,
    share_id: &str,
    uid: i64,
) -> Result<Option<Membership>, sqlx::Error> {
    Ok(membership(
        sqlx::query(SHARE_ROLE_SQL)
            .bind(share_id)
            .bind(uid)
            .fetch_optional(pool)
            .await?,
    ))
}

/// The same, on a transaction's connection (used inside the /shares/sync transaction).
pub(crate) async fn share_role_conn(
    conn: &mut MySqlConnection,
    share_id: &str,
    uid: i64,
) -> Result<Option<Membership>, sqlx::Error> {
    Ok(membership(
        sqlx::query(SHARE_ROLE_SQL)
            .bind(share_id)
            .bind(uid)
            .fetch_optional(&mut *conn)
            .await?,
    ))
}

pub async fn handle(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    let (u_max, u_window) = ctx.cfg().limits.rate_user_global;
    rate_limit::enforce(
        ctx.pool(),
        &format!("user:{}:global", c.user_id),
        u_max,
        u_window,
    )
    .await?;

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
            return Err(err(
                400,
                "invalid_input",
                "public_key (32-byte hex), wrapped_privkey (hex), enc_salt (hex) required",
            ));
        }
        // Idempotent upsert, gated by account auth. Changing the public key is
        // allowed (e.g. the user reset a forgotten encryption passphrase and had to
        // regenerate), but it's a real event: a new key can't open grants sealed to
        // the OLD key, so the rotation flow (S4) is responsible for re-sealing every
        // grant to the new key. We record a distinct audit event when the public key
        // actually changes so there's a trail of any identity rotation.
        let had = sqlx::query(
            "SELECT public_key, wrapped_privkey, enc_salt FROM user_keys WHERE user_id = ?",
        )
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
                rate_limit::enforce(
                    ctx.pool(),
                    &format!("keys-password:user:{}", c.user_id),
                    5,
                    3600,
                )
                .await?;
                if !auth::confirm_password(ctx.pool(), ctx.cfg(), c.user_id, &given).await? {
                    ctx.audit(
                        Some(c.user_id),
                        Some(&c.email),
                        "keys_replace_denied",
                        false,
                        Some(if given.is_empty() {
                            "no_password"
                        } else {
                            "bad_password"
                        }),
                    )
                    .await?;
                    return Err(err(
                        403,
                        "reauth_required",
                        "Setting your sharing key needs your account password (current_password).",
                    ));
                }
            }};
        }

        if let Some(had) = &had {
            if db::string(had, "public_key") == public
                && db::string(had, "wrapped_privkey") == wpk
                && db::string(had, "enc_salt") == salt
            {
                // The same key again (a retry): nothing changes, nothing is asked.
                return Ok(Reply::ok(
                    json!({"ok": true, "created": false, "rotated": false}),
                ));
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
                return Err(err(
                    409,
                    "key_exists",
                    "A sharing key was set up at the same moment. Try again.",
                ));
            }
            ctx.audit(
                Some(c.user_id),
                Some(&c.email),
                "keys_publish",
                true,
                Some(if !given.is_empty() {
                    "new password_checked"
                } else {
                    "new"
                }),
            )
            .await?;
            // Whoever owns the mailbox hears about it, when mail is on: a key set
            // up with a stolen token doesn't go unnoticed.
            let answer = json!({"ok": true, "created": true, "rotated": false});
            if mailer::enabled(ctx.cfg()) {
                let (state, email, ip) = (ctx.state.clone(), c.email.clone(), ctx.ip.clone());
                return Ok(Reply::ok(answer)
                    .header("connection", "close")
                    .then(async move {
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
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            if rotated {
                "keys_rotate"
            } else {
                "keys_publish"
            },
            true,
            Some("update"),
        )
        .await?;
        return Ok(Reply::ok(
            json!({"ok": true, "created": false, "rotated": rotated}),
        ));
    }

    // ------------------------------------------------------------------
    // GET /keys/me  — fetch my own key material to restore on a new device.
    // ------------------------------------------------------------------
    if get && path == "/keys/me" {
        let row = sqlx::query(
            "SELECT public_key, wrapped_privkey, enc_salt FROM user_keys WHERE user_id = ?",
        )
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
            rate_limit::enforce(ctx.pool(), &format!("user:{}:lookup", c.user_id), 60, 3600)
                .await?;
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

    // ==================================================================
    // /shares/*  — a shared profile + its members. share_id is a client-minted
    // hex id (like an entity uuid). The DEK is opaque to the server throughout:
    // every sealed_dek is a sealed box only the target member's private key opens.
    // ==================================================================

    // -------- POST /shares/create — turn a local profile into a shared one. -----
    if post && path == "/shares/create" {
        let body = ctx.read_json(256 * 1024).await?;
        let sid = php::str_of(&body, "share_id");
        // Other members see this name. Control characters and the ones that
        // flip text direction are taken out, so a name can't pass itself off as
        // something else on screen (ZWNJ, used in Persian, stays).
        let stripped = NAME_STRIP_RE
            .replace_all(&php::str_of(&body, "name"), "")
            .into_owned();
        let name = php::trim(&stripped).to_string();
        let sdek = php::str_of(&body, "sealed_dek");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id (16-64 hex) required"));
        }
        if name.is_empty() || name.chars().count() > 64 {
            return Err(err(400, "invalid_input", "name (1-64 chars) required"));
        }
        if !WRAPPED_RE.is_match(&sdek) || sdek.len() < 2 || sdek.len() > 100000 {
            return Err(err(400, "invalid_input", "sealed_dek (hex) required"));
        }
        // Two tries: a deadlock (40001), or a row changed after this
        // transaction's first read (1020: MariaDB's innodb_snapshot_isolation, on
        // by default from 11.6; the share's deletion, for one), rolls everything
        // back and is tried once more; a second one answers 503, never a 500.
        let max_shares = ctx.cfg().quota.shares;
        let mut attempt = 1;
        loop {
            match create_once(ctx.pool(), c.user_id, &sid, &name, &sdek, max_shares).await {
                Ok(Ok(())) => break,
                Ok(Err(answer)) => return Err(answer),
                Err(e) => {
                    if db::sqlstate(&e).as_deref() != Some("40001")
                        && db::error_number(&e) != Some(1020)
                    {
                        return Err(e.into());
                    }
                    if attempt >= 2 {
                        return Err(err_with_header(
                            503,
                            "busy",
                            "The server was busy; try again.",
                            "retry-after",
                            "1",
                        ));
                    }
                    tokio::time::sleep(Duration::from_micros(rand::random_range(20000..=80000)))
                        .await;
                }
            }
            attempt += 1;
        }
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_create",
            true,
            Some(&format!("share={sid}")),
        )
        .await?;
        return Ok(Reply::ok(json!({"ok": true, "share_id": sid})));
    }

    // -------- POST /shares/invite — owner adds a member (pending). --------------
    if post && path == "/shares/invite" {
        let body = ctx.read_json(256 * 1024).await?;
        let sid = php::str_of(&body, "share_id");
        let email = php::trim(&php::str_of(&body, "email")).to_ascii_lowercase();
        let role = php::str_of(&body, "role");
        let sdek = php::str_of(&body, "sealed_dek");
        if !SHARE_ID_RE.is_match(&sid)
            || !util::valid_email(&email)
            || !["editor", "user"].contains(&role.as_str())
            || !WRAPPED_RE.is_match(&sdek)
            || sdek.len() < 2
            || sdek.len() > 100000
        {
            return Err(err(
                400,
                "invalid_input",
                "share_id, email, role (editor|user), sealed_dek required",
            ));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.as_ref().is_none_or(|m| m.role != "owner") {
            return Err(err(403, "forbidden", "only the share owner can invite"));
        }
        let invitee = sqlx::query(r#"SELECT id FROM users WHERE email = ? AND status = "active""#)
            .bind(&email)
            .fetch_optional(ctx.pool())
            .await?;
        let invitee_id = invitee.as_ref().map(|r| db::int(r, 0));
        // Like a lookup, an invite says whether an address has an account, and
        // each one lands in somebody's list: 60 an hour. Re-inviting someone
        // already on this share is free: that's how the share's key is re-sealed
        // for every member after one leaves.
        let mut on_share = false;
        if let Some(id) = invitee_id {
            let m = sqlx::query(
                "SELECT 1 FROM profile_members WHERE share_id = ? AND member_user_id = ?",
            )
            .bind(&sid)
            .bind(id)
            .fetch_optional(ctx.pool())
            .await?;
            on_share = m.is_some();
        }
        if !on_share {
            rate_limit::enforce(ctx.pool(), &format!("user:{}:invite", c.user_id), 60, 3600)
                .await?;
        }
        let Some(invitee_id) = invitee_id else {
            return Err(err(404, "not_found", "No shareable account for that email"));
        };
        if invitee_id == c.user_id {
            return Err(err(400, "invalid_input", "you are already the owner"));
        }
        // Nobody's invite list can be flooded: at most 50 invites waiting for
        // one person (re-inviting someone already on the share is an update).
        let pending = sqlx::query(
            r#"SELECT COUNT(*) FROM profile_members
          WHERE member_user_id = ? AND status = "pending" AND share_id <> ?"#,
        )
        .bind(invitee_id)
        .bind(&sid)
        .fetch_one(ctx.pool())
        .await?;
        if db::int(&pending, 0) >= 50 {
            return Err(err(
                429,
                "too_many_pending",
                "That person has too many invites waiting. Ask them to accept or decline some first.",
            ));
        }
        // Upsert: re-inviting updates role + sealed_dek but never downgrades an
        // already-active member back to pending (status is untouched here).
        sqlx::query(
            r#"INSERT INTO profile_members (share_id, member_user_id, role, sealed_dek, status, invited_by, created_at)
         VALUES (?, ?, ?, ?, "pending", ?, ?)
         ON DUPLICATE KEY UPDATE role = VALUES(role), sealed_dek = VALUES(sealed_dek), invited_by = VALUES(invited_by)"#,
        )
        .bind(&sid)
        .bind(invitee_id)
        .bind(&role)
        .bind(&sdek)
        .bind(c.user_id)
        .bind(util::now())
        .execute(ctx.pool())
        .await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_invite",
            true,
            Some(&format!("share={sid} to={email} role={role}")),
        )
        .await?;
        return Ok(Reply::ok(json!({"ok": true, "member_user_id": invitee_id})));
    }

    // -------- POST /shares/list — shares I'm a member of. -----------------------
    // Deliberately does NOT select sealed_dek (a MEDIUMTEXT): a temp table holding
    // a TEXT column is forced onto disk, and this 3-way join + sort needs a temp
    // table. Fetch the DEK per-share via /shares/dek (a PK point-lookup that needs
    // no temp table). Keeps list working even under tmp-disk pressure.
    if post && path == "/shares/list" {
        let rows = sqlx::query(
            "SELECT m.share_id, m.role, m.status, s.name, ou.email AS owner_email
           FROM profile_members m
           JOIN shared_profiles s ON s.share_id = m.share_id
           JOIN users ou          ON ou.id = s.owner_user_id
          WHERE m.member_user_id = ?
          ORDER BY s.name
          LIMIT 1000",
        )
        .bind(c.user_id)
        .fetch_all(ctx.pool())
        .await?;
        let out: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "share_id": db::string(r, "share_id"),
                    "name": db::string(r, "name"),
                    "role": db::string(r, "role"),
                    "status": db::string(r, "status"),
                    "owner_email": db::string(r, "owner_email"),
                })
            })
            .collect();
        return Ok(Reply::ok(json!({"shares": out})));
    }

    // -------- POST /shares/dek — my sealed data-key for one share. ---------------
    // PK point-lookup (share_id, member_user_id) — no join, no sort, no temp table.
    if post && path == "/shares/dek" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.is_none() && share_deleted(ctx.pool(), &sid).await? {
            return Err(err(
                410,
                "share_deleted",
                "This shared profile was deleted by its owner.",
            ));
        }
        // An invite has to be accepted before its key is handed out (the app
        // accepts first; /shares/accept answers with the key itself).
        let Some(me) = me.filter(|m| m.status == "active") else {
            return Err(err(403, "forbidden", "not an active member of this share"));
        };
        return Ok(Reply::ok(
            json!({"role": me.role, "status": me.status, "sealed_dek": me.sealed_dek}),
        ));
    }

    // -------- POST /shares/members — the member list for a share I belong to. ----
    if post && path == "/shares/members" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        // Active members only: an invitation alone (which anyone can be sent)
        // doesn't show who else is on the share.
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.as_ref().is_none_or(|m| m.status != "active") {
            return Err(err(403, "forbidden", "not an active member of this share"));
        }
        let rows = sqlx::query(
            r#"SELECT m.member_user_id, m.role, m.status, u.email
           FROM profile_members m JOIN users u ON u.id = m.member_user_id
          WHERE m.share_id = ?
          ORDER BY FIELD(m.role, "owner", "editor", "user"), u.email"#,
        )
        .bind(&sid)
        .fetch_all(ctx.pool())
        .await?;
        let out: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "user_id": db::int(r, "member_user_id"),
                    "email": db::string(r, "email"),
                    "role": db::string(r, "role"),
                    "status": db::string(r, "status"),
                })
            })
            .collect();
        return Ok(Reply::ok(json!({"members": out})));
    }

    // -------- POST /shares/accept — accept a pending invite. --------------------
    if post && path == "/shares/accept" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        let Some(me) = share_role(ctx.pool(), &sid, c.user_id).await? else {
            return Err(err(404, "not_found", "no invite for this share"));
        };
        sqlx::query(r#"UPDATE profile_members SET status = "active" WHERE share_id = ? AND member_user_id = ?"#)
            .bind(&sid)
            .bind(c.user_id)
            .execute(ctx.pool())
            .await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_accept",
            true,
            Some(&format!("share={sid}")),
        )
        .await?;
        return Ok(Reply::ok(
            json!({"ok": true, "role": me.role, "sealed_dek": me.sealed_dek}),
        ));
    }

    // -------- POST /shares/sync — per-entity sync of a shared profile. ----------
    // Same LWW model as personal /sync, but keyed by share_id and gated by
    // membership + role: an active member may PULL; only owner/editor may PUSH.
    // The server never decrypts `blob` (sealed under the shared DEK).
    if post && path == "/shares/sync" {
        // Record sets go gzipped both ways when the client does that (see Util).
        ctx.enable_compression();
        let body = ctx.read_json(4 * 1024 * 1024).await?;
        let sid = php::str_of(&body, "share_id");
        let since = php::str_of(&body, "since");
        let empty_list = Value::Array(Vec::new());
        let records = match php::field(&body, "records") {
            None | Some(Value::Null) => &empty_list,
            Some(v) => v,
        };
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        if !php::is_array(records) {
            return Err(err(400, "invalid_input", "records must be an array"));
        }
        if php::count(records) > 5000 {
            return Err(err(413, "too_many_records", "max 5000 records per sync"));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.is_none() && share_deleted(ctx.pool(), &sid).await? {
            return Err(err(
                410,
                "share_deleted",
                "This shared profile was deleted by its owner.",
            ));
        }
        let Some(me) = me.filter(|m| m.status == "active") else {
            return Err(err(403, "forbidden", "not an active member of this share"));
        };
        // Role ACL: viewers ('user') may pull (empty push) but never write.
        if me.role == "user" && php::count(records) > 0 {
            return Err(err(
                403,
                "read_only",
                "your role can use this profile but not edit it",
            ));
        }

        // A share's storage has caps like an account's: quota.share_bytes of blobs
        // (stored as hex, so LENGTH/2) and quota.share_records rows, the second
        // because rows without a blob cost nothing in bytes. Checked after the
        // push, before commit, like personal /sync.
        let share_quota_bytes = ctx.cfg().quota.share_bytes;
        let share_max_rows = ctx.cfg().quota.share_records;

        // Delta sync: the share's revision counter, made before the transaction
        // and locked inside it for the whole exchange (src/sync_delta.rs).
        let partition = Part::Share {
            share_id: sid.clone(),
        };
        sync_delta::ensure(ctx.pool(), &partition, php::count(records) > 0).await?;
        let mut tx = ctx.pool().begin().await?;
        let mut delta = sync_delta::open(&mut tx, partition, &body).await?;
        // The membership again, now that the share's counter is this exchange's:
        // a deletion of the share takes that lock first, so one that finished
        // while this request waited (or before it made the counter) is seen here.
        // A plain read: it is the transaction's first, so it sees every commit
        // made before the lock was granted.
        let again = share_role_conn(&mut tx, &sid, c.user_id).await?;
        if again
            .as_ref()
            .is_none_or(|a| a.status != "active" || (a.role == "user" && php::count(records) > 0))
        {
            tx.rollback().await?;
            if again.is_none() && share_deleted(ctx.pool(), &sid).await? {
                // The counter this request may have made for it before the
                // transaction (sync_delta::ensure) goes too.
                sqlx::query("DELETE FROM shared_revs WHERE share_id = ?")
                    .bind(&sid)
                    .execute(ctx.pool())
                    .await?;
                return Err(err(
                    410,
                    "share_deleted",
                    "This shared profile was deleted by its owner.",
                ));
            }
            if again.as_ref().is_some_and(|a| a.status == "active") {
                return Err(err(
                    403,
                    "read_only",
                    "your role can use this profile but not edit it",
                ));
            }
            return Err(err(403, "forbidden", "not an active member of this share"));
        }
        let (before_n, before_hex) = share_used(&mut tx, &sid).await?;
        let mut accepted = 0;
        for r in php::values(records) {
            if !php::is_array(r) {
                continue;
            }
            let uuid = php::str_of(r, "uuid");
            let etype = php::str_of(r, "entity_type");
            let uat = php::str_of(r, "updated_at");
            if uuid.is_empty()
                || etype.is_empty()
                || uat.is_empty()
                || !util::UUID_RE.is_match(&uuid)
                || !util::ETYPE_RE.is_match(&etype)
                || !util::valid_sync_stamp(&uat)
            {
                continue;
            }
            let deleted = !php::empty(php::field(r, "deleted"));
            let blob = match php::field(r, "blob") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v),
            };
            let blob = match blob {
                None => None,
                Some(Value::String(s))
                    if s.len() <= 2 * 1024 * 1024 && util::HEX_RE.is_match(s) =>
                {
                    Some(s.clone())
                }
                Some(_) => continue,
            };
            let rev = delta.next_rev();
            let up = sqlx::query(
                "INSERT INTO shared_records (share_id, uuid, entity_type, updated_at, deleted, `blob`, last_writer, rev)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON DUPLICATE KEY UPDATE
            entity_type = IF(VALUES(updated_at) > updated_at, VALUES(entity_type), entity_type),
            deleted     = IF(VALUES(updated_at) > updated_at, VALUES(deleted), deleted),
            `blob`      = IF(VALUES(updated_at) > updated_at, VALUES(`blob`), `blob`),
            last_writer = IF(VALUES(updated_at) > updated_at, VALUES(last_writer), last_writer),
            rev         = IF(VALUES(updated_at) > updated_at, VALUES(rev), rev),
            updated_at  = IF(VALUES(updated_at) > updated_at, VALUES(updated_at), updated_at)",
            )
            .bind(&sid)
            .bind(&uuid)
            .bind(&etype)
            .bind(&uat)
            .bind(if deleted { 1i64 } else { 0i64 })
            // A deletion is stored without a blob (the app sends none).
            .bind(if deleted { None } else { blob })
            .bind(c.user_id)
            .bind(rev)
            .execute(&mut *tx)
            .await?;
            delta.noted(&uuid, &uat, up.rows_affected());
            accepted += 1;
        }
        let (after_n, after_hex) = share_used(&mut tx, &sid).await?;
        let over_rows = after_n > share_max_rows && after_n > before_n;
        let over_bytes = after_hex / 2 > share_quota_bytes && after_hex > before_hex;
        if over_rows || over_bytes {
            tx.rollback().await?;
            ctx.audit(
                Some(c.user_id),
                Some(&c.email),
                "share_sync",
                false,
                Some(&format!(
                    "share={sid} {}",
                    if over_rows {
                        "too_many_rows"
                    } else {
                        "quota_exceeded"
                    }
                )),
            )
            .await?;
            let message = if over_rows {
                format!(
                    "This shared profile is full ({share_max_rows} records). Remove some items, then sync again."
                )
            } else {
                format!(
                    "This shared profile is full ({} MB). Remove some items, then sync again.",
                    php::round_1(share_quota_bytes as f64 / (1024.0 * 1024.0))
                )
            };
            return Err(err(507, "quota_exceeded", &message));
        }
        delta.finish(&mut tx).await?;
        // What changed since the client's revision, or everything newer than its
        // watermark (released apps, a stale cursor), as in personal /sync.
        let rows: Vec<Rec> = if delta.is_delta() {
            delta.rows(&mut tx).await?
        } else {
            let watermark = if php::field(&body, "since_rev").is_some() {
                String::new()
            } else {
                since
            };
            sqlx::query(
                "SELECT uuid, entity_type, updated_at, deleted, `blob`
               FROM shared_records
              WHERE share_id = ? AND updated_at > ?
              ORDER BY updated_at",
            )
            .bind(&sid)
            .bind(watermark)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(Rec::from_row)
            .collect()
        };
        let out: Vec<Value> = rows.iter().map(Rec::to_json).collect();
        tx.commit().await?;
        let detail = format!(
            "share={sid} push={accepted} pull={}{}",
            out.len(),
            if delta.is_delta() { " delta" } else { "" }
        );
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_sync",
            true,
            Some(&detail),
        )
        .await?;
        let mut answer = Map::new();
        answer.insert("records".into(), Value::Array(out));
        answer.extend(delta.meta());
        return Ok(Reply::ok(Value::Object(answer)));
    }

    // -------- POST /shares/set-role — owner changes a member's role. ------------
    if post && path == "/shares/set-role" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        let target = php::int_cast(php::field(&body, "member_user_id"));
        let role = php::str_of(&body, "role");
        if !SHARE_ID_RE.is_match(&sid)
            || target <= 0
            || !["editor", "user"].contains(&role.as_str())
        {
            return Err(err(
                400,
                "invalid_input",
                "share_id, member_user_id, role (editor|user) required",
            ));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.as_ref().is_none_or(|m| m.role != "owner") {
            return Err(err(403, "forbidden", "only the owner can change roles"));
        }
        // The share's counter first: /shares/sync holds it for a whole exchange,
        // so one already running ends before this change, and the next sees it.
        let partition = Part::Share {
            share_id: sid.clone(),
        };
        let mut tx = ctx.pool().begin().await?;
        sync_delta::lock_for_delete(&mut tx, &partition).await?;
        // `role != owner` guard means the owner's own role can never be demoted.
        sqlx::query(r#"UPDATE profile_members SET role = ? WHERE share_id = ? AND member_user_id = ? AND role != "owner""#)
            .bind(&role)
            .bind(&sid)
            .bind(target)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_set_role",
            true,
            Some(&format!("share={sid} uid={target} role={role}")),
        )
        .await?;
        return Ok(Reply::ok(json!({"ok": true})));
    }

    // -------- POST /shares/revoke — owner removes a member. ---------------------
    if post && path == "/shares/revoke" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        let target = php::int_cast(php::field(&body, "member_user_id"));
        if !SHARE_ID_RE.is_match(&sid) || target <= 0 {
            return Err(err(
                400,
                "invalid_input",
                "share_id, member_user_id required",
            ));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.as_ref().is_none_or(|m| m.role != "owner") {
            return Err(err(403, "forbidden", "only the owner can revoke"));
        }
        if target == c.user_id {
            return Err(err(
                400,
                "invalid_input",
                "the owner cannot revoke themselves",
            ));
        }
        // The share's counter first, as in set-role: an exchange already running
        // ends before the member goes.
        let partition = Part::Share {
            share_id: sid.clone(),
        };
        let mut tx = ctx.pool().begin().await?;
        sync_delta::lock_for_delete(&mut tx, &partition).await?;
        sqlx::query(r#"DELETE FROM profile_members WHERE share_id = ? AND member_user_id = ? AND role != "owner""#)
            .bind(&sid)
            .bind(target)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_revoke",
            true,
            Some(&format!("share={sid} uid={target}")),
        )
        .await?;
        return Ok(Reply::ok(json!({"ok": true})));
    }

    // -------- POST /shares/delete — owner deletes the whole shared profile. -----
    if post && path == "/shares/delete" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        let me = share_role(ctx.pool(), &sid, c.user_id).await?;
        if me.as_ref().is_none_or(|m| m.role != "owner") {
            return Err(err(403, "forbidden", "only the owner can delete a share"));
        }
        let partition = Part::Share {
            share_id: sid.clone(),
        };
        let mut tx = ctx.pool().begin().await?;
        // The share's revision counter is locked first, as every exchange does
        // (src/sync_delta.rs), and dropped with the rest.
        sync_delta::lock_for_delete(&mut tx, &partition).await?;
        sqlx::query("DELETE FROM profile_members WHERE share_id = ?")
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM shared_profiles WHERE share_id = ?")
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT IGNORE INTO deleted_shares (share_id, deleted_at) VALUES (?, ?)")
            .bind(&sid)
            .bind(util::now())
            .execute(&mut *tx)
            .await?;
        // The synced entities too. Only a missing shared_records table (no sync
        // ever ran) is let pass: any other error (a deadlock ends the whole
        // transaction) must not answer "deleted" for a share that is still there.
        if let Err(e) = sqlx::query("DELETE FROM shared_records WHERE share_id = ?")
            .bind(&sid)
            .execute(&mut *tx)
            .await
            && db::sqlstate(&e).as_deref() != Some("42S02")
        {
            return Err(e.into());
        }
        sync_delta::forget(&mut tx, &partition).await?;
        tx.commit().await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "share_delete",
            true,
            Some(&format!("share={sid}")),
        )
        .await?;
        return Ok(Reply::ok(json!({"ok": true})));
    }

    // -------- POST /shares/leave — a non-owner removes themselves. ---------------
    if post && path == "/shares/leave" {
        let body = ctx.read_json(4096).await?;
        let sid = php::str_of(&body, "share_id");
        if !SHARE_ID_RE.is_match(&sid) {
            return Err(err(400, "invalid_input", "share_id required"));
        }
        let Some(me) = share_role(ctx.pool(), &sid, c.user_id).await? else {
            return Err(err(404, "not_found", "not a member"));
        };
        if me.role == "owner" {
            return Err(err(
                400,
                "invalid_input",
                "the owner cannot leave; delete or transfer the share",
            ));
        }
        // The share's counter first, as in set-role.
        let partition = Part::Share {
            share_id: sid.clone(),
        };
        let mut tx = ctx.pool().begin().await?;
        sync_delta::lock_for_delete(&mut tx, &partition).await?;
        sqlx::query("DELETE FROM profile_members WHERE share_id = ? AND member_user_id = ?")
            .bind(&sid)
            .bind(c.user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Reply::ok(json!({"ok": true})));
    }

    // Fall through — anything under /keys/* or /shares/* we don't handle.
    Err(err(404, "not_found", "Unknown sharing endpoint"))
}

/// One try of /shares/create's transaction. `Ok(Err(..))` is an answer that
/// ends the request (PHP's rollBack + sendError); `Err(..)` is a database
/// error that reaches the retry loop (PHP's outer catch), after an explicit
/// rollback (PHP's `if ($db->inTransaction()) $db->rollBack();`), so that no
/// lock of this try is still held when the next one starts.
async fn create_once(
    pool: &MySqlPool,
    uid: i64,
    sid: &str,
    name: &str,
    sdek: &str,
    max_shares: i64,
) -> Result<Result<(), ApiError>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    match create_in(&mut tx, uid, sid, name, sdek, max_shares).await {
        Ok(Ok(())) => {
            tx.commit().await?;
            Ok(Ok(()))
        }
        Ok(Err(answer)) => {
            tx.rollback().await?;
            Ok(Err(answer))
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// The statements of one try, on its transaction. Commit and rollback are
/// `create_once`'s: an answer (`Ok(Err(..))`) is rolled back, as PHP does
/// before each sendError, and so is a database error.
async fn create_in(
    tx: &mut MySqlConnection,
    uid: i64,
    sid: &str,
    name: &str,
    sdek: &str,
    max_shares: i64,
) -> Result<Result<(), ApiError>, sqlx::Error> {
    // One create at a time per account (the share cap below). Only the
    // account's row is locked, never a share row that may not exist yet: a lock
    // on a missing key is a gap lock, and two accounts holding one each
    // deadlock as soon as both insert.
    let lock_me = sqlx::query("SELECT id FROM users WHERE id = ? FOR UPDATE")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await?;
    if lock_me.is_none() {
        // The account was deleted meanwhile.
        return Ok(Err(err(401, "invalid_token", "Unknown token")));
    }
    // A deleted id stays deleted. A plain read, without a lock: a locking
    // read of an id that isn't there would be a gap lock again.
    if share_deleted_conn(tx, sid).await? {
        return Ok(Err(err(
            410,
            "share_deleted",
            "This shared profile was deleted; share the profile again to get a new one.",
        )));
    }
    let ex = sqlx::query("SELECT owner_user_id FROM shared_profiles WHERE share_id = ?")
        .bind(sid)
        .fetch_optional(&mut *tx)
        .await?;
    let mut owner = ex.as_ref().map(|r| db::int(r, 0));
    if owner.is_some() {
        // The share exists: its row is locked while ownership is decided. If
        // its owner deleted it meanwhile (the deletion held the row), it is
        // gone once the lock is ours.
        let lk =
            sqlx::query("SELECT owner_user_id FROM shared_profiles WHERE share_id = ? FOR UPDATE")
                .bind(sid)
                .fetch_optional(&mut *tx)
                .await?;
        owner = lk.as_ref().map(|r| db::int(r, 0));
        if owner.is_none() {
            return Ok(Err(err(
                410,
                "share_deleted",
                "This shared profile was deleted; share the profile again to get a new one.",
            )));
        }
    }
    if owner.is_some_and(|o| o != uid) {
        return Ok(Err(err(409, "share_exists", "share_id already taken")));
    }
    // Each share has its own storage, so the number one account can own is
    // capped too (far above real use: nobody owns more than one today).
    if owner.is_none() {
        let owned = sqlx::query("SELECT COUNT(*) FROM shared_profiles WHERE owner_user_id = ?")
            .bind(uid)
            .fetch_one(&mut *tx)
            .await?;
        if db::int(&owned, 0) >= max_shares {
            return Ok(Err(err(
                507,
                "quota_exceeded",
                &format!(
                    "Shared profile limit reached ({max_shares} per account). Delete one you no longer use, then share again."
                ),
            )));
        }
    }
    if owner.is_none() {
        // A plain insert: if another account made the same id at the same
        // moment, this one fails here, before it can become an owner.
        let ins = sqlx::query("INSERT INTO shared_profiles (share_id, owner_user_id, name, created_at) VALUES (?, ?, ?, ?)")
            .bind(sid)
            .bind(uid)
            .bind(name)
            .bind(util::now())
            .execute(&mut *tx)
            .await;
        if let Err(e) = ins {
            // A deadlock has already ended the transaction on the server.
            // The rollback is create_once's, before the retry loop sees this.
            if db::sqlstate(&e).as_deref() != Some("23000") {
                return Err(e);
            }
            return Ok(Err(err(409, "share_exists", "share_id already taken")));
        }
    } else {
        sqlx::query("UPDATE shared_profiles SET name = ? WHERE share_id = ? AND owner_user_id = ?")
            .bind(name)
            .bind(sid)
            .bind(uid)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO profile_members (share_id, member_user_id, role, sealed_dek, status, invited_by, created_at)
         VALUES (?, ?, "owner", ?, "active", ?, ?)
         ON DUPLICATE KEY UPDATE sealed_dek = VALUES(sealed_dek), role = "owner", status = "active""#,
    )
    .bind(sid)
    .bind(uid)
    .bind(sdek)
    .bind(uid)
    .bind(util::now())
    .execute(&mut *tx)
    .await?;
    Ok(Ok(()))
}

/// `$usedQ`: the share's rows and the hex length of their blobs.
async fn share_used(tx: &mut MySqlConnection, sid: &str) -> Result<(i64, i64), sqlx::Error> {
    let row = sqlx::query("SELECT COUNT(*) AS n, COALESCE(SUM(LENGTH(`blob`)), 0) AS hex FROM shared_records WHERE share_id = ?")
        .bind(sid)
        .fetch_one(&mut *tx)
        .await?;
    Ok((db::int(&row, "n"), db::int(&row, "hex")))
}

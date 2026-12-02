//! Account routes: shared helpers (api.php:57-161), sign-up, verification,
//! first password, login, logout, account deletion, resets and sign-in codes.

use crate::config::Config;
use crate::http::pipeline::{AppState, Ctx};
use crate::http::response::{After, ApiResult, Reply, err};
use crate::{account, audit, auth, db, mailer, php, rate_limit, util};
use serde_json::{Value, json};
use sqlx::mysql::MySqlConnection;
use std::future::Future;
use std::sync::Arc;

/// Mail is capped for the whole server (mail.per_hour), so a flood of requests
/// for many addresses can't turn it into a mail cannon. Sign-up codes may use
/// half of an hour's mail: a flood of sign-ups for made-up addresses can't hold
/// back the reset and sign-in codes of real accounts.
///
/// Returns the kind's own bucket (or none) and its cap.
pub(crate) fn mail_cap(cfg: &Config, kind: &str) -> (Option<&'static str>, i64) {
    let all = cfg.mail.per_hour;
    if kind == "verify" {
        (Some("mail:signup"), std::cmp::max(1, (all + 1) / 2))
    } else {
        (None, all)
    }
}

/// Whether one more mail of this kind may go out this hour (counts nothing).
/// When it may not, no code is made at all: a code that is never sent would
/// only push out the ones already sent (three stay valid per account).
pub(crate) async fn mail_budget_left(ctx: &Ctx, kind: &str) -> Result<bool, sqlx::Error> {
    let (bucket, cap) = mail_cap(ctx.cfg(), kind);
    if let Some(bucket) = bucket
        && rate_limit::count(ctx.pool(), bucket, 3600).await? >= cap
    {
        return Ok(false);
    }
    Ok(rate_limit::count(ctx.pool(), "mail:all", 3600).await? < ctx.cfg().mail.per_hour)
}

/// Send one of the account emails, after the answer has gone out, within the caps.
pub(crate) async fn send_account_mail(
    state: Arc<AppState>,
    ip: String,
    kind: &'static str,
    user_id: i64,
    email: String,
    send: impl Future<Output = bool> + Send,
) -> Result<(), sqlx::Error> {
    let (bucket, cap) = mail_cap(&state.config, kind);
    // The kind's own cap first: a mail over it must not use up the hour's
    // shared budget too. Many sign-ups at one moment all pass mail_budget_left
    // before any of them gets here, and would otherwise leave no room for
    // reset and sign-in codes.
    let mut over = match bucket {
        Some(bucket) => rate_limit::hit(&state.pool, bucket, 3600).await? > cap,
        None => false,
    };
    if !over {
        over = rate_limit::hit(&state.pool, "mail:all", 3600).await? > state.config.mail.per_hour;
    }
    if over {
        audit::log(
            &state.pool,
            audit::Mode::Web,
            Some(user_id),
            Some(&email),
            &ip,
            "mail_suppressed",
            false,
            Some(kind),
        )
        .await?;
        return Ok(());
    }
    send.await;
    Ok(())
}

/// Accounts that count toward max_accounts: finished ones (not sign-ups never finished).
pub(crate) async fn full_server(ctx: &Ctx) -> Result<bool, sqlx::Error> {
    let max = ctx.cfg().max_accounts;
    if max <= 0 {
        return Ok(false);
    }
    let row = sqlx::query(r#"SELECT COUNT(*) FROM users WHERE status <> "pending""#)
        .fetch_one(ctx.pool())
        .await?;
    Ok(db::int(&row, 0) >= max)
}

/// Mark a one-time code used, if nothing has yet. Run inside the transaction
/// that acts on it: only the request whose UPDATE flips used_at goes on, so two
/// requests racing with the same code can't both use it.
pub(crate) async fn consume_token(
    tx: &mut MySqlConnection,
    token_hash: &str,
    purpose: &str,
) -> Result<bool, sqlx::Error> {
    let now = util::now();
    let res = sqlx::query(
        "UPDATE verify_tokens SET used_at = ?
          WHERE token_hash = ? AND purpose = ? AND used_at IS NULL AND expires_at >= ?",
    )
    .bind(now)
    .bind(token_hash)
    .bind(purpose)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Before a new reset or sign-in code goes out, drop that account's older
/// codes of the same kind except the newest two. Three stay valid at once, so
/// a stranger asking for codes for someone else's address doesn't cancel the
/// one its owner is about to use; each is still single-use and expires.
pub(crate) async fn prune_tokens(
    ctx: &Ctx,
    user_id: i64,
    purpose: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM verify_tokens
          WHERE user_id = ? AND purpose = ?
            AND token_hash NOT IN (
                SELECT token_hash FROM (
                    SELECT token_hash FROM verify_tokens
                     WHERE user_id = ? AND purpose = ? AND used_at IS NULL AND expires_at >= ?
                     ORDER BY expires_at DESC
                     LIMIT 2
                ) AS keep_newest
            )",
    )
    .bind(user_id)
    .bind(purpose)
    .bind(user_id)
    .bind(purpose)
    .bind(util::now())
    .execute(ctx.pool())
    .await?;
    Ok(())
}

/// The answer of the endpoints that must not tell whether an email has an
/// account (signup, request-reset, request-login): every branch leaves at the
/// same moment and with the same headers, then does its slow work, if any, and
/// stops.
pub(crate) async fn same_answer(ctx: &Ctx, answer: Value, after: Option<After>) -> ApiResult {
    ctx.hold_until(ctx.cfg().limits.account_mail_floor_ms).await;
    let reply = Reply::ok(answer).header("connection", "close");
    Ok(match after {
        Some(job) => reply.then(job),
        None => reply,
    })
}

/// A new sign-in token for the account; the raw value goes to the client once.
pub(crate) async fn issue_token(
    tx: &mut MySqlConnection,
    ctx: &Ctx,
    user_id: i64,
) -> Result<String, sqlx::Error> {
    let token = util::random_token(32);
    sqlx::query("INSERT INTO auth_tokens (token_hash, user_id, ip_address, expires_at, created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(util::hash_token(&token, &ctx.cfg().security.token_pepper))
        .bind(user_id)
        .bind(&ctx.ip)
        .bind(util::now() + ctx.cfg().token_ttl_seconds)
        .bind(util::now())
        .execute(&mut *tx)
        .await?;
    Ok(token)
}

/// PHP hash_equals on two strings.
fn hash_equals(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// PHP truthiness of a string.
fn truthy(s: &str) -> bool {
    !s.is_empty() && s != "0"
}

// ---------------------------------------------------------------------------
// POST /auth/signup  { email }
// ---------------------------------------------------------------------------
pub async fn signup(ctx: &mut Ctx) -> ApiResult {
    let (ip_max, ip_window) = ctx.cfg().limits.rate_ip_signup;
    rate_limit::enforce(
        ctx.pool(),
        &format!("signup:ip:{}", ctx.rl_ip),
        ip_max,
        ip_window,
    )
    .await?;

    if ctx.cfg().signup != "open" {
        return Err(err(
            403,
            "signup_closed",
            "This server takes new accounts by invitation. Ask its admin for a verify token, then choose \"Have a verify token?\".",
        ));
    }

    // A full server says so to everybody, before any address is looked
    // at: an answer that depended on the address would tell which ones
    // have an account. Only finished accounts count: sign-ups nobody
    // finishes can't fill the server.
    if full_server(ctx).await? {
        return Err(err(
            403,
            "signup_full",
            "This server takes no new accounts right now.",
        ));
    }

    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let email = php::trim(&php::str_of(&body, "email").to_ascii_lowercase()).to_string();
    if !util::valid_email(&email) {
        let shown = if email.is_empty() {
            None
        } else {
            Some(php::mb_substr(&email, 191))
        };
        ctx.audit(
            None,
            shown.as_deref(),
            "signup_blocked",
            false,
            Some("invalid_email"),
        )
        .await?;
        return Err(err(400, "invalid_email", "Provide a valid email"));
    }

    // Per-email signup cap: stops "rotate IP, hit one email" loops.
    let (em_max, em_window) = ctx.cfg().limits.rate_email_signup;
    rate_limit::enforce(
        ctx.pool(),
        &format!("signup:email:{email}"),
        em_max,
        em_window,
    )
    .await?;
    let answer = json!({"status": "pending", "message": "Check your inbox"});

    // The hour's sign-up mail is used up: nothing is made or changed (the
    // code someone already has keeps working), and the answer is the same.
    if !mail_budget_left(ctx, "verify").await? {
        ctx.audit(None, Some(&email), "mail_suppressed", false, Some("verify"))
            .await?;
        return same_answer(ctx, answer, None).await;
    }

    let mut tx = ctx.pool().begin().await?;
    // The account's row first, made if it isn't there; its lock keeps two
    // sign-ups for one address apart. (A SELECT ... FOR UPDATE of an
    // address that isn't there yet locks the gap around it in the email
    // index instead, and sign-ups for new addresses in the same gap then
    // deadlock on their inserts.)
    let make = sqlx::query(r#"INSERT INTO users (email, status) VALUES (?, "pending") ON DUPLICATE KEY UPDATE id = id"#)
        .bind(&email)
        .execute(&mut *tx)
        .await?;
    let made = make.rows_affected() == 1; // 0 when the row was there (no CLIENT_FOUND_ROWS)
    let existing = sqlx::query("SELECT id, status FROM users WHERE email = ? FOR UPDATE")
        .bind(&email)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(existing) = existing else {
        return Err(sqlx::Error::Protocol(
            "RuntimeException: signup: the account row is not there after its insert".into(),
        )
        .into());
    };
    let user_id = db::int(&existing, "id");

    // An active account's signup looks exactly like a new one from
    // outside (the same answer at the same moment, with the same
    // headers), so the endpoint can't be used to find out which addresses
    // have an account. The existing account gets no mail.
    if !made && db::string(&existing, "status") == "active" {
        tx.rollback().await?;
        ctx.audit(
            Some(user_id),
            Some(&email),
            "signup_blocked",
            false,
            Some("already_active"),
        )
        .await?;
        return same_answer(ctx, answer, None).await;
    }

    if !made {
        // An unfinished account is cleaned up after pending_user_max_age;
        // a new sign-up starts that time again, so the new code lives.
        sqlx::query(r#"UPDATE users SET created_at = NOW() WHERE id = ? AND status = "pending""#)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        // Only the newest sign-up code works. An admin's invitation code
        // (purpose "invite") is left alone, so a stranger signing up with
        // an invited address can't cancel it. Deleted one by one by their
        // key: a delete by user_id would lock gaps in that index too.
        let old = sqlx::query(
            r#"SELECT token_hash FROM verify_tokens WHERE user_id = ? AND purpose = "verify""#,
        )
        .bind(user_id)
        .fetch_all(&mut *tx)
        .await?;
        for h in &old {
            sqlx::query("DELETE FROM verify_tokens WHERE token_hash = ?")
                .bind(db::string(h, 0))
                .execute(&mut *tx)
                .await?;
        }
    }
    let verify_token = util::random_token(24);
    sqlx::query(r#"INSERT INTO verify_tokens (token_hash, user_id, purpose, expires_at) VALUES (?, ?, "verify", ?)"#)
        .bind(util::hash_token(&verify_token, &ctx.cfg().security.token_pepper))
        .bind(user_id)
        .bind(util::now() + ctx.cfg().limits.verify_token_ttl)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    ctx.audit(Some(user_id), Some(&email), "signup", true, None)
        .await?;

    // The answer goes out first, and the mail after it.
    let (state, ip) = (ctx.state.clone(), ctx.ip.clone());
    let job = async move {
        let cfg = state.config.clone();
        let pool = state.pool.clone();
        let send = {
            let (cfg, pool, email, token, ip) = (
                cfg.clone(),
                pool.clone(),
                email.clone(),
                verify_token.clone(),
                ip.clone(),
            );
            async move { mailer::send_verify(&pool, &cfg, &email, &token, &ip).await }
        };
        if let Err(e) = send_account_mail(state, ip, "verify", user_id, email, send).await {
            eprintln!("[submarine] {e}");
        }
    };
    same_answer(ctx, answer, Some(Box::pin(job))).await
}

/// `$_GET['token']` as a string, with PHP's query rules: the last pair whose
/// name is `token` or `token[...]` wins, and the bracket form makes an array,
/// which is not a string.
fn query_token(query: Option<&str>) -> String {
    let mut token = String::new();
    for (k, v) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        if k == "token" {
            token = v.into_owned();
        } else if k
            .strip_prefix("token[")
            .is_some_and(|rest| rest.contains(']'))
        {
            // `token[...]` with its bracket closed is an array in PHP; an
            // unclosed `token[` becomes the name `token_` and leaves `token` be.
            token = String::new();
        }
    }
    token
}

// ---------------------------------------------------------------------------
// POST /auth/verify { token }  (GET /auth/verify?token=... for the apps)
// ---------------------------------------------------------------------------
pub async fn verify(ctx: &mut Ctx) -> ApiResult {
    let (ip_max, ip_window) = ctx.cfg().limits.rate_ip_verify;
    rate_limit::enforce(
        ctx.pool(),
        &format!("verify:ip:{}", ctx.rl_ip),
        ip_max,
        ip_window,
    )
    .await?;

    let token = if ctx.method == axum::http::Method::POST {
        let max_json = ctx.cfg().limits.max_json_bytes;
        php::str_of(&ctx.read_json(max_json).await?, "token")
    } else {
        query_token(ctx.query.as_deref())
    };
    let token = php::trim(&token).to_string();
    if token.is_empty() || token.len() > 128 {
        return Err(err(400, "missing_token", "Verification token required"));
    }

    // A sign-up code (verify) or an admin's invitation code (invite).
    let token_hash = util::hash_token(&token, &ctx.cfg().security.token_pepper);
    let row = sqlx::query(
        r#"SELECT v.user_id, v.purpose, v.expires_at, v.used_at, u.email, u.status
               FROM verify_tokens v JOIN users u ON u.id = v.user_id
              WHERE v.token_hash = ? AND v.purpose IN ("verify", "invite")"#,
    )
    .bind(&token_hash)
    .fetch_optional(ctx.pool())
    .await?;
    // One answer for every failure (unknown, used, expired, an account
    // that already has its password).
    let info = row.as_ref().map(|r| {
        (
            db::int(r, "user_id"),
            db::string(r, "purpose"),
            db::int(r, "expires_at"),
            db::opt_int(r, "used_at").unwrap_or(0) != 0,
            db::string(r, "email"),
            db::string(r, "status"),
        )
    });
    let Some((user_id, purpose, _, _, email, status)) = info
        .clone()
        .filter(|i| !i.3 && i.2 >= util::now() && i.5 != "active")
    else {
        let reason = match &info {
            None => "unknown",
            Some(i) if i.3 => "used",
            Some(i) if i.5 == "active" => "already_active",
            Some(_) => "expired",
        };
        ctx.audit(
            info.as_ref().map(|i| i.0),
            info.as_ref().map(|i| i.4.as_str()),
            "verify_failed",
            false,
            Some(reason),
        )
        .await?;
        return Err(err(
            400,
            "verify_failed",
            "Invalid or expired verification code",
        ));
    };
    if status == "banned" {
        return Err(err(403, "account_banned", "Account suspended"));
    }
    // A sign-up code can't finish an account once the server is full (an
    // admin's invitation can: the admin chose to make it). The code stays
    // usable until it expires, in case room is made.
    if purpose == "verify" && full_server(ctx).await? {
        return Err(err(
            403,
            "signup_full",
            "This server takes no new accounts right now.",
        ));
    }

    let mut tx = ctx.pool().begin().await?;
    if !consume_token(&mut tx, &token_hash, &purpose).await? {
        tx.rollback().await?;
        ctx.audit(
            Some(user_id),
            Some(&email),
            "verify_failed",
            false,
            Some("used"),
        )
        .await?;
        return Err(err(
            400,
            "verify_failed",
            "Invalid or expired verification code",
        ));
    }
    let claim_token = util::random_token(24);
    sqlx::query(r#"INSERT INTO verify_tokens (token_hash, user_id, purpose, expires_at) VALUES (?, ?, "claim", ?)"#)
        .bind(util::hash_token(&claim_token, &ctx.cfg().security.token_pepper))
        .bind(user_id)
        .bind(util::now() + ctx.cfg().limits.claim_token_ttl)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    ctx.audit(Some(user_id), Some(&email), "verify", true, None)
        .await?;
    Ok(Reply::ok(
        json!({"claim_token": claim_token, "email": email}),
    ))
}

// ---------------------------------------------------------------------------
// POST /auth/set-password { claim_token, password }
// ---------------------------------------------------------------------------
pub async fn set_password(ctx: &mut Ctx) -> ApiResult {
    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let claim = php::trim(&php::str_of(&body, "claim_token")).to_string();
    let password = php::str_of(&body, "password");
    let pw_min = ctx.cfg().limits.password_min_length;
    if claim.is_empty() || claim.len() > 128 {
        return Err(err(
            400,
            "invalid_input",
            &format!("claim_token + password (>= {pw_min} chars) required"),
        ));
    }
    if let Some(bad) = util::password_problem(&password, pw_min) {
        return Err(err(400, "invalid_input", &bad));
    }

    let claim_hash = util::hash_token(&claim, &ctx.cfg().security.token_pepper);
    let row = sqlx::query(
        r#"SELECT v.user_id, v.expires_at, v.used_at, u.email, u.status
               FROM verify_tokens v JOIN users u ON u.id = v.user_id
              WHERE v.token_hash = ? AND v.purpose = "claim""#,
    )
    .bind(&claim_hash)
    .fetch_optional(ctx.pool())
    .await?;
    // Choosing the first password is for an account that doesn't have one
    // yet. A claim that outlived that (the account became active another
    // way) is refused like an unknown one; a new password for an active
    // account goes through reset-with-token, which also signs out.
    let info = row.as_ref().map(|r| {
        (
            db::int(r, "user_id"),
            db::int(r, "expires_at"),
            db::opt_int(r, "used_at").unwrap_or(0) != 0,
            db::string(r, "email"),
            db::string(r, "status"),
        )
    });
    let Some((user_id, _, _, email, status)) = info
        .clone()
        .filter(|i| !i.2 && i.1 >= util::now() && i.4 != "active")
    else {
        let reason = match &info {
            None => "unknown_claim",
            Some(i) if i.2 => "used",
            Some(i) if i.4 == "active" => "already_active",
            Some(_) => "expired",
        };
        ctx.audit(
            info.as_ref().map(|i| i.0),
            info.as_ref().map(|i| i.3.as_str()),
            "set_password_failed",
            false,
            Some(reason),
        )
        .await?;
        return Err(err(400, "invalid_claim", "Invalid or expired claim token"));
    };
    if status == "banned" {
        return Err(err(403, "account_banned", "Account suspended"));
    }
    // The cap again: verify checked it, but sign-up codes verified before
    // any of their passwords was chosen would all have passed it. An
    // admin's invitation still may (its row stays until this succeeds).
    if full_server(ctx).await? {
        let inv = sqlx::query(
            r#"SELECT 1 FROM verify_tokens WHERE user_id = ? AND purpose = "invite" LIMIT 1"#,
        )
        .bind(user_id)
        .fetch_optional(ctx.pool())
        .await?;
        if inv.is_none() {
            return Err(err(
                403,
                "signup_full",
                "This server takes no new accounts right now.",
            ));
        }
    }

    let hash = auth::password_hash(&password).await;
    let mut tx = ctx.pool().begin().await?;
    if !consume_token(&mut tx, &claim_hash, "claim").await? {
        tx.rollback().await?;
        ctx.audit(
            Some(user_id),
            Some(&email),
            "set_password_failed",
            false,
            Some("used"),
        )
        .await?;
        return Err(err(400, "invalid_claim", "Invalid or expired claim token"));
    }
    let upd = sqlx::query(
        r#"UPDATE users SET password_hash = ?, status = "active", failed_login_count = 0, locked_until = NULL
                              WHERE id = ? AND status = "pending""#,
    )
    .bind(&hash)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    if upd.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(err(400, "invalid_claim", "Invalid or expired claim token"));
    }
    // The other sign-up, invitation and claim codes have done their job.
    sqlx::query(r#"DELETE FROM verify_tokens WHERE user_id = ? AND purpose IN ("verify", "invite", "claim") AND token_hash <> ?"#)
        .bind(user_id)
        .bind(&claim_hash)
        .execute(&mut *tx)
        .await?;
    let auth_token = issue_token(&mut tx, ctx, user_id).await?;
    tx.commit().await?;
    ctx.audit(Some(user_id), Some(&email), "set_password", true, None)
        .await?;
    Ok(Reply::ok(json!({"token": auth_token, "email": email})))
}

// ---------------------------------------------------------------------------
// POST /auth/login { email, password }
// ---------------------------------------------------------------------------
pub async fn login(ctx: &mut Ctx) -> ApiResult {
    let (ip_max, ip_window) = ctx.cfg().limits.rate_ip_login;
    rate_limit::enforce(
        ctx.pool(),
        &format!("login:ip:{}", ctx.rl_ip),
        ip_max,
        ip_window,
    )
    .await?;

    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let email = php::trim(&php::str_of(&body, "email").to_ascii_lowercase()).to_string();
    let password = php::str_of(&body, "password");
    if !util::valid_email(&email) || password.is_empty() || password.len() > 1024 {
        util::constant_time_jitter().await;
        return Err(err(400, "invalid_input", "email + password required"));
    }

    // Per-email attempt cap (one email tried from many addresses).
    let (em_max, em_window) = ctx.cfg().limits.rate_email_login_attempt;
    rate_limit::enforce(
        ctx.pool(),
        &format!("login:email:{email}"),
        em_max,
        em_window,
    )
    .await?;

    let row =
        sqlx::query("SELECT id, password_hash, status, locked_until FROM users WHERE email = ?")
            .bind(&email)
            .fetch_optional(ctx.pool())
            .await?;
    let (row_id, row_hash, row_status, row_locked_until) = match &row {
        Some(r) => (
            db::int(r, "id"),
            db::opt_string(r, "password_hash"),
            db::string(r, "status"),
            db::opt_int(r, "locked_until"),
        ),
        None => (0, None, String::new(), None),
    };

    // One bcrypt check of the same cost on every path, so the time a failure
    // takes doesn't tell a missing account, one without a password yet, a
    // locked one and a wrong password apart. A locked account's password isn't
    // checked at all: an answer that changed for the right password would tell
    // a guesser they had it.
    let usable = row.is_some() && row_hash.as_deref().is_some_and(truthy) && row_status == "active";
    let locked = usable && row_locked_until.is_some_and(|t| t > util::now());
    let ok_pwd = if usable && !locked && !password.contains('\0') {
        auth::password_verify(&password, row_hash.as_deref().unwrap_or("")).await
    } else {
        auth::password_verify(&password.replace('\0', ""), auth::DUMMY_HASH).await;
        false
    };

    if !ok_pwd {
        // Only a real, active account whose password was checked moves toward
        // the lock: nobody can lock a pending account by guessing.
        if usable && !locked {
            let now_locked = auth::record_failed_login(ctx.pool(), ctx.cfg(), row_id).await?;
            ctx.audit(
                Some(row_id),
                Some(&email),
                "login_failure",
                false,
                Some(if now_locked {
                    "now_locked"
                } else {
                    "bad_password"
                }),
            )
            .await?;
        } else {
            let detail = if row.is_none() {
                "no_such_user"
            } else if locked {
                "locked"
            } else {
                "inactive_account"
            };
            ctx.audit(
                row.as_ref().map(|_| row_id),
                Some(&email),
                "login_failure",
                false,
                Some(detail),
            )
            .await?;
        }
        ctx.hold_until(ctx.cfg().limits.login_fail_floor_ms).await;
        let mins = ctx.cfg().limits.lock_duration_seconds / 60;
        let by_mail = if mailer::enabled(ctx.cfg()) {
            " signing in by email still works."
        } else {
            " the server's admin can make you a reset code."
        };
        return Err(err(
            401,
            "invalid_credentials",
            &format!(
                "Wrong email or password. After several wrong tries, password sign-in pauses for {mins} minutes;{by_mail}"
            ),
        ));
    }
    let row_hash = row_hash.unwrap_or_default();

    // The sign-in only while the password is still the one just checked: a
    // reset or a suspension that landed during the check signs every device
    // out, and a sign-in made with the old password must not outlive it. (Both
    // lock this row too, so one of the two goes first.)
    let mut tx = ctx.pool().begin().await?;
    let still = sqlx::query("SELECT password_hash, status FROM users WHERE id = ? FOR UPDATE")
        .bind(row_id)
        .fetch_optional(&mut *tx)
        .await?;
    let changed = match &still {
        None => true,
        Some(s) => {
            db::string(s, "status") != "active"
                || !hash_equals(&row_hash, &db::string(s, "password_hash"))
        }
    };
    if changed {
        tx.rollback().await?;
        ctx.audit(
            Some(row_id),
            Some(&email),
            "login_failure",
            false,
            Some("changed_meanwhile"),
        )
        .await?;
        ctx.hold_until(ctx.cfg().limits.login_fail_floor_ms).await;
        return Err(err(401, "invalid_credentials", "Wrong email or password."));
    }
    // A hash made at a lower cost is redone at today's, while the password is at hand.
    if auth::needs_rehash(&row_hash) {
        let new_hash = auth::password_hash(&password).await;
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(new_hash)
            .bind(row_id)
            .execute(&mut *tx)
            .await?;
    }
    let auth_token = issue_token(&mut tx, ctx, row_id).await?;
    tx.commit().await?;
    auth::clear_failed_logins(ctx.pool(), row_id, &ctx.ip).await?;
    ctx.audit(Some(row_id), Some(&email), "login_success", true, None)
        .await?;
    Ok(Reply::ok(json!({"token": auth_token, "email": email})))
}

// ---------------------------------------------------------------------------
// POST /auth/logout  [auth]
// ---------------------------------------------------------------------------
pub async fn logout(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    sqlx::query("DELETE FROM auth_tokens WHERE token_hash = ?")
        .bind(&c.token_hash)
        .execute(ctx.pool())
        .await?;
    ctx.audit(Some(c.user_id), Some(&c.email), "logout", true, None)
        .await?;
    Ok(Reply::ok(json!({"ok": true})))
}

// ---------------------------------------------------------------------------
// POST /auth/delete-account { password }  [auth]
// ---------------------------------------------------------------------------
// The token alone isn't enough: whoever holds a stolen token must not be able
// to delete the account. A wrong password counts as a failed login.
pub async fn delete_account(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    rate_limit::enforce(
        ctx.pool(),
        &format!("delete-account:user:{}", c.user_id),
        5,
        3600,
    )
    .await?;
    rate_limit::enforce(
        ctx.pool(),
        &format!("delete-account:ip:{}", ctx.rl_ip),
        20,
        3600,
    )
    .await?;
    let body = ctx.read_json(4096).await?;
    let given = php::str_of(&body, "password");
    if !auth::confirm_password(ctx.pool(), ctx.cfg(), c.user_id, &given).await? {
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "account_delete_denied",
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
            "Deleting your account needs your account password (password).",
        ));
    }
    account::delete(ctx.pool(), c.user_id).await?;
    // Logged without the address: the account is gone.
    ctx.audit(
        None,
        None,
        "account_deleted",
        true,
        Some(&format!("uid={}", c.user_id)),
    )
    .await?;
    Ok(Reply::ok(json!({"ok": true})))
}

// ---------------------------------------------------------------------------
// POST /auth/request-reset { email }
// ---------------------------------------------------------------------------
// The same answer whether or not the address has an account.
pub async fn request_reset(ctx: &mut Ctx) -> ApiResult {
    let (ip_max, ip_window) = ctx.cfg().limits.rate_ip_request_reset;
    rate_limit::enforce(
        ctx.pool(),
        &format!("reset:ip:{}", ctx.rl_ip),
        ip_max,
        ip_window,
    )
    .await?;
    let answer = json!({"status": "ok", "message": "If that email is registered, a reset code is on its way"});

    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let email = php::trim(&php::str_of(&body, "email").to_ascii_lowercase()).to_string();
    if !util::valid_email(&email) {
        return same_answer(ctx, answer, None).await;
    }
    let (em_max, em_window) = ctx.cfg().limits.rate_email_request_reset;
    rate_limit::enforce(
        ctx.pool(),
        &format!("reset:email:{email}"),
        em_max,
        em_window,
    )
    .await?;

    let row = sqlx::query("SELECT id, status FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(ctx.pool())
        .await?;
    let status = row.as_ref().map(|r| db::string(r, "status"));
    if row.is_none() || status.as_deref() != Some("active") || !mailer::enabled(ctx.cfg()) {
        let detail = match &status {
            None => "no_such_user".to_string(),
            Some(s) if s != "active" => format!("status:{s}"),
            Some(_) => "mail_off".to_string(),
        };
        let uid = row.as_ref().map(|r| db::int(r, "id"));
        ctx.audit(
            uid,
            Some(&email),
            "request_reset_blocked",
            false,
            Some(&detail),
        )
        .await?;
        return same_answer(ctx, answer, None).await;
    }
    let user_id = row.as_ref().map(|r| db::int(r, "id")).unwrap_or(0);
    if !mail_budget_left(ctx, "reset").await? {
        ctx.audit(
            Some(user_id),
            Some(&email),
            "mail_suppressed",
            false,
            Some("reset"),
        )
        .await?;
        return same_answer(ctx, answer, None).await;
    }
    prune_tokens(ctx, user_id, "reset").await?;
    let token = util::random_token(24);
    sqlx::query(r#"INSERT INTO verify_tokens (token_hash, user_id, purpose, expires_at) VALUES (?, ?, "reset", ?)"#)
        .bind(util::hash_token(&token, &ctx.cfg().security.token_pepper))
        .bind(user_id)
        .bind(util::now() + ctx.cfg().limits.reset_token_ttl)
        .execute(ctx.pool())
        .await?;
    ctx.audit(Some(user_id), Some(&email), "request_reset", true, None)
        .await?;
    let (state, ip) = (ctx.state.clone(), ctx.ip.clone());
    let job = async move {
        let cfg = state.config.clone();
        let pool = state.pool.clone();
        let send = {
            let (cfg, pool, email, token, ip) = (
                cfg.clone(),
                pool.clone(),
                email.clone(),
                token.clone(),
                ip.clone(),
            );
            async move { mailer::send_reset(&pool, &cfg, &email, &token, &ip).await }
        };
        if let Err(e) = send_account_mail(state, ip, "reset", user_id, email, send).await {
            eprintln!("[submarine] {e}");
        }
    };
    same_answer(ctx, answer, Some(Box::pin(job))).await
}

// ---------------------------------------------------------------------------
// POST /auth/reset-with-token { reset_token, password }
// ---------------------------------------------------------------------------
// A new password ends every sign-in of the account and the lock.
pub async fn reset_with_token(ctx: &mut Ctx) -> ApiResult {
    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let token = php::trim(&php::str_of(&body, "reset_token")).to_string();
    let password = php::str_of(&body, "password");
    let pw_min = ctx.cfg().limits.password_min_length;
    if token.is_empty() || token.len() > 128 {
        return Err(err(
            400,
            "invalid_input",
            &format!("reset_token + password (>= {pw_min} chars) required"),
        ));
    }
    if let Some(bad) = util::password_problem(&password, pw_min) {
        return Err(err(400, "invalid_input", &bad));
    }

    let token_hash = util::hash_token(&token, &ctx.cfg().security.token_pepper);
    let row = sqlx::query(
        r#"SELECT v.user_id, v.expires_at, v.used_at, u.email, u.status
               FROM verify_tokens v JOIN users u ON u.id = v.user_id
              WHERE v.token_hash = ? AND v.purpose = "reset""#,
    )
    .bind(&token_hash)
    .fetch_optional(ctx.pool())
    .await?;
    let info = row.as_ref().map(|r| {
        (
            db::int(r, "user_id"),
            db::int(r, "expires_at"),
            db::opt_int(r, "used_at").unwrap_or(0) != 0,
            db::string(r, "email"),
            db::string(r, "status"),
        )
    });
    let Some((uid, _, _, email, status)) = info.clone().filter(|i| !i.2 && i.1 >= util::now())
    else {
        let reason = match &info {
            None => "unknown",
            Some(i) if i.2 => "used",
            Some(_) => "expired",
        };
        ctx.audit(
            info.as_ref().map(|i| i.0),
            info.as_ref().map(|i| i.3.as_str()),
            "reset_failed",
            false,
            Some(reason),
        )
        .await?;
        return Err(err(400, "reset_failed", "Invalid or expired reset code"));
    };
    if status == "banned" {
        return Err(err(403, "account_banned", "Account suspended"));
    }
    if status != "active" {
        ctx.audit(
            Some(uid),
            Some(&email),
            "reset_failed",
            false,
            Some("inactive"),
        )
        .await?;
        return Err(err(400, "reset_failed", "Invalid or expired reset code"));
    }

    let hash = auth::password_hash(&password).await;
    let mut tx = ctx.pool().begin().await?;
    if !consume_token(&mut tx, &token_hash, "reset").await? {
        tx.rollback().await?;
        ctx.audit(Some(uid), Some(&email), "reset_failed", false, Some("used"))
            .await?;
        return Err(err(400, "reset_failed", "Invalid or expired reset code"));
    }
    sqlx::query("UPDATE users SET password_hash = ?, failed_login_count = 0, locked_until = NULL WHERE id = ?")
        .bind(&hash)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    // Every other code of the account goes too: a sign-in code someone
    // else saw must not outlive the new password.
    sqlx::query("DELETE FROM verify_tokens WHERE user_id = ? AND token_hash <> ?")
        .bind(uid)
        .bind(&token_hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM auth_tokens WHERE user_id = ?")
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    let auth_token = issue_token(&mut tx, ctx, uid).await?;
    tx.commit().await?;
    ctx.audit(Some(uid), Some(&email), "reset_password", true, None)
        .await?;
    Ok(Reply::ok(json!({"token": auth_token, "email": email})))
}

// ---------------------------------------------------------------------------
// POST /auth/request-login { email } — a sign-in code by mail.
// ---------------------------------------------------------------------------
// It works while password sign-in is locked: that lock is about guessing a
// password, which this doesn't involve.
pub async fn request_login(ctx: &mut Ctx) -> ApiResult {
    let (ip_max, ip_window) = ctx.cfg().limits.rate_ip_request_login;
    rate_limit::enforce(
        ctx.pool(),
        &format!("loginlink:ip:{}", ctx.rl_ip),
        ip_max,
        ip_window,
    )
    .await?;
    let answer = json!({"status": "ok", "message": "If that email is registered, a sign-in code is on its way"});

    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let email = php::trim(&php::str_of(&body, "email").to_ascii_lowercase()).to_string();
    if !util::valid_email(&email) {
        return same_answer(ctx, answer, None).await;
    }
    let (em_max, em_window) = ctx.cfg().limits.rate_email_request_login;
    rate_limit::enforce(
        ctx.pool(),
        &format!("loginlink:email:{email}"),
        em_max,
        em_window,
    )
    .await?;

    let row = sqlx::query("SELECT id, status FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(ctx.pool())
        .await?;
    let status = row.as_ref().map(|r| db::string(r, "status"));
    if row.is_none() || status.as_deref() != Some("active") || !mailer::enabled(ctx.cfg()) {
        let detail = match &status {
            None => "no_such_user".to_string(),
            Some(s) if s != "active" => format!("status:{s}"),
            Some(_) => "mail_off".to_string(),
        };
        let uid = row.as_ref().map(|r| db::int(r, "id"));
        ctx.audit(
            uid,
            Some(&email),
            "request_login_blocked",
            false,
            Some(&detail),
        )
        .await?;
        return same_answer(ctx, answer, None).await;
    }
    let user_id = row.as_ref().map(|r| db::int(r, "id")).unwrap_or(0);
    if !mail_budget_left(ctx, "login_link").await? {
        ctx.audit(
            Some(user_id),
            Some(&email),
            "mail_suppressed",
            false,
            Some("login_link"),
        )
        .await?;
        return same_answer(ctx, answer, None).await;
    }
    prune_tokens(ctx, user_id, "login").await?;
    let token = util::random_token(24);
    sqlx::query(r#"INSERT INTO verify_tokens (token_hash, user_id, purpose, expires_at) VALUES (?, ?, "login", ?)"#)
        .bind(util::hash_token(&token, &ctx.cfg().security.token_pepper))
        .bind(user_id)
        .bind(util::now() + ctx.cfg().limits.login_token_ttl)
        .execute(ctx.pool())
        .await?;
    ctx.audit(
        Some(user_id),
        Some(&email),
        "request_login_link",
        true,
        None,
    )
    .await?;
    let (state, ip) = (ctx.state.clone(), ctx.ip.clone());
    let job = async move {
        let cfg = state.config.clone();
        let pool = state.pool.clone();
        let send = {
            let (cfg, pool, email, token, ip) = (
                cfg.clone(),
                pool.clone(),
                email.clone(),
                token.clone(),
                ip.clone(),
            );
            async move { mailer::send_login_link(&pool, &cfg, &email, &token, &ip).await }
        };
        if let Err(e) = send_account_mail(state, ip, "login_link", user_id, email, send).await {
            eprintln!("[submarine] {e}");
        }
    };
    same_answer(ctx, answer, Some(Box::pin(job))).await
}

// ---------------------------------------------------------------------------
// POST /auth/login-with-link { login_token }
// ---------------------------------------------------------------------------
// Single use. The mailbox proves who it is, so it also ends a lock.
pub async fn login_with_link(ctx: &mut Ctx) -> ApiResult {
    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let token = php::trim(&php::str_of(&body, "login_token")).to_string();
    if token.is_empty() || token.len() > 128 {
        return Err(err(400, "invalid_input", "login_token required"));
    }
    let token_hash = util::hash_token(&token, &ctx.cfg().security.token_pepper);
    let row = sqlx::query(
        r#"SELECT v.user_id, v.expires_at, v.used_at, u.email, u.status
               FROM verify_tokens v JOIN users u ON u.id = v.user_id
              WHERE v.token_hash = ? AND v.purpose = "login""#,
    )
    .bind(&token_hash)
    .fetch_optional(ctx.pool())
    .await?;
    let info = row.as_ref().map(|r| {
        (
            db::int(r, "user_id"),
            db::int(r, "expires_at"),
            db::opt_int(r, "used_at").unwrap_or(0) != 0,
            db::string(r, "email"),
            db::string(r, "status"),
        )
    });
    let used = info.as_ref().is_some_and(|i| i.2);
    let expired = info.as_ref().is_some_and(|i| i.1 < util::now());
    let Some((user_id, _, _, email, status)) = info.filter(|_| !used && !expired) else {
        let reason = if row.is_none() {
            "unknown"
        } else if used {
            "used"
        } else {
            "expired"
        };
        let (uid, email) = match &row {
            Some(r) => (Some(db::int(r, "user_id")), Some(db::string(r, "email"))),
            None => (None, None),
        };
        ctx.audit(
            uid,
            email.as_deref(),
            "login_link_failed",
            false,
            Some(reason),
        )
        .await?;
        return Err(err(400, "login_failed", "Invalid or expired sign-in code"));
    };
    if status == "banned" {
        return Err(err(403, "account_banned", "Account suspended"));
    }
    if status != "active" {
        ctx.audit(
            Some(user_id),
            Some(&email),
            "login_link_failed",
            false,
            Some("inactive"),
        )
        .await?;
        return Err(err(400, "login_failed", "Invalid or expired sign-in code"));
    }
    let mut tx = ctx.pool().begin().await?;
    if !consume_token(&mut tx, &token_hash, "login").await? {
        tx.rollback().await?;
        ctx.audit(
            Some(user_id),
            Some(&email),
            "login_link_failed",
            false,
            Some("used"),
        )
        .await?;
        return Err(err(400, "login_failed", "Invalid or expired sign-in code"));
    }
    let auth_token = issue_token(&mut tx, ctx, user_id).await?;
    tx.commit().await?;
    auth::clear_failed_logins(ctx.pool(), user_id, &ctx.ip).await?;
    ctx.audit(Some(user_id), Some(&email), "login_link", true, None)
        .await?;
    Ok(Reply::ok(json!({"token": auth_token, "email": email})))
}

#[cfg(test)]
mod tests {
    use super::query_token;

    #[test]
    fn query_token_follows_php_get_rules() {
        assert_eq!(query_token(Some("token=abc")), "abc");
        assert_eq!(query_token(Some("token=a&token=b")), "b");
        assert_eq!(query_token(Some("token=a&token[]=b")), "");
        assert_eq!(query_token(Some("token[]=a&token=b")), "b");
        assert_eq!(query_token(Some("token=abc&token[=x")), "abc");
        assert_eq!(query_token(Some("token=a%2Bb+c")), "a+b c");
        assert_eq!(query_token(None), "");
    }
}

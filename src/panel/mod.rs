//! The web admin panel (admin-panel.php). On only when admin.password_hash is set, at
//! base_path + admin.path. Everything it does can also be done with
//! `submarine-sync-server admin`.
//!
//! What it shows: account emails, status, dates, how many profiles and bytes each account
//! holds, and totals. Never a record's contents: they are encrypted on the devices, and the
//! keys never reach the server.
//!
//! Security:
//!   - HTTPS only (directly, or from a trusted proxy that says so). Plain http from a
//!     browser on this machine only when admin.allow_http_local is on, and never for a
//!     request that came through a proxy.
//!   - Sign-in tries are counted before the check: past 5 per address in 15 minutes, or 50
//!     in an hour in all, the password isn't checked at all for a while.
//!   - A session is a random cookie (HttpOnly, SameSite=Strict; on HTTPS also Secure, with
//!     the __Host- prefix, or __Secure- and the panel's path under a base path); only an
//!     HMAC of it is stored (session.rs).
//!   - Every action is a POST with the session's CSRF token, compared in constant time.
//!     Every action is written to the event log.
//!   - No script at all; the Content-Security-Policy allows only this page's own style, by
//!     nonce.

pub mod html;
pub mod session;

use crate::admin::{Admin, AdminError};
use crate::http::pipeline::{Ctx, db_error_reply};
use crate::http::response::{ApiError, ApiResult, Reply, err};
use crate::http::vars::{self, Var, Vars};
use crate::{audit, auth, php, rate_limit, util};
use axum::http::Method;
use html::CodeBox;
use session::Cookie;

const PAGE_SIZE: i64 = 50;

/// A request that carries any of these came through a proxy (cloudflared, Apache's
/// ProxyPass, nginx with the README's proxy_set_header lines), so it never counts as local.
const PROXY_HEADERS: [&str; 8] = [
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "forwarded",
    "x-real-ip",
    "cf-connecting-ip",
    "x-forwarded-server",
    "via",
];

/// strtolower(preg_replace('/:\d+$/', '', $_SERVER['HTTP_HOST'])).
pub fn host_name(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    match h.rfind(':') {
        Some(i) if i + 1 < h.len() && h[i + 1..].bytes().all(|b| b.is_ascii_digit()) => {
            h[..i].to_string()
        }
        _ => h,
    }
}

/// Plain http is allowed only when the operator switched it on, and only for a browser on
/// this machine. Both must say so: the browser was given a loopback name (http://localhost...,
/// also through an SSH tunnel), and the connection comes from this machine (loopback; in the
/// Docker image, from the host, whose connections to the published port arrive from the
/// container's gateway). The name alone can be made up by anyone who reaches the port; the
/// address alone is also what a reverse proxy on this machine has.
pub fn is_local(
    allow_http_local: bool,
    proxied: bool,
    remote: &str,
    gateway: Option<&str>,
    host_header: &str,
) -> bool {
    let from_here =
        remote == "127.0.0.1" || remote == "::1" || (!remote.is_empty() && gateway == Some(remote));
    allow_http_local
        && !proxied
        && from_here
        && matches!(
            host_name(host_header).as_str(),
            "localhost" | "127.0.0.1" | "[::1]"
        )
}

/// What every answer of the panel carries: the CSP nonce, and whether HSTS goes out.
struct Out {
    nonce: String,
    https: bool,
}

impl Out {
    fn page(&self, status: u16, title: &str, body: &str) -> Reply {
        Reply::html(
            status,
            html::admin_page(title, body, &self.nonce),
            &self.nonce,
            self.https,
        )
    }

    /// admin_redirect(): 303, the panel's headers, no body.
    fn redirect(&self, to: &str) -> Reply {
        Reply::html(303, String::new(), &self.nonce, self.https).header("location", to)
    }
}

/// An error of the admin actions where PHP has no catch for it: through api.php's.
fn uncaught(e: AdminError) -> ApiError {
    match e {
        AdminError::Db(e) => ApiError::Db(e),
        AdminError::Invalid(m) => {
            eprintln!("[submarine] {m}");
            err(500, "internal", "Internal server error")
        }
        AdminError::Internal(m) => {
            eprintln!("[submarine] {m}");
            err(500, "internal", "Internal server error")
        }
    }
}

/// The panel runs where api.php requires admin-panel.php: inside its try. A database error
/// (or any other) is answered as JSON, as anywhere else (api.php:794-808).
pub async fn handle(ctx: &mut Ctx) -> ApiResult {
    let reply = match run(ctx).await {
        Ok(r) => return Ok(r),
        Err(ApiError::Reply(r)) => r,
        Err(ApiError::Db(e)) => db_error_reply(&e),
    };
    // sendError replaces the panel's headers of the same names; X-Robots-Tag stays.
    Ok(reply.header("x-robots-tag", "noindex, nofollow"))
}

async fn run(ctx: &mut Ctx) -> ApiResult {
    let cfg = ctx.state.config.clone();
    let pool = ctx.state.pool.clone();
    let panel = format!("{}{}", cfg.base_path, cfg.admin.path);
    let now = util::now();
    let mut resolver = util::Resolver::default();
    let https = util::is_https(
        &ctx.remote,
        ctx.header("x-forwarded-proto").as_deref(),
        &cfg.security.trusted_proxies,
        &mut resolver,
    )
    .await;
    let proxied = PROXY_HEADERS.iter().any(|h| ctx.headers.contains_key(*h));
    let local = is_local(
        cfg.admin.allow_http_local,
        proxied,
        &ctx.remote,
        util::docker_gateway().as_deref(),
        &ctx.header("host").unwrap_or_default(),
    );
    let out = Out {
        nonce: html::nonce(),
        https,
    };

    // HTTPS, or a browser on this machine.
    if !https && !local {
        return Ok(out.page(403, "Admin panel", html::HTTPS_NEEDED));
    }
    if !matches!(ctx.method.as_str(), "GET" | "HEAD" | "POST") {
        return Ok(out
            .page(405, "Admin panel", "<p>Method not allowed.</p>")
            .header("allow", "GET, POST"));
    }
    let post = if ctx.method == Method::POST {
        ctx.read_post().await
    } else {
        Vars::default()
    };

    // The session.
    let cookie = Cookie::new(https, &cfg.base_path, &panel);
    let pw_tag = session::pw_tag(&cfg.admin.password_hash);
    let raw = vars::parse_cookies(&ctx.header("cookie").unwrap_or_default())
        .str(cookie.name)
        .to_string();
    let mut found = None;
    if session::is_token(&raw)
        && let Some(row) =
            session::find(&pool, &util::hash_token(&raw, &cfg.security.token_pepper)).await?
    {
        if php::hash_equals(&row.pw_tag, &pw_tag)
            && now - row.seen_at <= session::IDLE_SECONDS
            && now - row.created_at <= session::SESSION_SECONDS
        {
            session::touch(&pool, &row.token_hash, now).await?;
            found = Some(row);
        } else {
            session::remove(&pool, &row.token_hash).await?;
        }
    }
    let Some(sess) = found else {
        return sign_in(ctx, &out, &cookie, &panel, &pw_tag, &post, now).await;
    };

    // Actions: POST with the CSRF token. Codes are shown once, at once; other actions end in
    // a redirect so a reload never repeats them.
    let admin = Admin::new(&pool, &cfg, audit::Mode::Web, &ctx.ip);
    let query = vars::parse_urlencoded(ctx.query.as_deref().unwrap_or("").as_bytes());
    let q = php::mb_substr(php::trim(query.str("q")), 100);
    let page = match query.get("page") {
        None | Some(Var::Arr) => 1,
        Some(Var::Str(s)) => php::int_from_str(s),
    }
    .clamp(1, 100_000);
    let self_url = html::self_url(&panel, &q, page);

    let mut code_box = None;
    if ctx.method == Method::POST {
        let what = post.str("do");
        if what == "login" {
            return Ok(out.redirect(&panel)); // already signed in (another tab)
        }
        if !php::hash_equals(&sess.csrf, post.str("csrf")) {
            session::set_flash(
                &pool,
                &sess.token_hash,
                "That form was out of date. Try again.",
            )
            .await?;
            return Ok(out.redirect(&self_url));
        }
        let uid_text = post.str("uid");
        let uid = if php::ctype_digit(uid_text) {
            php::int_from_str(uid_text)
        } else {
            0
        };
        if what == "logout" {
            session::remove(&pool, &sess.token_hash).await?;
            ctx.audit(None, None, "admin_logout", true, None).await?;
            return Ok(out.redirect(&panel).header("set-cookie", cookie.clear()));
        }
        match act(&admin, what, uid, &post).await {
            Ok(Done::Code(c)) => code_box = Some(c),
            Ok(Done::Flash(text)) | Err(AdminError::Invalid(text)) => {
                session::set_flash(&pool, &sess.token_hash, &text).await?;
                return Ok(out.redirect(&self_url));
            }
            Err(e) => return Err(uncaught(e)),
        }
    }

    // The page.
    if sess.flash.is_some() {
        session::clear_flash(&pool, &sess.token_hash).await?;
    }
    let totals = admin.totals().await.map_err(uncaught)?;
    let total = admin.count(&q).await.map_err(uncaught)?;
    let pages = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = page.min(pages);
    let rows = admin
        .list(&q, PAGE_SIZE, (page - 1) * PAGE_SIZE)
        .await
        .map_err(uncaught)?;
    let body = html::dashboard(&html::Dashboard {
        panel: &panel,
        self_url: &self_url,
        csrf: &sess.csrf,
        q: &q,
        flash: sess.flash.as_deref(),
        code_box: code_box.as_ref(),
        totals: &totals,
        signup_open: cfg.signup == "open",
        total,
        page,
        pages,
        rows: &rows,
        now,
    });
    Ok(out.page(200, "Submarine sync: admin", &body))
}

/// Signing in (admin-panel.php:192-230).
async fn sign_in(
    ctx: &Ctx,
    out: &Out,
    cookie: &Cookie,
    panel: &str,
    pw_tag: &str,
    post: &Vars,
    now: i64,
) -> ApiResult {
    let cfg = ctx.cfg();
    let pool = ctx.pool();
    let mut error = None;
    if ctx.method == Method::POST && post.str("do") == "login" {
        // Counted first, decided on the count: parallel tries can't all pass a check that
        // runs before any of them is counted.
        let ip_bucket = format!("admin:login:ip:{}", ctx.rl_ip);
        let ip_tries = rate_limit::hit(pool, &ip_bucket, 900).await?;
        let all_tries = rate_limit::hit(pool, "admin:login:all", 3600).await?;
        if ip_tries > 5 || all_tries > 50 {
            // Refused at once, with no pause: a pause for every refused try would let a flood
            // of them hold all of the server's workers. Logged once per address and window,
            // not once per try.
            if ip_tries == 6 || all_tries == 51 {
                ctx.audit(None, None, "admin_login", false, Some("rate_limited"))
                    .await?;
            }
            error = Some(html::TOO_MANY_TRIES);
        } else {
            let given = post.str("password");
            if given.len() <= 1024
                && !given.contains('\0')
                && auth::password_verify(given, &cfg.admin.password_hash).await
            {
                rate_limit::reset(pool, &ip_bucket).await?;
                let token = util::random_token(32);
                session::create(
                    pool,
                    &util::hash_token(&token, &cfg.security.token_pepper),
                    &util::random_token(32),
                    pw_tag,
                    &php::mb_substr(&ctx.ip, 45),
                    now,
                )
                .await?;
                ctx.audit(None, None, "admin_login", true, None).await?;
                return Ok(out.redirect(panel).header("set-cookie", cookie.set(&token)));
            }
            ctx.audit(None, None, "admin_login", false, Some("bad_password"))
                .await?;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            error = Some("Wrong password.");
        }
    }
    let status = if error.is_some() { 401 } else { 200 };
    Ok(out.page(status, "Submarine sync: admin", &html::login(panel, error)))
}

/// What an action ends in: a code shown on the page, or a message on the next one.
enum Done {
    Code(CodeBox),
    Flash(String),
}

/// The switch of admin-panel.php:260-301 (logout is handled before it).
async fn act(admin: &Admin<'_>, what: &str, uid: i64, post: &Vars) -> Result<Done, AdminError> {
    let no_such = || AdminError::Invalid("There is no such account.".to_string());
    match what {
        "invite" => {
            let r = admin.invite(post.str("email")).await?;
            Ok(Done::Code(CodeBox {
                title: format!("Invitation for {}", r.email),
                code: r.code,
                ttl: r.ttl,
                how: html::INVITE_HOW,
            }))
        }
        "reset" => {
            let u = admin.by_id(uid).await?.ok_or_else(no_such)?;
            let r = admin.reset_code(&u.email).await?;
            Ok(Done::Code(CodeBox {
                title: format!("Reset code for {}", r.email),
                code: r.code,
                ttl: r.ttl,
                how: html::RESET_HOW,
            }))
        }
        "suspend" => {
            admin.suspend(uid).await?;
            let email = admin.by_id(uid).await?.map(|u| u.email).unwrap_or_default();
            Ok(Done::Flash(format!(
                "Suspended {email} and signed it out everywhere."
            )))
        }
        "unsuspend" => {
            admin.unsuspend(uid).await?;
            let who = admin
                .by_id(uid)
                .await?
                .map(|u| u.email)
                .unwrap_or_else(|| "The account".to_string());
            Ok(Done::Flash(format!("{who} can sign in again.")))
        }
        "signout" => {
            let n = admin.sign_out(uid).await?;
            Ok(Done::Flash(format!(
                "Signed out of {n} device{}.",
                if n == 1 { "" } else { "s" }
            )))
        }
        "delete" => {
            let u = admin.by_id(uid).await?.ok_or_else(no_such)?;
            if !php::hash_equals(
                &u.email.to_ascii_lowercase(),
                &php::trim(post.str("confirm")).to_ascii_lowercase(),
            ) {
                return Err(AdminError::Invalid(
                    "Not deleted: type the account's email exactly to confirm.".to_string(),
                ));
            }
            admin.delete(uid).await?;
            Ok(Done::Flash(format!(
                "Deleted {} and everything it held.",
                u.email
            )))
        }
        _ => Err(AdminError::Invalid("Unknown action.".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_lose_the_port_and_case() {
        assert_eq!(host_name("Example.COM:443"), "example.com");
        assert_eq!(host_name("[::1]"), "[::1]");
        assert_eq!(host_name("[::1]:8080"), "[::1]");
        assert_eq!(host_name("localhost:"), "localhost:");
        assert_eq!(host_name(""), "");
    }

    #[test]
    fn plain_http_only_for_a_browser_on_this_machine() {
        assert!(is_local(true, false, "127.0.0.1", None, "localhost:8080"));
        assert!(is_local(true, false, "::1", None, "[::1]:18120"));
        assert!(is_local(true, false, "127.0.0.1", None, "LOCALHOST"));
        assert!(is_local(true, false, "127.0.0.1", None, "127.0.0.1"));
        // Off unless switched on.
        assert!(!is_local(false, false, "127.0.0.1", None, "localhost"));
        // A request that came through a proxy.
        assert!(!is_local(true, true, "127.0.0.1", None, "localhost"));
        // The name the browser used must be a loopback name.
        assert!(!is_local(
            true,
            false,
            "127.0.0.1",
            None,
            "sync.example.test"
        ));
        // In the Docker image, the host machine arrives from the container's gateway.
        assert!(is_local(
            true,
            false,
            "172.17.0.1",
            Some("172.17.0.1"),
            "localhost"
        ));
        assert!(!is_local(true, false, "172.17.0.1", None, "localhost"));
        assert!(!is_local(true, false, "", Some(""), "localhost"));
        assert!(!is_local(
            true,
            false,
            "203.0.113.9",
            Some("172.17.0.1"),
            "localhost"
        ));
    }
}

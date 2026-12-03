//! `admin <command>`: bin/admin.php and src/lib/Admin.php. Admin tasks from the command line.

use crate::config::Config;
use crate::{account, audit, auth, config, db, php, util};
use sqlx::{MySqlConnection, MySqlPool};
use std::io::{BufRead, IsTerminal, Write};

const USAGE: &str = r#"Usage: submarine-sync-server admin <command> [arguments]

  invite <email>       Make an account and a code the person enters in the app
                       ("Have a verify token?"), then they choose a password.
  reset-code <email>   A code for "Already have a reset token?" in the app.
  list [text]          Accounts, newest first.
  suspend <email>      Stop the account and sign it out everywhere.
  unsuspend <email>    Let it sign in again.
  signout <email>      Sign the account out on every device.
  delete <email>       Delete the account and everything it holds (asks first;
                       --yes to skip the question).
  hash-password        Make the password hash for the web admin panel.
  check                Check the settings and the database.
"#;

/// What stops a command: PHP's `fail()` (and the InvalidArgumentExceptions that go through it),
/// a database error (an uncaught exception there), or a check of this port's own that
/// cannot hold (exit 255 too).
enum Stop {
    Fail(String),
    Db(sqlx::Error),
    Internal(&'static str),
}

impl From<sqlx::Error> for Stop {
    fn from(e: sqlx::Error) -> Self {
        Stop::Db(e)
    }
}

type R<T> = Result<T, Stop>;

fn fail<T>(s: impl Into<String>) -> R<T> {
    Err(Stop::Fail(s.into()))
}

fn out(s: &str) {
    println!("{s}");
}

/// Text from the database, safe to print: no control characters for the terminal to run.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if (c as u32) < 0x20 || c as u32 == 0x7f {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn duration(s: i64) -> String {
    if s % 86400 == 0 {
        return format!("{} day{}", s / 86400, if s == 86400 { "" } else { "s" });
    }
    if s % 3600 == 0 {
        return format!("{} hour{}", s / 3600, if s == 3600 { "" } else { "s" });
    }
    format!("{} minutes", s.div_euclid(60))
}

/// A line typed at the terminal, without showing it when `hidden`.
fn ask(prompt: &str, hidden: bool) -> String {
    let mut o = std::io::stdout();
    let _ = o.write_all(prompt.as_bytes());
    let _ = o.flush();
    let tty = hidden && std::io::stdin().is_terminal();
    let line = if tty {
        let l = rpassword::read_password().unwrap_or_default();
        let _ = o.write_all(b"\n");
        let _ = o.flush();
        l
    } else {
        let mut buf = Vec::new();
        let _ = std::io::stdin().lock().read_until(b'\n', &mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    };
    line.trim_end_matches(['\r', '\n']).to_string()
}

pub async fn run(args: &[String]) -> i32 {
    let mut args: Vec<String> = args.to_vec();
    let cmd = if args.is_empty() {
        String::new()
    } else {
        args.remove(0)
    };
    let mut yes = false;
    args.retain(|a| {
        if a == "--yes" {
            yes = true;
            false
        } else {
            true
        }
    });

    if cmd.is_empty() || cmd == "help" || cmd == "--help" || cmd == "-h" {
        print!("{USAGE}");
        return if cmd.is_empty() { 2 } else { 0 };
    }

    if cmd == "hash-password" {
        let pw = ask("Admin password (12 characters or more): ", true);
        if pw.len() < 12 {
            eprintln!("The password needs 12 characters or more.");
            return 1;
        }
        if pw != ask("Repeat it: ", true) {
            eprintln!("The two do not match.");
            return 1;
        }
        let hash = auth::password_hash(&pw).await;
        out("");
        out("Put this line in your .env file (keep the single quotes):");
        out("");
        out(&format!("SUBMARINE_ADMIN_PASSWORD_HASH='{hash}'"));
        out("");
        out(&format!(
            "or in config.toml:  admin.password_hash = '{hash}'"
        ));
        return 0;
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
    let pool = match db::cli_pool(&config).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let admin = Admin {
        pool: &pool,
        config: &config,
        actor_ip: "cli",
    };
    let code = match command(&admin, &cmd, &args, yes).await {
        Ok(code) => code,
        Err(Stop::Fail(msg)) => {
            eprintln!("{msg}");
            1
        }
        Err(Stop::Db(e)) => {
            eprintln!("Database error: {e}");
            255
        }
        Err(Stop::Internal(msg)) => {
            eprintln!("{msg}");
            255
        }
    };
    pool.close().await;
    code
}

fn need_email(args: &[String]) -> R<String> {
    let e = php::trim(args.first().map(String::as_str).unwrap_or("")).to_string();
    if e.is_empty() {
        return fail("Give the email address.");
    }
    Ok(e)
}

async fn account(admin: &Admin<'_>, email: &str) -> R<Found> {
    match admin.find(email).await? {
        Some(u) => Ok(u),
        None => fail(format!("There is no account for {email}.")),
    }
}

async fn command(admin: &Admin<'_>, cmd: &str, args: &[String], yes: bool) -> R<i32> {
    match cmd {
        "invite" => {
            let r = admin.invite(&need_email(args)?).await?;
            out(&format!(
                "Invitation for {}. Give them this code (it works once, for {}):",
                r.email,
                duration(r.ttl)
            ));
            out("");
            out(&format!("    {}", r.code));
            out("");
            out(
                "In Submarine: Cloud sync > \"Sync server: Change\" to this server > \"Have a verify token? Continue verifying\",",
            );
            out("paste the code, then choose a password.");
        }
        "reset-code" => {
            let r = admin.reset_code(&need_email(args)?).await?;
            out(&format!(
                "Reset code for {} (it works once, for {}):",
                r.email,
                duration(r.ttl)
            ));
            out("");
            out(&format!("    {}", r.code));
            out("");
            out(
                "In Submarine: Cloud sync > Sign in > \"Forgot password?\" > \"Already have a reset token? Continue\",",
            );
            out(
                "paste the code and choose a new password. Every device of the account is signed out.",
            );
        }
        "list" => {
            let q = args.first().map(String::as_str).unwrap_or("");
            let rows = admin.list(q, 500, 0).await?;
            if rows.is_empty() {
                out("No accounts.");
                return Ok(0);
            }
            println!(
                "{} {} {} {} {} {:>8} {:>10}",
                pad("id", 6),
                pad("email", 40),
                pad("status", 9),
                pad("created", 19),
                pad("last seen (UTC)", 16),
                "profiles",
                "storage"
            );
            for u in &rows {
                let seen = u.last_seen.unwrap_or(0).max(u.last_login.unwrap_or(0));
                let status = if u.status == "banned" {
                    "suspended"
                } else {
                    u.status.as_str()
                };
                let when = if seen != 0 {
                    chrono::DateTime::from_timestamp(seen, 0)
                        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_default()
                } else {
                    "-".to_string()
                };
                println!(
                    "{} {} {} {} {} {:>8} {:>10}",
                    pad(&u.id.to_string(), 6),
                    pad(&strimwidth(&clean(&u.email), 40), 40),
                    pad(status, 9),
                    pad(&u.created, 19),
                    pad(&when, 16),
                    u.profiles,
                    format!("{} KB", number_format_kb(u.bytes))
                );
            }
            let total = admin.count(q).await?;
            if total > rows.len() as i64 {
                out(&format!("... and {} more.", total - rows.len() as i64));
            }
        }
        "suspend" => {
            let u = account(admin, &need_email(args)?).await?;
            admin.suspend(u.id).await?;
            out(&format!(
                "Suspended {} and signed it out everywhere.",
                clean(&u.email)
            ));
        }
        "unsuspend" => {
            let u = account(admin, &need_email(args)?).await?;
            admin.unsuspend(u.id).await?;
            out(&format!("{} can sign in again.", clean(&u.email)));
        }
        "signout" => {
            let u = account(admin, &need_email(args)?).await?;
            let n = admin.sign_out(u.id).await?;
            out(&format!(
                "Signed {} out ({n} device{}).",
                clean(&u.email),
                if n == 1 { "" } else { "s" }
            ));
        }
        "delete" => {
            let u = account(admin, &need_email(args)?).await?;
            if !yes {
                let typed = ask(
                    &format!(
                        "This deletes {} and everything it holds on this server, for good.\nType the email again to go on: ",
                        clean(&u.email)
                    ),
                    false,
                );
                if !php::trim(&typed).eq_ignore_ascii_case(&u.email) {
                    return fail("Not deleted.");
                }
            }
            admin.delete(u.id).await?;
            out(&format!("Deleted {}.", clean(&u.email)));
        }
        "check" => check(admin).await?,
        _ => {
            eprint!("Unknown command: {cmd}\n\n{USAGE}");
            return Ok(2);
        }
    }
    Ok(0)
}

async fn check(admin: &Admin<'_>) -> R<()> {
    let (pool, config) = (admin.pool, admin.config);
    out("Settings: OK");
    let tables: Vec<String> = sqlx::query("SHOW TABLES")
        .fetch_all(pool)
        .await?
        .iter()
        .map(|r| db::string(r, 0))
        .collect();
    let want = [
        "users",
        "auth_tokens",
        "verify_tokens",
        "rate_limits",
        "auth_events",
        "sync_records",
        "sync_revs",
        "sync_profiles",
        "user_keys",
        "shared_profiles",
        "profile_members",
        "shared_records",
        "shared_revs",
        "deleted_shares",
        "admin_sessions",
    ];
    let missing: Vec<&str> = want
        .iter()
        .copied()
        .filter(|t| !tables.iter().any(|x| x == t))
        .collect();
    out(&format!(
        "Database: {}",
        if missing.is_empty() {
            "OK".to_string()
        } else {
            format!(
                "tables missing (run submarine-sync-server migrate): {}",
                missing.join(", ")
            )
        }
    ));
    out(&format!(
        "Sign-up: {}",
        if config.signup == "open" {
            "open (anyone, code by mail)"
        } else {
            "by invitation (submarine-sync-server admin invite <email>)"
        }
    ));
    out(&format!(
        "Mail: {}",
        if config.mail.transport == "off" {
            "off".to_string()
        } else {
            format!(
                "{} from {}",
                config.mail.transport, config.mail.from_address
            )
        }
    ));
    out(&format!(
        "Web admin panel: {}",
        if !config.admin.password_hash.is_empty() {
            format!("on, at {}{}", config.base_path, config.admin.path)
        } else {
            "off".to_string()
        }
    ));
    out(&format!(
        "Trusted proxies: {}",
        if !config.security.trusted_proxies.is_empty() {
            format!(
                "{} ({})",
                config.security.trusted_proxies.join(", "),
                config.security.client_ip_header
            )
        } else {
            "none".to_string()
        }
    ));
    // The addresses requests came from lately, as the server sees them
    // (after the trusted-proxy step). Behind a proxy that isn't
    // trusted, nearly everything comes from the proxy's own address.
    let rows = sqlx::query(
        "SELECT SUBSTRING(bucket, 11) AS addr, SUM(hits) AS n FROM rate_limits
                                 WHERE bucket LIKE 'global:ip:%' AND window_start >= ? GROUP BY bucket ORDER BY n DESC LIMIT 5",
    )
    .bind(util::now() - 3600)
    .fetch_all(pool)
    .await?;
    let seen: Vec<(String, String, i64)> = rows
        .iter()
        .map(|r| (db::string(r, 0), db::string(r, 1), db::int(r, 1)))
        .collect();
    if seen.is_empty() {
        out("Client addresses: no requests in the last hour.");
    } else {
        out(&format!(
            "Client addresses in the last hour: {}",
            seen.iter()
                .map(|(a, n, _)| format!("{a} ({n})"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let top = seen[0].0.as_str();
        let total: i64 = seen.iter().map(|s| s.2).sum();
        let stripped = top.strip_suffix("/64").unwrap_or(top);
        let is_private = match util::parse_ip(stripped) {
            Some(ip) => util::is_private_or_reserved(&ip),
            None => true,
        };
        if is_private && seen.len() <= 2 && seen[0].2 as f64 >= 0.8 * total as f64 {
            out(&format!(
                "  Most requests come from {top}. If that is a reverse proxy in front of the server, add it to"
            ));
            out("  SUBMARINE_TRUSTED_PROXIES, or every user shares its rate limits.");
        }
    }
    // The slowest check a failed sign-in can run: the dummy hash at
    // today's cost, or the costliest hash an account still has (it is
    // redone at today's cost at that account's next sign-in).
    let mut costs: Vec<i64> = vec![php::int_from_str(&auth::DUMMY_HASH[4..6])];
    let found = sqlx::query(
        "SELECT DISTINCT SUBSTRING(password_hash, 5, 2) FROM users WHERE password_hash LIKE ?",
    )
    .bind("$2y$%")
    .fetch_all(pool)
    .await?;
    for r in &found {
        let c = db::string(r, 0);
        if !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()) {
            costs.push(php::int_from_str(&c));
        }
    }
    let cost = costs.iter().copied().max().unwrap_or(12).min(14) as u32;
    let ms = tokio::task::spawn_blocking(move || {
        let hash = bcrypt::hash_with_result("measure", cost)
            .map(|h| h.format_for_version(bcrypt::Version::TwoY))
            .unwrap_or_default();
        let t0 = std::time::Instant::now();
        for _ in 0..3 {
            let _ = bcrypt::verify("measure x", &hash);
        }
        (t0.elapsed().as_secs_f64() / 3.0 * 1000.0).round() as i64
    })
    .await
    .unwrap_or(0);
    let floor = config.limits.login_fail_floor_ms as i64;
    let advice = if ms > floor - 200 {
        format!(
            ". RAISE limits.login_fail_floor_ms to about {} ms, or the time of an answer can tell whether an email has an account.",
            (((ms + 300) as f64 / 100.0).ceil() as i64) * 100
        )
    } else {
        ".".to_string()
    };
    out(&format!(
        "Password check (bcrypt cost {cost}): {ms} ms here; failed sign-ins are answered at {floor} ms{advice}"
    ));
    Ok(())
}

/// printf's `%-Ns`: pads by bytes.
fn pad(s: &str, width: usize) -> String {
    let mut o = s.to_string();
    for _ in s.len()..width {
        o.push(' ');
    }
    o
}

/// `mb_strimwidth($s, 0, 40, '…')`: more than `width` characters keep `width - 1` and the mark.
fn strimwidth(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut o: String = s.chars().take(width - 1).collect();
    o.push('…');
    o
}

/// `number_format($bytes / 1024, 1)`: rounded half up, thousands separated by commas.
fn number_format_kb(bytes: i64) -> String {
    let tenths = (bytes * 10 + 512).div_euclid(1024);
    let (whole, frac) = (tenths / 10, tenths % 10);
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{grouped}.{frac}")
}

struct Found {
    id: i64,
    email: String,
    status: String,
}

struct Code {
    code: String,
    ttl: i64,
    email: String,
}

struct Listed {
    id: i64,
    email: String,
    status: String,
    created: String,
    last_login: Option<i64>,
    last_seen: Option<i64>,
    profiles: i64,
    bytes: i64,
}

/// The admin's actions on accounts (Admin.php).
struct Admin<'a> {
    pool: &'a MySqlPool,
    config: &'a Config,
    actor_ip: &'a str,
}

impl Admin<'_> {
    fn norm_email(&self, email: &str) -> R<String> {
        let email = php::trim(email).to_ascii_lowercase();
        if !util::valid_email(&email) {
            return fail("That is not an email address the server takes.");
        }
        Ok(email)
    }

    async fn find(&self, email: &str) -> R<Option<Found>> {
        let row = sqlx::query("SELECT id, email, status FROM users WHERE email = ?")
            .bind(php::trim(email).to_ascii_lowercase())
            .fetch_optional(self.pool)
            .await?;
        Ok(row.map(|r| Found {
            id: db::int(&r, 0),
            email: db::string(&r, 1),
            status: db::string(&r, 2),
        }))
    }

    async fn by_id(&self, id: i64) -> R<Option<Found>> {
        let row = sqlx::query("SELECT id, email, status FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool)
            .await?;
        Ok(row.map(|r| Found {
            id: db::int(&r, 0),
            email: db::string(&r, 1),
            status: db::string(&r, 2),
        }))
    }

    async fn new_code(
        &self,
        conn: &mut MySqlConnection,
        uid: i64,
        purpose: &str,
        ttl: i64,
    ) -> R<String> {
        let code = util::random_token(24);
        sqlx::query("INSERT INTO verify_tokens (token_hash, user_id, purpose, expires_at) VALUES (?, ?, ?, ?)")
            .bind(util::hash_token(&code, &self.config.security.token_pepper))
            .bind(uid)
            .bind(purpose)
            .bind(util::now() + ttl)
            .execute(conn)
            .await?;
        Ok(code)
    }

    /// An invitation: a pending account (made now if needed) and a verify code
    /// for it. The person enters the code in the app ("Have a verify token?"),
    /// then chooses their password. No mail is involved.
    async fn invite(&self, email: &str) -> R<Code> {
        let email = self.norm_email(email)?;
        let ttl = self.config.limits.invite_token_ttl;
        let mut tx = self.pool.begin().await?;
        let (uid, code) = match self.invite_in(&mut tx, &email, ttl).await {
            Ok(v) => {
                tx.commit().await?;
                v
            }
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        };
        self.log(Some(uid), Some(&email), "admin_invite", None)
            .await?;
        Ok(Code { code, ttl, email })
    }

    async fn invite_in(&self, tx: &mut MySqlConnection, email: &str, ttl: i64) -> R<(i64, String)> {
        // The account's row first, made if it isn't there, then its lock
        // (as a sign-up does, src/routes/auth.rs). A SELECT ... FOR UPDATE of an
        // address that isn't there yet locks the gap around it in the
        // email index instead, and invitations for new addresses in the
        // same gap then deadlock on their inserts.
        sqlx::query("INSERT INTO users (email, status) VALUES (?, \"pending\") ON DUPLICATE KEY UPDATE id = id")
            .bind(email)
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query("SELECT id, status FROM users WHERE email = ? FOR UPDATE")
            .bind(email)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(row) = row else {
            return Err(Stop::Internal(
                "invite: the account row is not there after its insert",
            ));
        };
        let status = db::string(&row, 1);
        if status == "active" {
            return fail(format!(
                "{email} already has an account. To let them set a new password, make a reset code."
            ));
        }
        if status == "banned" {
            return fail(format!("{email} is suspended. Unsuspend it first."));
        }
        let uid = db::int(&row, 0);
        // Only the newest invitation works. It is a code of its own kind
        // ("invite"), so a sign-up with the same address (open sign-up)
        // doesn't cancel it. Deleted one by one by their key: a delete by
        // user_id would lock gaps in that index too.
        let old: Vec<String> = sqlx::query(
            "SELECT token_hash FROM verify_tokens WHERE user_id = ? AND purpose = \"invite\"",
        )
        .bind(uid)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|r| db::string(r, 0))
        .collect();
        for h in &old {
            sqlx::query("DELETE FROM verify_tokens WHERE token_hash = ?")
                .bind(h)
                .execute(&mut *tx)
                .await?;
        }
        // A pending account is cleaned up after pending_user_max_age; an
        // invitation starts that time again.
        sqlx::query("UPDATE users SET created_at = NOW() WHERE id = ?")
            .bind(uid)
            .execute(&mut *tx)
            .await?;
        let code = self.new_code(&mut *tx, uid, "invite", ttl).await?;
        Ok((uid, code))
    }

    /// A password reset code for an active account, for when mail is off or
    /// didn't arrive. The person enters it in the app ("Already have a reset
    /// token?") and sets a new password; every device is signed out then.
    async fn reset_code(&self, email: &str) -> R<Code> {
        let email = self.norm_email(email)?;
        let Some(u) = self.find(&email).await? else {
            return fail(format!("There is no account for {email}."));
        };
        if u.status != "active" {
            return fail(format!(
                "{email} is {}: a reset code is only for an active account{}",
                u.status,
                if u.status == "pending" {
                    " (make an invitation instead)."
                } else {
                    "."
                }
            ));
        }
        let ttl = self.config.limits.verify_token_ttl;
        let mut conn = self.pool.acquire().await?;
        let code = self.new_code(&mut conn, u.id, "reset", ttl).await?;
        drop(conn);
        self.log(Some(u.id), Some(&email), "admin_reset_code", None)
            .await?;
        Ok(Code { code, ttl, email })
    }

    /// Stops the account: its sign-ins end, and its unused codes (invitation,
    /// reset, sign-in) are cancelled, so none of them works again after an
    /// unsuspend. Make a new code then if one is needed.
    async fn suspend(&self, uid: i64) -> R<()> {
        let u = self.must_exist(uid).await?;
        sqlx::query("UPDATE users SET status = \"banned\" WHERE id = ?")
            .bind(uid)
            .execute(self.pool)
            .await?;
        sqlx::query("DELETE FROM auth_tokens WHERE user_id = ?")
            .bind(uid)
            .execute(self.pool)
            .await?;
        sqlx::query("DELETE FROM verify_tokens WHERE user_id = ?")
            .bind(uid)
            .execute(self.pool)
            .await?;
        self.log(Some(uid), Some(&u.email), "admin_suspend", None)
            .await
    }

    async fn unsuspend(&self, uid: i64) -> R<()> {
        let u = self.must_exist(uid).await?;
        if u.status != "banned" {
            return fail(format!("{} is not suspended.", u.email));
        }
        // Back to active only with a password; otherwise it was still pending.
        let row = sqlx::query("SELECT password_hash IS NOT NULL FROM users WHERE id = ?")
            .bind(uid)
            .fetch_optional(self.pool)
            .await?;
        let status = if row.map(|r| db::int(&r, 0)).unwrap_or(0) == 1 {
            "active"
        } else {
            "pending"
        };
        sqlx::query("UPDATE users SET status = ? WHERE id = ?")
            .bind(status)
            .bind(uid)
            .execute(self.pool)
            .await?;
        self.log(Some(uid), Some(&u.email), "admin_unsuspend", None)
            .await
    }

    /// Signs the account out on every device, and cancels its unused reset and
    /// sign-in codes (each would make a new sign-in). Returns how many
    /// sign-ins ended.
    async fn sign_out(&self, uid: i64) -> R<u64> {
        let u = self.must_exist(uid).await?;
        sqlx::query(
            "DELETE FROM verify_tokens WHERE user_id = ? AND purpose IN (\"reset\", \"login\")",
        )
        .bind(uid)
        .execute(self.pool)
        .await?;
        let n = sqlx::query("DELETE FROM auth_tokens WHERE user_id = ?")
            .bind(uid)
            .execute(self.pool)
            .await?
            .rows_affected();
        self.log(
            Some(uid),
            Some(&u.email),
            "admin_signout",
            Some(&format!("tokens={n}")),
        )
        .await?;
        Ok(n)
    }

    async fn delete(&self, uid: i64) -> R<String> {
        let u = self.must_exist(uid).await?;
        account::delete(self.pool, uid).await?;
        // Logged without the address: the account is gone.
        self.log(None, None, "admin_delete", Some(&format!("uid={uid}")))
            .await?;
        Ok(u.email)
    }

    async fn must_exist(&self, uid: i64) -> R<Found> {
        let u = if uid > 0 {
            self.by_id(uid).await?
        } else {
            None
        };
        match u {
            Some(u) => Ok(u),
            None => fail("There is no such account."),
        }
    }

    async fn log(
        &self,
        uid: Option<i64>,
        email: Option<&str>,
        event: &str,
        detail: Option<&str>,
    ) -> R<()> {
        audit::log(
            self.pool,
            audit::Mode::Cli,
            uid,
            email,
            self.actor_ip,
            event,
            true,
            detail,
        )
        .await?;
        Ok(())
    }

    /// Accounts, newest first, with what they hold. `q` filters by a part of the email.
    async fn list(&self, q: &str, limit: i64, offset: i64) -> R<Vec<Listed>> {
        let (wher, args) = filter(q);
        let limit = limit.clamp(1, 500);
        let offset = offset.max(0);
        let sql = format!(
            "SELECT id, email, status, created_at, last_login_at FROM users {wher} ORDER BY id DESC LIMIT {limit} OFFSET {offset}"
        );
        let mut st = sqlx::query(sqlx::AssertSqlSafe(sql));
        for a in &args {
            st = st.bind(a);
        }
        let users = st.fetch_all(self.pool).await?;
        if users.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = users.iter().map(|u| db::int(u, 0)).collect();
        let in_list = vec!["?"; ids.len()].join(",");

        let mut store: std::collections::HashMap<i64, (i64, i64)> =
            std::collections::HashMap::new();
        let sql = format!(
            "SELECT user_id, COUNT(DISTINCT profile) AS profiles, COALESCE(SUM(LENGTH(`blob`)), 0) AS hex
               FROM sync_records WHERE user_id IN ({}) GROUP BY user_id",
            in_list
        );
        let mut s = sqlx::query(sqlx::AssertSqlSafe(sql));
        for id in &ids {
            s = s.bind(*id);
        }
        for r in s.fetch_all(self.pool).await? {
            store.insert(db::int(&r, 0), (db::int(&r, 1), db::int(&r, 2) / 2));
        }
        let mut seen: std::collections::HashMap<i64, Option<i64>> =
            std::collections::HashMap::new();
        let sql = format!(
            "SELECT user_id, MAX(last_used_at) AS seen FROM auth_tokens WHERE user_id IN ({}) GROUP BY user_id",
            in_list
        );
        let mut s = sqlx::query(sqlx::AssertSqlSafe(sql));
        for id in &ids {
            s = s.bind(*id);
        }
        for r in s.fetch_all(self.pool).await? {
            seen.insert(db::int(&r, 0), db::opt_int(&r, 1));
        }

        let mut out = Vec::new();
        for u in &users {
            let id = db::int(u, 0);
            out.push(Listed {
                id,
                email: db::string(u, 1),
                status: db::string(u, 2),
                created: db::datetime(u, 3),
                last_login: db::opt_int(u, 4),
                last_seen: seen.get(&id).copied().flatten(),
                profiles: store.get(&id).map(|s| s.0).unwrap_or(0),
                bytes: store.get(&id).map(|s| s.1).unwrap_or(0),
            });
        }
        Ok(out)
    }

    async fn count(&self, q: &str) -> R<i64> {
        let (wher, args) = filter(q);
        let sql = format!("SELECT COUNT(*) FROM users {wher}");
        let mut st = sqlx::query(sqlx::AssertSqlSafe(sql));
        for a in &args {
            st = st.bind(a);
        }
        let row = st.fetch_one(self.pool).await?;
        Ok(db::int(&row, 0))
    }
}

fn filter(q: &str) -> (&'static str, Vec<String>) {
    let q = php::trim(q);
    if q.is_empty() {
        return ("", Vec::new());
    }
    let escaped = php::mb_substr(q, 190)
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    ("WHERE email LIKE ?", vec![format!("%{escaped}%")])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_format_like_php() {
        assert_eq!(number_format_kb(0), "0.0");
        assert_eq!(number_format_kb(256), "0.3");
        assert_eq!(number_format_kb(1536), "1.5");
        assert_eq!(number_format_kb(1024 * 1_234_567), "1,234,567.0");
    }

    #[test]
    fn pads_by_bytes_and_trims_wide_text() {
        assert_eq!(pad("é", 4), "é  ");
        assert_eq!(
            strimwidth(&"a".repeat(41), 40),
            format!("{}…", "a".repeat(39))
        );
        assert_eq!(strimwidth("short", 40), "short");
        assert_eq!(clean("a\x1bb\x7f"), "a?b?");
    }
}

//! `admin <command>`: bin/admin.php. The actions themselves are in crate::admin (Admin.php).

use crate::admin::{Admin, AdminError, Found, R, invalid};
use crate::{audit, auth, config, db, php, util};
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
    let admin = Admin::new(&pool, &config, audit::Mode::Cli, "cli");
    let code = match command(&admin, &cmd, &args, yes).await {
        Ok(code) => code,
        Err(AdminError::Invalid(msg)) => {
            eprintln!("{msg}");
            1
        }
        Err(AdminError::Db(e)) => {
            eprintln!("Database error: {e}");
            255
        }
        Err(AdminError::Internal(msg)) => {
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
        return invalid("Give the email address.");
    }
    Ok(e)
}

async fn account(admin: &Admin<'_>, email: &str) -> R<Found> {
    match admin.find(email).await? {
        Some(u) => Ok(u),
        None => invalid(format!("There is no account for {email}.")),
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
                    return invalid("Not deleted.");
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

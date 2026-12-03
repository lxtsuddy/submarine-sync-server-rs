//! The panel's session (admin-panel.php:155-187): a random cookie; only an HMAC of it is
//! stored. It ends after 30 idle minutes, after 12 hours, or when the password hash changes.

use crate::{db, php};
use sha2::{Digest, Sha256};
use sqlx::mysql::MySqlPool;

pub const IDLE_SECONDS: i64 = 1800;
pub const SESSION_SECONDS: i64 = 43200;

/// The session cookie's name and path for this request.
pub struct Cookie {
    pub name: &'static str,
    pub path: String,
    pub secure: bool,
}

impl Cookie {
    /// At the root, __Host- (Secure, Path=/, no Domain). Under a base path the cookie is kept
    /// to the panel's own path, which __Host- doesn't allow, so it is __Secure- (Secure) with
    /// Path=<the panel>. Plain http (a browser on this machine): no prefix, no Secure.
    pub fn new(https: bool, base_path: &str, panel: &str) -> Self {
        let at_root = base_path.is_empty();
        let name = if !https {
            "submarine_admin"
        } else if at_root {
            "__Host-submarine_admin"
        } else {
            "__Secure-submarine_admin"
        };
        let path = if https && at_root {
            "/".to_string()
        } else {
            panel.to_string()
        };
        Cookie {
            name,
            path,
            secure: https,
        }
    }

    fn secure_attr(&self) -> &'static str {
        if self.secure { "; secure" } else { "" }
    }

    /// setcookie($name, $value, ['expires' => 0, 'path' => ..., 'secure' => ..., 'httponly' =>
    /// true, 'samesite' => 'Strict']) as PHP 8.4 writes it.
    pub fn set(&self, value: &str) -> String {
        format!(
            "{}={}; path={}{}; HttpOnly; SameSite=Strict",
            self.name,
            php::urlencode(value),
            self.path,
            self.secure_attr()
        )
    }

    /// The same with '' and expires 1: PHP writes "deleted" and a date in 1970.
    pub fn clear(&self) -> String {
        format!(
            "{}=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path={}{}; HttpOnly; SameSite=Strict",
            self.name,
            self.path,
            self.secure_attr()
        )
    }
}

/// substr(hash('sha256', $pwHash), 0, 16): a new password hash ends every session.
pub fn pw_tag(pw_hash: &str) -> String {
    hex::encode(Sha256::digest(pw_hash.as_bytes()))[..16].to_string()
}

/// `^[0-9a-f]{64}$`.
pub fn is_token(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A row of admin_sessions.
pub struct Row {
    pub token_hash: String,
    pub csrf: String,
    pub pw_tag: String,
    pub created_at: i64,
    pub seen_at: i64,
    pub flash: Option<String>,
}

pub async fn find(pool: &MySqlPool, token_hash: &str) -> Result<Option<Row>, sqlx::Error> {
    let row = sqlx::query("SELECT token_hash, csrf, pw_tag, created_at, seen_at, flash FROM admin_sessions WHERE token_hash = ?")
        .bind(token_hash)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| Row {
        token_hash: db::string(&r, 0),
        csrf: db::string(&r, 1),
        pw_tag: db::string(&r, 2),
        created_at: db::int(&r, 3),
        seen_at: db::int(&r, 4),
        flash: db::opt_string(&r, 5),
    }))
}

pub async fn touch(pool: &MySqlPool, token_hash: &str, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE admin_sessions SET seen_at = ? WHERE token_hash = ?")
        .bind(now)
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn remove(pool: &MySqlPool, token_hash: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM admin_sessions WHERE token_hash = ?")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn create(
    pool: &MySqlPool,
    token_hash: &str,
    csrf: &str,
    pw_tag: &str,
    ip: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO admin_sessions (token_hash, csrf, pw_tag, ip_address, created_at, seen_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(token_hash)
        .bind(csrf)
        .bind(pw_tag)
        .bind(ip)
        .bind(now)
        .bind(now)
        .execute(pool)
        .await?;
    Ok(())
}

/// $setFlash: shown on the next page, at most 255 characters.
pub async fn set_flash(pool: &MySqlPool, token_hash: &str, text: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE admin_sessions SET flash = ? WHERE token_hash = ?")
        .bind(php::mb_substr(text, 255))
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear_flash(pool: &MySqlPool, token_hash: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE admin_sessions SET flash = NULL WHERE token_hash = ?")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_names_and_paths() {
        let c = Cookie::new(false, "", "/admin");
        assert_eq!(
            (c.name, c.path.as_str(), c.secure),
            ("submarine_admin", "/admin", false)
        );
        let c = Cookie::new(true, "", "/admin");
        assert_eq!(
            (c.name, c.path.as_str(), c.secure),
            ("__Host-submarine_admin", "/", true)
        );
        let c = Cookie::new(true, "/sub", "/sub/manage");
        assert_eq!(
            (c.name, c.path.as_str()),
            ("__Secure-submarine_admin", "/sub/manage")
        );
        let c = Cookie::new(false, "/sub", "/sub/manage");
        assert_eq!(
            (c.name, c.path.as_str()),
            ("submarine_admin", "/sub/manage")
        );
    }

    #[test]
    fn set_cookie_lines_like_php_8_4() {
        // PHP 8.4 setcookie() output, taken from php-cgi in the parity runner image.
        assert_eq!(
            Cookie::new(true, "", "/admin").set("abc"),
            "__Host-submarine_admin=abc; path=/; secure; HttpOnly; SameSite=Strict"
        );
        assert_eq!(
            Cookie::new(false, "", "/manage").clear(),
            "submarine_admin=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/manage; HttpOnly; SameSite=Strict"
        );
        assert_eq!(
            Cookie::new(true, "/sub", "/sub/manage").clear(),
            "__Secure-submarine_admin=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/sub/manage; secure; HttpOnly; SameSite=Strict"
        );
    }

    #[test]
    fn password_tag_and_token_shape() {
        // sha256("x") = 2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881
        assert_eq!(pw_tag("x"), "2d711642b726b044");
        assert!(is_token(&"0123456789abcdef".repeat(4)));
        assert!(!is_token(&"0123456789ABCDEF".repeat(4)));
        assert!(!is_token(&"a".repeat(63)));
        assert!(!is_token(&"a".repeat(65)));
        assert!(!is_token(""));
    }
}

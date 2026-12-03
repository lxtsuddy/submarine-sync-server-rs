//! The admin's actions on accounts (Admin.php), shared by `submarine-sync-server admin`
//! (src/cli/admin.rs) and the web admin panel (src/panel).

use crate::config::Config;
use crate::{account, audit, db, php, util};
use sqlx::{MySqlConnection, MySqlPool};

/// What stops an action: PHP's InvalidArgumentException (a message for the admin), a
/// database error, or a check of this port's own that cannot hold.
#[derive(Debug)]
pub enum AdminError {
    Invalid(String),
    Db(sqlx::Error),
    Internal(&'static str),
}

impl From<sqlx::Error> for AdminError {
    fn from(e: sqlx::Error) -> Self {
        AdminError::Db(e)
    }
}

pub type R<T> = Result<T, AdminError>;

pub fn invalid<T>(s: impl Into<String>) -> R<T> {
    Err(AdminError::Invalid(s.into()))
}

/// Admin.php totals(): accounts by status, profiles, shares, records and bytes stored.
pub struct Totals {
    pub active: i64,
    pub pending: i64,
    pub banned: i64,
    pub profiles: i64,
    pub shares: i64,
    pub records: i64,
    pub bytes: i64,
}

pub struct Found {
    pub id: i64,
    pub email: String,
    pub status: String,
}

pub struct Code {
    pub code: String,
    pub ttl: i64,
    pub email: String,
}

pub struct Listed {
    pub id: i64,
    pub email: String,
    pub status: String,
    pub created: String,
    pub last_login: Option<i64>,
    pub last_seen: Option<i64>,
    pub profiles: i64,
    pub bytes: i64,
}

/// The admin's actions (Admin.php). The command line acts as `(Mode::Cli, "cli")`, the
/// panel as `(Mode::Web, <the client's address>)`.
pub struct Admin<'a> {
    pub pool: &'a MySqlPool,
    pub config: &'a Config,
    mode: audit::Mode,
    actor_ip: &'a str,
}

impl<'a> Admin<'a> {
    pub fn new(
        pool: &'a MySqlPool,
        config: &'a Config,
        mode: audit::Mode,
        actor_ip: &'a str,
    ) -> Self {
        Admin {
            pool,
            config,
            mode,
            actor_ip,
        }
    }

    fn norm_email(&self, email: &str) -> R<String> {
        let email = php::trim(email).to_ascii_lowercase();
        if !util::valid_email(&email) {
            return invalid("That is not an email address the server takes.");
        }
        Ok(email)
    }

    pub async fn find(&self, email: &str) -> R<Option<Found>> {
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

    pub async fn by_id(&self, id: i64) -> R<Option<Found>> {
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
    pub async fn invite(&self, email: &str) -> R<Code> {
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
            return Err(AdminError::Internal(
                "invite: the account row is not there after its insert",
            ));
        };
        let status = db::string(&row, 1);
        if status == "active" {
            return invalid(format!(
                "{email} already has an account. To let them set a new password, make a reset code."
            ));
        }
        if status == "banned" {
            return invalid(format!("{email} is suspended. Unsuspend it first."));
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
    pub async fn reset_code(&self, email: &str) -> R<Code> {
        let email = self.norm_email(email)?;
        let Some(u) = self.find(&email).await? else {
            return invalid(format!("There is no account for {email}."));
        };
        if u.status != "active" {
            return invalid(format!(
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
    pub async fn suspend(&self, uid: i64) -> R<()> {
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

    pub async fn unsuspend(&self, uid: i64) -> R<()> {
        let u = self.must_exist(uid).await?;
        if u.status != "banned" {
            return invalid(format!("{} is not suspended.", u.email));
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
    pub async fn sign_out(&self, uid: i64) -> R<u64> {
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

    pub async fn delete(&self, uid: i64) -> R<String> {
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
            None => invalid("There is no such account."),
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
            self.mode,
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
    pub async fn list(&self, q: &str, limit: i64, offset: i64) -> R<Vec<Listed>> {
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

    pub async fn count(&self, q: &str) -> R<i64> {
        let (wher, args) = filter(q);
        let sql = format!("SELECT COUNT(*) FROM users {wher}");
        let mut st = sqlx::query(sqlx::AssertSqlSafe(sql));
        for a in &args {
            st = st.bind(a);
        }
        let row = st.fetch_one(self.pool).await?;
        Ok(db::int(&row, 0))
    }

    /// Admin.php totals().
    pub async fn totals(&self) -> R<Totals> {
        let mut t = Totals {
            active: 0,
            pending: 0,
            banned: 0,
            profiles: 0,
            shares: 0,
            records: 0,
            bytes: 0,
        };
        for r in sqlx::query("SELECT status, COUNT(*) AS n FROM users GROUP BY status")
            .fetch_all(self.pool)
            .await?
        {
            let n = db::int(&r, 1);
            match db::string(&r, 0).as_str() {
                "active" => t.active = n,
                "pending" => t.pending = n,
                "banned" => t.banned = n,
                _ => {}
            }
        }
        let personal = sqlx::query(
            "SELECT COUNT(*) AS profiles, COALESCE(SUM(hex), 0) AS hex, COALESCE(SUM(n), 0) AS records FROM (
                SELECT COUNT(*) AS n, SUM(LENGTH(`blob`)) AS hex FROM sync_records GROUP BY user_id, profile) t",
        )
        .fetch_one(self.pool)
        .await?;
        let shared = sqlx::query(
            "SELECT (SELECT COUNT(*) FROM shared_profiles) AS shares,
                    (SELECT COALESCE(SUM(LENGTH(`blob`)), 0) FROM shared_records) AS hex,
                    (SELECT COUNT(*) FROM shared_records) AS records",
        )
        .fetch_one(self.pool)
        .await?;
        t.profiles = db::int(&personal, 0);
        t.shares = db::int(&shared, 0);
        t.records = db::int(&personal, 2) + db::int(&shared, 2);
        t.bytes = (db::int(&personal, 1) + db::int(&shared, 1)) / 2;
        Ok(t)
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

//! Delta sync (SyncDelta.php), shared by POST /sync and POST /shares/sync.
//!
//! Every write to a partition's records (a personal profile in sync_records, a
//! share in shared_records) takes the next value of that partition's revision
//! counter (sync_revs / shared_revs), and the row keeps the revision of the
//! write that last changed it. A client that sends the `since_rev` and `epoch`
//! from its last answer gets only the rows changed since then — not the ones
//! it just wrote, but the server's copy of anything it sent that the server
//! already held newer. Clients that don't send them (released apps) get the
//! full answer exactly as before.
//!
//! The counter row is locked (SELECT ... FOR UPDATE) for the whole exchange,
//! so exchanges on one partition run one after another: a revision is never
//! seen before an earlier one has committed. The epoch is random per counter
//! row and changes when the partition is deleted and made again; an answer to
//! a stale epoch, or to a revision past the counter, is a full one marked
//! `full: true`, so the client pushes and pulls everything again.

use crate::{db, php, util};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sqlx::mysql::{MySql, MySqlArguments, MySqlConnection, MySqlPool, MySqlRow};
use sqlx::query::Query;

/// A partition: a personal profile, or a share. Each kind's SQL is written out
/// in full below, with the table and key column names PHP puts into it.
#[derive(Clone)]
pub enum Part {
    User { user_id: i64, profile: String },
    Share { share_id: String },
}

impl Part {
    /// Binds the key values, in the key columns' order.
    fn bind<'q>(&self, q: Query<'q, MySql, MySqlArguments>) -> Query<'q, MySql, MySqlArguments> {
        match self {
            Part::User { user_id, profile } => q.bind(*user_id).bind(profile.clone()),
            Part::Share { share_id } => q.bind(share_id.clone()),
        }
    }

    fn sql_have(&self) -> &'static str {
        match self {
            Part::User { .. } => "SELECT 1 FROM sync_revs WHERE user_id = ? AND profile = ?",
            Part::Share { .. } => "SELECT 1 FROM shared_revs WHERE share_id = ?",
        }
    }

    fn sql_max(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "SELECT COUNT(*), COALESCE(MAX(rev), 0) FROM sync_records WHERE user_id = ? AND profile = ?"
            }
            Part::Share { .. } => {
                "SELECT COUNT(*), COALESCE(MAX(rev), 0) FROM shared_records WHERE share_id = ?"
            }
        }
    }

    fn sql_insert(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "INSERT IGNORE INTO sync_revs (user_id, profile, rev, epoch)
             VALUES (?, ?, ?, ?)"
            }
            Part::Share { .. } => {
                "INSERT IGNORE INTO shared_revs (share_id, rev, epoch)
             VALUES (?, ?, ?)"
            }
        }
    }

    fn sql_open(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "SELECT rev, epoch FROM sync_revs WHERE user_id = ? AND profile = ? FOR UPDATE"
            }
            Part::Share { .. } => {
                "SELECT rev, epoch FROM shared_revs WHERE share_id = ? FOR UPDATE"
            }
        }
    }

    fn sql_finish(&self) -> &'static str {
        match self {
            Part::User { .. } => "UPDATE sync_revs SET rev = ? WHERE user_id = ? AND profile = ?",
            Part::Share { .. } => "UPDATE shared_revs SET rev = ? WHERE share_id = ?",
        }
    }

    fn sql_since(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "SELECT uuid, entity_type, updated_at, deleted, `blob` FROM sync_records WHERE user_id = ? AND profile = ? AND rev > ? ORDER BY rev"
            }
            Part::Share { .. } => {
                "SELECT uuid, entity_type, updated_at, deleted, `blob` FROM shared_records WHERE share_id = ? AND rev > ? ORDER BY rev"
            }
        }
    }

    fn sql_one(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "SELECT uuid, entity_type, updated_at, deleted, `blob` FROM sync_records WHERE user_id = ? AND profile = ? AND uuid = ?"
            }
            Part::Share { .. } => {
                "SELECT uuid, entity_type, updated_at, deleted, `blob` FROM shared_records WHERE share_id = ? AND uuid = ?"
            }
        }
    }

    fn sql_lock_for_delete(&self) -> &'static str {
        match self {
            Part::User { .. } => {
                "SELECT rev FROM sync_revs WHERE user_id = ? AND profile = ? FOR UPDATE"
            }
            Part::Share { .. } => "SELECT rev FROM shared_revs WHERE share_id = ? FOR UPDATE",
        }
    }

    fn sql_forget(&self) -> &'static str {
        match self {
            Part::User { .. } => "DELETE FROM sync_revs WHERE user_id = ? AND profile = ?",
            Part::Share { .. } => "DELETE FROM shared_revs WHERE share_id = ?",
        }
    }
}

/// A record row as the answers send it.
pub struct Rec {
    pub uuid: String,
    pub entity_type: String,
    pub updated_at: String,
    pub deleted: bool,
    pub blob: Option<String>,
}

impl Rec {
    /// A row of `SELECT uuid, entity_type, updated_at, deleted, `blob``.
    pub fn from_row(row: &MySqlRow) -> Rec {
        Rec {
            uuid: db::string(row, "uuid"),
            entity_type: db::string(row, "entity_type"),
            updated_at: db::string(row, "updated_at"),
            deleted: db::int(row, "deleted") != 0,
            blob: db::opt_string(row, "blob"),
        }
    }

    /// `{uuid, entity_type, updated_at, deleted, blob?}`: `blob` only when the row has one.
    pub fn to_json(&self) -> Value {
        let mut rec = Map::new();
        rec.insert("uuid".into(), json!(self.uuid));
        rec.insert("entity_type".into(), json!(self.entity_type));
        rec.insert("updated_at".into(), json!(self.updated_at));
        rec.insert("deleted".into(), json!(self.deleted));
        if let Some(blob) = &self.blob {
            rec.insert("blob".into(), json!(blob));
        }
        Value::Object(rec)
    }
}

/// Make the partition's counter row if it is written to now or already
/// holds records. Called BEFORE the exchange's transaction: an insert and a
/// lock in one transaction could deadlock two first syncs of a partition.
/// A new counter starts at the highest revision the partition's rows carry
/// (0 for rows from before delta sync), so no older row ever looks newer
/// than a cursor it hands out.
///
/// Plain reads only (no INSERT ... SELECT): that would take shared locks on
/// the record rows it reads, and deadlock with an exchange that holds the
/// counter and is writing them.
pub async fn ensure(pool: &MySqlPool, part: &Part, writing: bool) -> Result<(), sqlx::Error> {
    let have = part
        .bind(sqlx::query(part.sql_have()))
        .fetch_optional(pool)
        .await?;
    if have.is_some() {
        return Ok(());
    }
    let max = part
        .bind(sqlx::query(part.sql_max()))
        .fetch_one(pool)
        .await?;
    let (rows, top) = (db::int(&max, 0), db::int(&max, 1));
    if !writing && rows == 0 {
        return Ok(()); // a pull of nothing: no counter for it
    }
    part.bind(sqlx::query(part.sql_insert()))
        .bind(top)
        .bind(util::random_token(8))
        .execute(pool)
        .await?;
    Ok(())
}

pub struct Delta {
    part: Part,
    since_rev: Option<i64>,
    since_epoch: String,
    /// uuid => updated_at of rows this exchange wrote (the client has them).
    written: IndexMap<String, String>,
    /// uuid => updated_at the client sent that the server didn't take.
    kept: IndexMap<String, String>,
    start: i64,
    rev: i64,
    epoch: String,
    exists: bool,
}

/// Inside the transaction: lock the counter and read the client's cursor.
pub async fn open(
    tx: &mut MySqlConnection,
    part: Part,
    body: &Value,
) -> Result<Delta, sqlx::Error> {
    let since = php::field(body, "since_rev");
    let since_rev = match since {
        Some(v) if php::is_int(v) => v.as_i64().filter(|n| *n >= 0),
        _ => None,
    };
    let since_epoch = match php::field(body, "epoch") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let mut d = Delta {
        part,
        since_rev,
        since_epoch,
        written: IndexMap::new(),
        kept: IndexMap::new(),
        start: 0,
        rev: 0,
        epoch: String::new(),
        exists: false,
    };
    let row = d
        .part
        .bind(sqlx::query(d.part.sql_open()))
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(row) = row {
        d.exists = true;
        d.start = db::int(&row, "rev");
        d.rev = d.start;
        d.epoch = db::string(&row, "epoch");
    }
    Ok(d)
}

impl Delta {
    /// The revision for the next write.
    pub fn next_rev(&mut self) -> i64 {
        self.rev += 1;
        self.rev
    }

    /// What came of writing one record the client sent. A write that changed
    /// nothing gives its revision back, so the counter only moves with real
    /// changes (writes run one by one under the lock).
    pub fn noted(&mut self, uuid: &str, updated_at: &str, affected: u64) {
        if affected > 0 {
            self.written
                .insert(uuid.to_string(), updated_at.to_string());
            self.kept.shift_remove(uuid);
        } else {
            self.rev -= 1;
            self.kept.insert(uuid.to_string(), updated_at.to_string());
        }
    }

    /// Store the counter, before the commit.
    pub async fn finish(&self, tx: &mut MySqlConnection) -> Result<(), sqlx::Error> {
        if self.exists && self.rev != self.start {
            self.part
                .bind(sqlx::query(self.part.sql_finish()).bind(self.rev))
                .execute(&mut *tx)
                .await?;
        }
        Ok(())
    }

    /// The client asked for the changes since a revision it may have.
    fn asked(&self) -> bool {
        self.since_rev.is_some()
    }

    /// ...and can have them: same epoch, a revision the counter has reached.
    pub fn is_delta(&self) -> bool {
        self.asked()
            && self.exists
            && hash_equals(&self.epoch, &self.since_epoch)
            && self.since_rev.is_some_and(|s| s <= self.start)
    }

    /// The rows for a delta answer: changed since the client's revision, minus
    /// what this exchange wrote from it, plus the server's copy of what it sent
    /// stale. Only when is_delta().
    pub async fn rows(&self, tx: &mut MySqlConnection) -> Result<Vec<Rec>, sqlx::Error> {
        let since: Vec<MySqlRow> = self
            .part
            .bind(sqlx::query(self.part.sql_since()))
            .bind(self.since_rev)
            .fetch_all(&mut *tx)
            .await?;
        let mut out: IndexMap<String, Rec> = IndexMap::new();
        for r in &since {
            let rec = Rec::from_row(r);
            if self.written.contains_key(&rec.uuid) {
                continue;
            }
            out.insert(rec.uuid.clone(), rec);
        }
        if !self.kept.is_empty() {
            for (uuid, sent) in &self.kept {
                if out.contains_key(uuid) {
                    continue;
                }
                let r = self
                    .part
                    .bind(sqlx::query(self.part.sql_one()))
                    .bind(uuid.clone())
                    .fetch_optional(&mut *tx)
                    .await?;
                if let Some(r) = r {
                    let rec = Rec::from_row(&r);
                    if rec.updated_at > *sent {
                        out.insert(uuid.clone(), rec);
                    }
                }
            }
        }
        Ok(out.into_values().collect())
    }

    /// What the answer adds: the cursor, and `full` when a delta wasn't possible.
    pub fn meta(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if self.exists {
            m.insert("rev".into(), json!(self.rev));
            m.insert("epoch".into(), json!(self.epoch));
        }
        if self.asked() && !self.is_delta() {
            m.insert("full".into(), json!(true));
        }
        m
    }
}

/// PHP hash_equals on two strings.
fn hash_equals(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Deleting a partition: inside its transaction, first lock the counter
/// (exchanges lock it first too, so the two can't deadlock), and at the end
/// drop it, so the partition's next counter has a new epoch and every
/// client starts over. No counter table yet (a database that never ran a
/// delta exchange): nothing to do.
pub async fn lock_for_delete(tx: &mut MySqlConnection, part: &Part) -> Result<(), sqlx::Error> {
    tolerate_missing(
        part.bind(sqlx::query(part.sql_lock_for_delete()))
            .execute(&mut *tx)
            .await
            .map(|_| ()),
    )
}

pub async fn forget(tx: &mut MySqlConnection, part: &Part) -> Result<(), sqlx::Error> {
    tolerate_missing(
        part.bind(sqlx::query(part.sql_forget()))
            .execute(&mut *tx)
            .await
            .map(|_| ()),
    )
}

fn tolerate_missing(r: Result<(), sqlx::Error>) -> Result<(), sqlx::Error> {
    match r {
        Err(e) if db::sqlstate(&e).as_deref() != Some("42S02") => Err(e),
        _ => Ok(()),
    }
}

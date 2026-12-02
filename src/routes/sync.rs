//! Sync routes: GET /sync/profiles and POST /sync/delete (api.php:723-780), and
//! POST /sync (src/sync.php).

use crate::http::pipeline::Ctx;
use crate::http::response::{ApiResult, Reply, err};
use crate::sync_delta::{self, Part, Rec};
use crate::{auth, db, php, rate_limit, util};
use regex::Regex;
use serde_json::{Map, Value, json};
use sqlx::mysql::{MySqlConnection, MySqlPool};
use std::sync::LazyLock;

static PROFILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,32}$").unwrap());
static UUID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{1,64}$").unwrap());
static ETYPE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9_]{1,24}$").unwrap());
static HEX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]*$").unwrap());

// ---------------------------------------------------------------------------
// GET /sync/profiles  [auth] — the caller's cloud profiles, for the
// picker on a new device. Names and counts only, never a record's contents.
// ---------------------------------------------------------------------------
pub async fn profiles(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    let (u_max, u_window) = ctx.cfg().limits.rate_user_global;
    rate_limit::enforce(
        ctx.pool(),
        &format!("user:{}:global", c.user_id),
        u_max,
        u_window,
    )
    .await?;

    let rows = sqlx::query(
        "SELECT r.profile                                            AS profile,
                    COALESCE(p.name, r.profile)                          AS name,
                    COUNT(*)                                             AS records,
                    SUM(r.deleted = 0 AND r.entity_type <> 'dek_escrow') AS live_records,
                    MAX(r.updated_at)                                    AS last_updated
               FROM sync_records r
               LEFT JOIN sync_profiles p ON p.user_id = r.user_id AND p.profile = r.profile
              WHERE r.user_id = ?
              GROUP BY r.profile, p.name
              ORDER BY name",
    )
    .bind(c.user_id)
    .fetch_all(ctx.pool())
    .await?;
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "profile": db::string(r, "profile"),
                "name": db::string(r, "name"),
                "records": db::int(r, "records"),
                "live_records": db::int(r, "live_records"),
                "last_updated": db::string(r, "last_updated"),
            })
        })
        .collect();
    ctx.audit(
        Some(c.user_id),
        Some(&c.email),
        "sync_profiles",
        true,
        Some(&format!("count={}", out.len())),
    )
    .await?;
    Ok(Reply::ok(json!({"profiles": out})))
}

// ---------------------------------------------------------------------------
// POST /sync/delete { profile }  [auth] — remove one of the caller's own
// profiles from the server (records, name, revision counter).
// ---------------------------------------------------------------------------
pub async fn delete(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    let (u_max, u_window) = ctx.cfg().limits.rate_user_global;
    rate_limit::enforce(
        ctx.pool(),
        &format!("user:{}:global", c.user_id),
        u_max,
        u_window,
    )
    .await?;

    let max_json = ctx.cfg().limits.max_json_bytes;
    let body = ctx.read_json(max_json).await?;
    let profile = php::str_of(&body, "profile");
    if profile.is_empty() || !PROFILE_RE.is_match(&profile) {
        return Err(err(400, "bad_request", "profile required"));
    }
    let partition = Part::User {
        user_id: c.user_id,
        profile: profile.clone(),
    };
    let mut tx = ctx.pool().begin().await?;
    sync_delta::lock_for_delete(&mut tx, &partition).await?;
    let stmt = sqlx::query("DELETE FROM sync_records WHERE user_id = ? AND profile = ?")
        .bind(c.user_id)
        .bind(&profile)
        .execute(&mut *tx)
        .await?;
    let deleted = stmt.rows_affected();
    sqlx::query("DELETE FROM sync_profiles WHERE user_id = ? AND profile = ?")
        .bind(c.user_id)
        .bind(&profile)
        .execute(&mut *tx)
        .await?;
    sync_delta::forget(&mut tx, &partition).await?;
    tx.commit().await?;
    ctx.audit(
        Some(c.user_id),
        Some(&c.email),
        "sync_delete",
        true,
        Some(&format!("profile={profile} deleted={deleted}")),
    )
    .await?;
    Ok(Reply::ok(json!({"deleted": deleted})))
}

// ---------------------------------------------------------------------------
// POST /sync  [auth] — one profile's records, both ways (src/sync.php).
//
// Body : { "profile": "<partition>", "name": "<label>", "since": "<stamp>",
//          "since_rev": <int>, "epoch": "<hex>",
//          "records": [ {uuid, entity_type, updated_at, deleted, blob?}, ... ] }
// Reply: { "records": [ ... ], "rev": <int>, "epoch": "<hex>", "full"?: true }
//
// The incoming records are merged in (last write wins on `updated_at`), then
// the client gets what changed: since its revision when it sent one (delta
// sync, src/sync_delta.rs), otherwise everything newer than `since`.
//
// `blob` is an encrypted record as hex. The server never decrypts it; it only
// orders records by their plain `updated_at` stamps.
// ---------------------------------------------------------------------------
pub async fn sync(ctx: &mut Ctx) -> ApiResult {
    let c = auth::require_auth(ctx).await?;
    let (u_max, u_window) = ctx.cfg().limits.rate_user_global;
    rate_limit::enforce(
        ctx.pool(),
        &format!("user:{}:global", c.user_id),
        u_max,
        u_window,
    )
    .await?;

    // Record sets go gzipped both ways when the client does that (see Util).
    ctx.enable_compression();
    let body = ctx.read_json(4 * 1024 * 1024).await?;
    let profile = php::trim(&php::str_of(&body, "profile")).to_string();
    let since = php::str_of(&body, "since");
    let empty_list = Value::Array(Vec::new());
    let records = match php::field(&body, "records") {
        None | Some(Value::Null) => &empty_list,
        Some(v) => v,
    };
    // The profile's label for the picker on other devices. A malformed one is
    // dropped rather than failing the sync over it.
    let mut name = php::trim(&php::str_of(&body, "name")).to_string();
    if !name.is_empty() && !PROFILE_RE.is_match(&name) {
        name = String::new();
    }
    if profile.is_empty() || !PROFILE_RE.is_match(&profile) {
        return Err(err(400, "invalid_input", "profile (1-32 chars) required"));
    }
    if !php::is_array(records) {
        return Err(err(400, "invalid_input", "records must be an array"));
    }
    if php::count(records) > 5000 {
        return Err(err(413, "too_many_records", "max 5000 records per sync"));
    }
    let has_records = php::count(records) > 0;

    // Per-account storage: the bytes of all its profiles' records (stored as hex,
    // so LENGTH/2), the number of rows (a deletion has no blob and costs no bytes)
    // and the number of profiles. Checked after the push and before the commit, so
    // a push over a limit stores nothing. A push that doesn't grow the account is
    // always taken, so a full account can delete its way back under.
    let quota_bytes = ctx.cfg().quota.bytes;
    let max_rows = ctx.cfg().quota.records;
    let max_profiles = ctx.cfg().quota.profiles;
    let quota_text = format!("{} MB", php_round_1(quota_bytes as f64 / (1024.0 * 1024.0)));

    let mut is_new = false;
    if has_records {
        // A profile the server doesn't hold yet must fit under the profile cap.
        let known = sqlx::query(
            "SELECT 1 FROM sync_records WHERE user_id = ? AND profile = ?
         UNION ALL SELECT 1 FROM sync_revs WHERE user_id = ? AND profile = ? LIMIT 1",
        )
        .bind(c.user_id)
        .bind(&profile)
        .bind(c.user_id)
        .bind(&profile)
        .fetch_optional(ctx.pool())
        .await?;
        is_new = known.is_none();
        if is_new
            && held_others_with_counters(ctx.pool(), c.user_id, &profile).await? >= max_profiles
        {
            ctx.audit(
                Some(c.user_id),
                Some(&c.email),
                "sync",
                false,
                Some(&format!("profile={profile} too_many_profiles")),
            )
            .await?;
            return Err(err(
                507,
                "quota_exceeded",
                &format!(
                    "Cloud profile limit reached ({max_profiles} per account). Delete a profile from the cloud, then sync again."
                ),
            ));
        }
    }

    // Delta sync: the profile's revision counter, made before the transaction and
    // locked inside it for the whole exchange (src/sync_delta.rs).
    let partition = Part::User {
        user_id: c.user_id,
        profile: profile.clone(),
    };
    sync_delta::ensure(ctx.pool(), &partition, has_records).await?;

    let mut tx = ctx.pool().begin().await?;
    // The account's row first: one exchange per account at a time, so two pushes
    // to different profiles can't both read the usage before either has written
    // and pass the caps together. (Every path that takes more locks takes this
    // one first; src/account.rs does the same.)
    let lock_me = sqlx::query("SELECT id FROM users WHERE id = ? FOR UPDATE")
        .bind(c.user_id)
        .fetch_optional(&mut *tx)
        .await?;
    if lock_me.is_none() {
        // The account was deleted while this request waited: nothing of this
        // exchange stays, the counter row made above included.
        tx.rollback().await?;
        drop_empty_counter(ctx.pool(), c.user_id, &profile).await?;
        return Err(err(401, "invalid_token", "Unknown token"));
    }
    // Under the lock, the cap again, for any profile that holds no records yet:
    // "new" is decided again here, because a counter row alone (made by a push
    // that stored nothing) made it look known above. The others are counted by
    // their records only: pushes running at the same moment have made their
    // counter rows already, before their own transaction.
    if has_records {
        let has_rows =
            sqlx::query("SELECT 1 FROM sync_records WHERE user_id = ? AND profile = ? LIMIT 1")
                .bind(c.user_id)
                .bind(&profile)
                .fetch_optional(&mut *tx)
                .await?;
        is_new = has_rows.is_none();
    }
    if is_new && held_others_by_records(&mut tx, c.user_id, &profile).await? >= max_profiles {
        // Another push made a profile while this one waited. This one's counter
        // row, made above, goes again so it doesn't count as held.
        tx.rollback().await?;
        drop_empty_counter(ctx.pool(), c.user_id, &profile).await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "sync",
            false,
            Some(&format!("profile={profile} too_many_profiles")),
        )
        .await?;
        return Err(err(
            507,
            "quota_exceeded",
            &format!(
                "Cloud profile limit reached ({max_profiles} per account). Delete a profile from the cloud, then sync again."
            ),
        ));
    }
    let mut delta = sync_delta::open(&mut tx, partition, &body).await?;

    let (used_before_n, used_before_hex) = used(&mut tx, c.user_id).await?;

    // Last write wins on updated_at. updated_at is set LAST so every IF() compares
    // with the old value. A row that changes takes this write's revision.
    let mut accepted = 0;
    for r in php::values(records) {
        if !php::is_array(r) {
            continue;
        }
        let uuid = php::str_of(r, "uuid");
        let etype = php::str_of(r, "entity_type");
        let uat = php::str_of(r, "updated_at");
        // \z, not $: a $ also matches before a trailing newline (Rust's $ without
        // the m flag is \z).
        if !UUID_RE.is_match(&uuid) || !ETYPE_RE.is_match(&etype) || !util::valid_sync_stamp(&uat) {
            continue;
        }
        let deleted = !php::empty(php::field(r, "deleted"));
        let blob = match php::field(r, "blob") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v),
        };
        let blob = match blob {
            None => None,
            Some(Value::String(s)) if s.len() <= 2 * 1024 * 1024 && HEX_RE.is_match(s) => {
                Some(s.clone())
            }
            Some(_) => continue,
        };
        let rev = delta.next_rev();
        let up = sqlx::query(
            "INSERT INTO sync_records (user_id, profile, uuid, entity_type, updated_at, deleted, `blob`, rev)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)
     ON DUPLICATE KEY UPDATE
        entity_type = IF(VALUES(updated_at) > updated_at, VALUES(entity_type), entity_type),
        deleted     = IF(VALUES(updated_at) > updated_at, VALUES(deleted), deleted),
        `blob`      = IF(VALUES(updated_at) > updated_at, VALUES(`blob`), `blob`),
        rev         = IF(VALUES(updated_at) > updated_at, VALUES(rev), rev),
        updated_at  = IF(VALUES(updated_at) > updated_at, VALUES(updated_at), updated_at)",
        )
        .bind(c.user_id)
        .bind(&profile)
        .bind(&uuid)
        .bind(&etype)
        .bind(&uat)
        .bind(if deleted { 1i64 } else { 0i64 })
        // A deletion is stored without a blob, even if one came with it.
        .bind(if deleted { None } else { blob })
        .bind(rev)
        .execute(&mut *tx)
        .await?;
        delta.noted(&uuid, &uat, up.rows_affected());
        accepted += 1;
    }

    let (used_after_n, used_after_hex) = used(&mut tx, c.user_id).await?;
    if used_after_n > max_rows && used_after_n > used_before_n {
        tx.rollback().await?;
        drop_empty_counter(ctx.pool(), c.user_id, &profile).await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "sync",
            false,
            Some(&format!("profile={profile} too_many_rows")),
        )
        .await?;
        return Err(err(
            507,
            "quota_exceeded",
            &format!(
                "Cloud record limit reached ({max_rows} per account). Delete a profile from the cloud, then sync again."
            ),
        ));
    }
    if used_after_hex / 2 > quota_bytes && used_after_hex > used_before_hex {
        tx.rollback().await?;
        drop_empty_counter(ctx.pool(), c.user_id, &profile).await?;
        ctx.audit(
            Some(c.user_id),
            Some(&c.email),
            "sync",
            false,
            Some(&format!("profile={profile} quota_exceeded")),
        )
        .await?;
        return Err(err(
            507,
            "quota_exceeded",
            &format!(
                "Cloud storage limit reached ({quota_text} per account). Remove some items, or delete a profile from the cloud, then sync again."
            ),
        ));
    }

    delta.finish(&mut tx).await?;

    let rows: Vec<Rec> = if delta.is_delta() {
        delta.rows(&mut tx).await?
    } else {
        // A client whose delta couldn't be served gets everything, whatever
        // watermark it sent.
        let watermark = if php::field(&body, "since_rev").is_some() {
            String::new()
        } else {
            since
        };
        sqlx::query(
            "SELECT uuid, entity_type, updated_at, deleted, `blob`
           FROM sync_records
          WHERE user_id = ? AND profile = ? AND updated_at > ?
          ORDER BY updated_at",
        )
        .bind(c.user_id)
        .bind(&profile)
        .bind(watermark)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(Rec::from_row)
        .collect()
    };

    let out: Vec<Value> = rows.iter().map(Rec::to_json).collect();

    // The label, for a profile that holds records (a label alone mustn't be a way
    // to add rows without limit).
    if !name.is_empty() {
        sqlx::query(
            "INSERT INTO sync_profiles (user_id, profile, name)
         SELECT ?, ?, ? FROM DUAL
          WHERE EXISTS (SELECT 1 FROM sync_records WHERE user_id = ? AND profile = ?)
         ON DUPLICATE KEY UPDATE name = VALUES(name)",
        )
        .bind(c.user_id)
        .bind(&profile)
        .bind(&name)
        .bind(c.user_id)
        .bind(&profile)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    let detail = format!(
        "profile={profile} push={accepted} pull={}{}",
        out.len(),
        if delta.is_delta() { " delta" } else { "" }
    );
    ctx.audit(Some(c.user_id), Some(&c.email), "sync", true, Some(&detail))
        .await?;
    let mut answer = Map::new();
    answer.insert("records".into(), Value::Array(out));
    answer.extend(delta.meta());
    Ok(Reply::ok(Value::Object(answer)))
}

/// `$usedQ`: the account's rows and the hex length of their blobs.
async fn used(tx: &mut MySqlConnection, user_id: i64) -> Result<(i64, i64), sqlx::Error> {
    let row = sqlx::query("SELECT COUNT(*) AS n, COALESCE(SUM(LENGTH(`blob`)), 0) AS hex FROM sync_records WHERE user_id = ?")
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    Ok((db::int(&row, "n"), db::int(&row, "hex")))
}

/// `$heldOthers(true)`: how many profiles the account holds besides this one,
/// by their records or a revision counter (which any push with records makes,
/// stored or not).
async fn held_others_with_counters(
    pool: &MySqlPool,
    user_id: i64,
    profile: &str,
) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(
        "SELECT COUNT(*) FROM (
            SELECT profile FROM sync_records WHERE user_id = ? AND profile <> ?
            UNION SELECT profile FROM sync_revs WHERE user_id = ? AND profile <> ?
         ) held",
    )
    .bind(user_id)
    .bind(profile)
    .bind(user_id)
    .bind(profile)
    .fetch_one(pool)
    .await?;
    Ok(db::int(&row, 0))
}

/// `$heldOthers(false)`: the same, by records only (inside the transaction).
async fn held_others_by_records(
    tx: &mut MySqlConnection,
    user_id: i64,
    profile: &str,
) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(
        "SELECT COUNT(DISTINCT profile) FROM sync_records WHERE user_id = ? AND profile <> ?",
    )
    .bind(user_id)
    .bind(profile)
    .fetch_one(&mut *tx)
    .await?;
    Ok(db::int(&row, 0))
}

/// After a rollback: the counter row made by `ensure` goes again while the
/// profile has no records, so it doesn't hold a profile slot that no list shows.
async fn drop_empty_counter(
    pool: &MySqlPool,
    user_id: i64,
    profile: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM sync_revs WHERE user_id = ? AND profile = ?
                   AND NOT EXISTS (SELECT 1 FROM sync_records WHERE user_id = ? AND profile = ?)",
    )
    .bind(user_id)
    .bind(profile)
    .bind(user_id)
    .bind(profile)
    .execute(pool)
    .await?;
    Ok(())
}

/// `round($x, 1)` as PHP prints it: `5` for 5.0, `1.5` for 1.5.
pub(crate) fn php_round_1(x: f64) -> String {
    let r = (x * 10.0).round() / 10.0;
    let s = format!("{r}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::php_round_1;
    #[test]
    fn quota_text_numbers() {
        assert_eq!(php_round_1(5.0), "5");
        assert_eq!(php_round_1(1.5), "1.5");
        assert_eq!(php_round_1(1.0 / 1024.0), "0");
        assert_eq!(php_round_1(0.25), "0.3");
    }
}

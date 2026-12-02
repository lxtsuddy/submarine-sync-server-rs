//! Bootstrap::connect: a MySQL session that behaves like PHP's PDO one.

use crate::config::{Config, DbConfig};
use sqlx::mysql::{
    MySqlConnectOptions, MySqlConnection, MySqlPool, MySqlPoolOptions, MySqlRow, MySqlSslMode,
};
use sqlx::{ColumnIndex, Row, TypeInfo, ValueRef};
use std::time::Duration;

/// PDO sets none of sqlx's extras: no found-rows, no extra sql_mode flags,
/// the server's own time zone, no TLS.
pub fn tune(o: MySqlConnectOptions) -> MySqlConnectOptions {
    o.charset("utf8mb4")
        .found_rows(false)
        .pipes_as_concat(false)
        .no_engine_substitution(false)
        .timezone(None::<String>)
        .ssl_mode(MySqlSslMode::Disabled)
}

pub fn connect_options(c: &DbConfig) -> MySqlConnectOptions {
    tune(
        MySqlConnectOptions::new()
            .host(&c.host)
            .port(c.port)
            .database(&c.name)
            .username(&c.user)
            .password(&c.password),
    )
}

/// The queries write text in double quotes ("active"), which ANSI_QUOTES would read as names.
pub async fn fix_sql_mode(conn: &mut MySqlConnection) -> Result<(), sqlx::Error> {
    let mode: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode")
        .fetch_one(&mut *conn)
        .await?;
    let modes: Vec<&str> = mode.split(',').collect();
    let keep: Vec<&str> = modes
        .iter()
        .copied()
        .filter(|m| !m.is_empty() && *m != "ANSI_QUOTES" && *m != "ANSI")
        .collect();
    if keep.len() != modes.len() {
        sqlx::query("SET SESSION sql_mode = ?")
            .bind(keep.join(","))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub fn pool(c: &Config) -> MySqlPool {
    MySqlPoolOptions::new()
        .max_connections(32)
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|conn, _| Box::pin(async move { fix_sql_mode(conn).await }))
        .connect_lazy_with(connect_options(&c.db))
}

/// The command line works on one connection, as PHP's does (GET_LOCK/RELEASE_LOCK need that).
pub async fn cli_pool(c: &Config) -> Result<MySqlPool, sqlx::Error> {
    MySqlPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|conn, _| Box::pin(async move { fix_sql_mode(conn).await }))
        .connect_with(connect_options(&c.db))
        .await
}

pub fn opt_int<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> Option<i64> {
    let raw = row.try_get_raw(i).ok()?;
    if raw.is_null() {
        return None;
    }
    let name = raw.type_info().name().to_string();
    match name.as_str() {
        "BIGINT UNSIGNED" => row.try_get::<u64, _>(i).ok().map(|v| v as i64),
        "INT UNSIGNED" | "MEDIUMINT UNSIGNED" => row.try_get::<u32, _>(i).ok().map(i64::from),
        "SMALLINT UNSIGNED" => row.try_get::<u16, _>(i).ok().map(i64::from),
        "TINYINT UNSIGNED" => row.try_get::<u8, _>(i).ok().map(i64::from),
        "BIGINT" => row.try_get::<i64, _>(i).ok(),
        "INT" | "MEDIUMINT" => row.try_get::<i32, _>(i).ok().map(i64::from),
        "SMALLINT" => row.try_get::<i16, _>(i).ok().map(i64::from),
        "TINYINT" => row.try_get::<i8, _>(i).ok().map(i64::from),
        "BOOLEAN" => row.try_get::<bool, _>(i).ok().map(i64::from),
        _ => row
            .try_get_unchecked::<String, _>(i)
            .ok()
            .map(|s| crate::php::int_from_str(&s)),
    }
}

pub fn int<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> i64 {
    opt_int(row, i).unwrap_or(0)
}

pub fn opt_string<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> Option<String> {
    let raw = row.try_get_raw(i).ok()?;
    if raw.is_null() {
        return None;
    }
    let name = raw.type_info().name().to_string();
    if name.contains("INT") || name == "BOOLEAN" {
        return opt_int(row, i).map(|v| v.to_string());
    }
    row.try_get_unchecked::<String, _>(i).ok()
}

pub fn string<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> String {
    opt_string(row, i).unwrap_or_default()
}

pub fn datetime<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> String {
    row.try_get::<chrono::NaiveDateTime, _>(i)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// The server's error number (errorInfo[1]): 1020, 1205, 1213, ...
pub fn error_number(e: &sqlx::Error) -> Option<u16> {
    e.as_database_error()?
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .map(|d| d.number())
}

/// The SQLSTATE (PDOException::getCode()): "23000", "42S02", "40001", ...
pub fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()?.code().map(|c| c.into_owned())
}

/// The database can't be reached (PHP answers 503 db_unavailable then): PHP maps any
/// connect failure to it, and the server's refusals at connect time arrive as
/// `Error::Database` with 1040 (too many connections), 1044/1045 (access denied),
/// 1049 (unknown database), 1129 (host blocked), 1130 (host not allowed).
pub fn is_unavailable(e: &sqlx::Error) -> bool {
    matches!(
        e,
        sqlx::Error::PoolTimedOut
            | sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolClosed
    ) || matches!(
        error_number(e),
        Some(1040 | 1044 | 1045 | 1049 | 1129 | 1130)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_variants() {
        assert!(is_unavailable(&sqlx::Error::PoolTimedOut));
        assert!(is_unavailable(&sqlx::Error::PoolClosed));
        assert!(is_unavailable(&sqlx::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused
        ))));
        assert!(!is_unavailable(&sqlx::Error::RowNotFound));
        assert!(!is_unavailable(&sqlx::Error::Protocol("x".into())));
    }
}

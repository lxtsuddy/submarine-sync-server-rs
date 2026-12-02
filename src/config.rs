//! Settings: defaults, then config.toml, then the environment (SUBMARINE_*).
//! Port of Config.php. The settings are read once at startup; `problems` lists
//! what is wrong in words an operator can act on, and the server refuses to
//! start until the list is empty. Nothing here prints a secret.

use crate::php;
use crate::util::{filter_validate_email, parse_ip};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::LazyLock;

pub type Env = HashMap<String, String>;

/// Routes of the API. The admin panel's address may not start with one.
pub const API_PREFIXES: [&str; 6] = ["/auth", "/sync", "/keys", "/shares", "/health", "/api"];

/// Headers a trusted proxy may name the client's address in.
pub const CLIENT_IP_HEADERS: [&str; 3] = ["X-Forwarded-For", "X-Real-IP", "CF-Connecting-IP"];

#[derive(Clone, Debug)]
pub struct DbConfig {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub user: String,
    pub password: String,
}

#[derive(Clone, Debug)]
pub struct Security {
    pub token_pepper: String,
    pub trusted_proxies: Vec<String>,
    pub client_ip_header: String,
    pub keys_need_password: bool,
}

#[derive(Clone, Debug)]
pub struct Mail {
    pub transport: String,
    pub from_address: String,
    pub from_name: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: String,
    pub smtp_user: String,
    pub smtp_password: String,
    pub smtp_verify_peer: bool,
    pub per_hour: i64,
}

#[derive(Clone, Debug)]
pub struct Admin {
    pub password_hash: String,
    pub path: String,
    pub allow_http_local: bool,
}

#[derive(Clone, Debug)]
pub struct Quota {
    pub bytes: i64,
    pub records: i64,
    pub profiles: i64,
    pub shares: i64,
    pub share_bytes: i64,
    pub share_records: i64,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_json_bytes: usize,
    pub password_min_length: usize,
    pub rate_ip_global: (i64, i64),
    pub rate_ip_signup: (i64, i64),
    pub rate_ip_login: (i64, i64),
    pub rate_ip_verify: (i64, i64),
    pub rate_ip_request_reset: (i64, i64),
    pub rate_ip_request_login: (i64, i64),
    pub rate_email_signup: (i64, i64),
    pub rate_email_login_attempt: (i64, i64),
    pub rate_email_request_reset: (i64, i64),
    pub rate_email_request_login: (i64, i64),
    pub rate_user_global: (i64, i64),
    pub login_fail_threshold: i64,
    pub lock_duration_seconds: i64,
    pub login_fail_floor_ms: u64,
    pub account_mail_floor_ms: u64,
    pub verify_token_ttl: i64,
    pub invite_token_ttl: i64,
    pub claim_token_ttl: i64,
    pub reset_token_ttl: i64,
    pub login_token_ttl: i64,
    pub pending_user_max_age: i64,
    pub audit_retain_seconds: i64,
    pub audit_anon_retain_seconds: i64,
    pub rate_limit_retain_seconds: i64,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub db: DbConfig,
    pub signup: String,
    pub max_accounts: i64,
    pub base_path: String,
    pub token_ttl_seconds: i64,
    pub security: Security,
    pub mail: Mail,
    pub admin: Admin,
    pub quota: Quota,
    pub limits: Limits,
    pub listen: SocketAddr,
}

/// Every SUBMARINE_* variable of the process environment.
pub fn env_snapshot() -> Env {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| k.starts_with("SUBMARINE_"))
        .collect()
}

/// SUBMARINE_CONFIG_FILE, or config.toml next to the executable.
pub fn config_path(env: &Env) -> PathBuf {
    match env.get("SUBMARINE_CONFIG_FILE") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("config.toml")))
            .unwrap_or_else(|| PathBuf::from("config.toml")),
    }
}

pub fn defaults() -> Value {
    json!({
        "db": {
            "host": "127.0.0.1",
            "port": 3306,
            "name": "submarine",
            "user": "submarine",
            "password": "",
            "charset": "utf8mb4",
        },
        // Who may make an account: 'invite' (the admin makes a code, no mail
        // needed) or 'open' (anyone, with a code sent by mail).
        "signup": "invite",
        // Most accounts sign-up may make (0: no limit). Counts finished
        // accounts (active and suspended), not sign-ups nobody finished;
        // an admin's invitation is never held back by it.
        "max_accounts": 0,
        // The server's address when it is not at the root of its host name,
        // for example '/submarine'. Empty at the root.
        "base_path": "",
        // How long a sign-in lasts on a device.
        "token_ttl_seconds": 90 * 86400,
        "security": {
            // Secret mixed into every stored token hash. 32+ random characters,
            // never changed afterwards (changing it signs everybody out).
            "token_pepper": "",
            // Reverse proxies in front of the server: IP addresses, CIDR ranges
            // or host names. Only a request from one of them may say who the
            // client is, in `client_ip_header`.
            "trusted_proxies": [],
            "client_ip_header": "X-Forwarded-For",
            // Setting up an account's sharing key the first time takes the
            // account password too. Released apps don't send it yet, so
            // this is off by default; see README, Security.
            "keys_need_password": false,
        },
        "mail": {
            // 'off' or 'smtp'.
            "transport": "off",
            "from_address": "",
            "from_name": "Submarine sync",
            "smtp_host": "",
            "smtp_port": 587,
            // 'starttls' (port 587), 'tls' (port 465) or 'none' (a relay on the
            // same machine or network only: the password goes unencrypted).
            "smtp_security": "starttls",
            "smtp_user": "",
            "smtp_password": "",
            "smtp_verify_peer": true,
            // Mails per hour for the whole server, so a flood of sign-up
            // requests can't make it send mail without end.
            "per_hour": 200,
        },
        "admin": {
            // A password hash (submarine-sync-server admin hash-password). Empty:
            // no admin panel. The command line works either way.
            "password_hash": "",
            "path": "/admin",
            // Let a browser on this machine open the panel over plain http
            // (http://localhost...). Off: the panel needs HTTPS.
            "allow_http_local": false,
        },
        // Storage per account and per shared profile.
        "quota": {
            "bytes": 5 * 1024 * 1024,
            "records": 20000,
            "profiles": 100,
            "shares": 50,
            "share_bytes": 5 * 1024 * 1024,
            "share_records": 20000,
        },
        "limits": {
            "max_json_bytes": 65536,
            "password_min_length": 8,
            // [requests, seconds]
            "rate_ip_global": [180, 60],
            "rate_ip_signup": [5, 3600],
            "rate_ip_login": [15, 300],
            "rate_ip_verify": [30, 3600],
            "rate_ip_request_reset": [5, 3600],
            "rate_ip_request_login": [10, 3600],
            "rate_email_signup": [3, 3600],
            "rate_email_login_attempt": [10, 900],
            "rate_email_request_reset": [3, 3600],
            "rate_email_request_login": [5, 3600],
            "rate_user_global": [600, 60],
            "login_fail_threshold": 5,
            "lock_duration_seconds": 900,
            // Every failed sign-in is answered when the request is this old,
            // and every "check your inbox" answer at the second one, so the
            // time an answer takes doesn't tell whether an email has an
            // account. The first must be above one password check on this
            // machine (submarine-sync-server admin check measures it).
            "login_fail_floor_ms": 1000,
            "account_mail_floor_ms": 400,
            // One-time codes.
            "verify_token_ttl": 86400,
            "invite_token_ttl": 7 * 86400,
            "claim_token_ttl": 600,
            "reset_token_ttl": 3600,
            "login_token_ttl": 900,
            // Clean-up (submarine-sync-server cron).
            "pending_user_max_age": 7 * 86400,
            "audit_retain_seconds": 90 * 86400,
            // Failed requests that belong to no account (unknown tokens,
            // codes, emails) are kept a shorter time: anyone can make them.
            "audit_anon_retain_seconds": 7 * 86400,
            "rate_limit_retain_seconds": 7 * 86400,
        },
        "listen": "0.0.0.0:8080",
    })
}

/// Nested merge: maps merge key by key, everything else replaces.
fn merge(base: &mut Value, over: &Value) {
    let Some(over) = over.as_object() else { return };
    for (k, v) in over {
        match (base.get_mut(k), v) {
            (Some(b @ Value::Object(_)), Value::Object(_)) => merge(b, v),
            _ => {
                if let Some(m) = base.as_object_mut() {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

/// `$c[a][b] = v`: a parent that isn't a map becomes an empty one first.
fn set(c: &mut Value, path: &[&str], v: Value) {
    let mut cur = c;
    for (i, k) in path.iter().enumerate() {
        if !cur.is_object() {
            *cur = Value::Object(Map::new());
        }
        let Value::Object(m) = cur else { return };
        if i + 1 == path.len() {
            m.insert((*k).to_string(), v);
            return;
        }
        cur = m
            .entry((*k).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
}

/// Defaults, then the file's text (TOML), then the environment. Err is the
/// TOML parse error.
pub fn load_value(env: &Env, file_text: Option<&str>) -> Result<Value, String> {
    let mut c = defaults();
    if let Some(text) = file_text {
        let user: Value = toml::from_str(text).map_err(|e| e.to_string())?;
        merge(&mut c, &user);
        // A shared profile has the same caps as an account unless set apart.
        if let Some(uq) = user.get("quota").and_then(Value::as_object) {
            if uq.contains_key("bytes") && !uq.contains_key("share_bytes") {
                set(&mut c, &["quota", "share_bytes"], uq["bytes"].clone());
            }
            if uq.contains_key("records") && !uq.contains_key("share_records") {
                set(&mut c, &["quota", "share_records"], uq["records"].clone());
            }
        }
    }
    from_env(&mut c, env);
    Ok(c)
}

/// A variable's value; unset and empty both give None.
fn env_value<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

/// filter_var($v, FILTER_VALIDATE_INT): an optional sign, no leading zeros,
/// surrounding whitespace allowed, and it must fit an i64.
fn filter_validate_int(v: &str) -> Option<i64> {
    static INT_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?(0|[1-9][0-9]*)$").unwrap());
    let t = v.trim_matches([' ', '\t', '\n', '\r', '\x0B']);
    if INT_RE.is_match(t) {
        t.parse().ok()
    } else {
        None
    }
}

fn ctype_digit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `(int) $digits * $factor...` the way PHP does it: a product that doesn't
/// fit an int becomes a float, which no check accepts afterwards.
fn digits_times(digits: &str, factors: &[i64]) -> Value {
    let mut n = php::int_from_str(digits);
    for (i, f) in factors.iter().enumerate() {
        match n.checked_mul(*f) {
            Some(m) => n = m,
            None => {
                let big = factors[i..].iter().fold(n as f64, |a, f| a * *f as f64);
                return serde_json::Number::from_f64(big).map_or(Value::Null, Value::Number);
            }
        }
    }
    json!(n)
}

fn from_env(c: &mut Value, env: &Env) {
    let str_ = |c: &mut Value, name: &str, path: &[&str]| {
        if let Some(v) = env_value(env, name) {
            set(c, path, Value::String(v.to_string()));
        }
    };
    let int = |c: &mut Value, name: &str, path: &[&str]| {
        if let Some(v) = env_value(env, name) {
            set(
                c,
                path,
                filter_validate_int(v).map_or_else(|| Value::String(v.to_string()), |n| json!(n)),
            );
        }
    };
    let bool_ = |c: &mut Value, name: &str, path: &[&str]| {
        if let Some(v) = env_value(env, name) {
            let on = matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
            set(c, path, Value::Bool(on));
        }
    };

    str_(c, "SUBMARINE_DB_HOST", &["db", "host"]);
    int(c, "SUBMARINE_DB_PORT", &["db", "port"]);
    str_(c, "SUBMARINE_DB_NAME", &["db", "name"]);
    str_(c, "SUBMARINE_DB_USER", &["db", "user"]);
    str_(c, "SUBMARINE_DB_PASSWORD", &["db", "password"]);

    str_(c, "SUBMARINE_SIGNUP", &["signup"]);
    int(c, "SUBMARINE_MAX_ACCOUNTS", &["max_accounts"]);
    str_(c, "SUBMARINE_BASE_PATH", &["base_path"]);
    if let Some(days) = env_value(env, "SUBMARINE_TOKEN_TTL_DAYS") {
        let v = if ctype_digit(days) {
            digits_times(days, &[86400])
        } else {
            Value::String(days.to_string())
        };
        set(c, &["token_ttl_seconds"], v);
    }

    str_(c, "SUBMARINE_TOKEN_PEPPER", &["security", "token_pepper"]);
    if let Some(list) = env_value(env, "SUBMARINE_TRUSTED_PROXIES") {
        let items: Vec<Value> = list
            .split(',')
            .map(php::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_string()))
            .collect();
        set(c, &["security", "trusted_proxies"], Value::Array(items));
    }
    str_(
        c,
        "SUBMARINE_CLIENT_IP_HEADER",
        &["security", "client_ip_header"],
    );
    bool_(
        c,
        "SUBMARINE_KEYS_NEED_PASSWORD",
        &["security", "keys_need_password"],
    );

    str_(c, "SUBMARINE_MAIL_TRANSPORT", &["mail", "transport"]);
    str_(c, "SUBMARINE_MAIL_FROM", &["mail", "from_address"]);
    str_(c, "SUBMARINE_MAIL_FROM_NAME", &["mail", "from_name"]);
    str_(c, "SUBMARINE_SMTP_HOST", &["mail", "smtp_host"]);
    int(c, "SUBMARINE_SMTP_PORT", &["mail", "smtp_port"]);
    str_(c, "SUBMARINE_SMTP_SECURITY", &["mail", "smtp_security"]);
    str_(c, "SUBMARINE_SMTP_USER", &["mail", "smtp_user"]);
    str_(c, "SUBMARINE_SMTP_PASSWORD", &["mail", "smtp_password"]);
    bool_(
        c,
        "SUBMARINE_SMTP_VERIFY_PEER",
        &["mail", "smtp_verify_peer"],
    );
    int(c, "SUBMARINE_MAIL_PER_HOUR", &["mail", "per_hour"]);

    str_(
        c,
        "SUBMARINE_ADMIN_PASSWORD_HASH",
        &["admin", "password_hash"],
    );
    str_(c, "SUBMARINE_ADMIN_PATH", &["admin", "path"]);
    bool_(
        c,
        "SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL",
        &["admin", "allow_http_local"],
    );

    if let Some(mb) = env_value(env, "SUBMARINE_QUOTA_MB") {
        let bytes = if ctype_digit(mb) {
            digits_times(mb, &[1024, 1024])
        } else {
            Value::String(mb.to_string())
        };
        set(c, &["quota", "bytes"], bytes.clone());
        set(c, &["quota", "share_bytes"], bytes);
    }
    int(
        c,
        "SUBMARINE_LOGIN_FLOOR_MS",
        &["limits", "login_fail_floor_ms"],
    );
    int(c, "SUBMARINE_QUOTA_RECORDS", &["quota", "records"]);
    int(c, "SUBMARINE_QUOTA_PROFILES", &["quota", "profiles"]);
    int(c, "SUBMARINE_QUOTA_SHARES", &["quota", "shares"]);
    if let Some(rec) = env_value(env, "SUBMARINE_QUOTA_RECORDS") {
        if ctype_digit(rec) {
            set(
                c,
                &["quota", "share_records"],
                json!(php::int_from_str(rec)),
            );
        }
    }
    str_(c, "SUBMARINE_LISTEN", &["listen"]);

    // Normal forms.
    let text = |c: &Value, path: &[&str]| {
        let v = path.iter().fold(c, |v, k| &v[*k]);
        php::to_string(v)
    };
    let s = text(c, &["signup"]);
    set(c, &["signup"], json!(php::trim(&s).to_ascii_lowercase()));
    let s = text(c, &["mail", "transport"]);
    set(
        c,
        &["mail", "transport"],
        json!(php::trim(&s).to_ascii_lowercase()),
    );
    let s = text(c, &["mail", "smtp_security"]);
    set(
        c,
        &["mail", "smtp_security"],
        json!(php::trim(&s).to_ascii_lowercase()),
    );
    let s = text(c, &["mail", "from_name"]);
    set(
        c,
        &["mail", "from_name"],
        json!(s.replace(['\r', '\n', '\0'], "")),
    );
    let s = text(c, &["base_path"]);
    set(
        c,
        &["base_path"],
        json!(php::trim(&s).trim_end_matches('/')),
    );
    let s = text(c, &["admin", "path"]);
    set(
        c,
        &["admin", "path"],
        json!(php::trim(&s).trim_end_matches('/')),
    );
}

/// What a PCRE `$` (no D modifier) lets through: one final newline.
fn without_final_newline(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

static PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(/[A-Za-z0-9._~-]+)+$").unwrap());
static SMTP_HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9.-]{1,253}$").unwrap());
static HOST_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$").unwrap()
});

fn is_path(s: &str) -> bool {
    PATH_RE.is_match(without_final_newline(s))
}

/// An IP address, a CIDR range, or a host name.
pub fn valid_proxy_entry(t: &str) -> bool {
    if parse_ip(t).is_some() {
        return true;
    }
    if let Some((net, bits)) = t.split_once('/') {
        if !ctype_digit(bits) || parse_ip(net).is_none() {
            return false;
        }
        let max = if net.contains(':') { 128 } else { 32 };
        return php::int_from_str(bits) <= max;
    }
    // (?=.{1,253}$) at the start, then the labels.
    let h = without_final_newline(t);
    (1..=253).contains(&h.len()) && HOST_NAME_RE.is_match(h)
}

/// PHP `(array) $v`, as the items a foreach would visit.
fn as_array(v: Option<&Value>) -> Vec<&Value> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(v @ (Value::Array(_) | Value::Object(_))) => php::values(v),
        Some(v) => vec![v],
    }
}

fn is_password_hash(h: &str) -> bool {
    (h.starts_with("$2y$") && h.len() == 60)
        || h.starts_with("$argon2i$")
        || h.starts_with("$argon2id$")
}

fn int_in(v: Option<&Value>, lo: i64, hi: i64) -> bool {
    v.is_some_and(|v| php::is_int(v) && v.as_i64().is_some_and(|n| n >= lo && n <= hi))
}

/// A rate limit: [most requests, seconds], two whole numbers of 1 or more.
fn rate_pair_ok(v: &Value) -> bool {
    match v {
        Value::Array(a) if a.len() == 2 => a
            .iter()
            .all(|x| php::is_int(x) && x.as_i64().is_some_and(|n| n >= 1)),
        _ => false,
    }
}

/// What is wrong with the settings, in plain words. Empty when all is well.
pub fn problems(c: &Value) -> Vec<String> {
    let mut p: Vec<String> = Vec::new();
    let get = |path: &[&str]| -> Option<&Value> { path.iter().try_fold(c, |v, k| v.get(*k)) };
    let text = |path: &[&str]| get(path).map(php::to_string).unwrap_or_default();

    let pepper = text(&["security", "token_pepper"]);
    if pepper.len() < 32 || pepper.to_ascii_lowercase().contains("change") {
        p.push("SUBMARINE_TOKEN_PEPPER (security.token_pepper) must be a random secret of 32 or more characters, for example from: openssl rand -hex 32".into());
    }
    for k in ["host", "name", "user"] {
        if php::trim(&text(&["db", k])).is_empty() {
            p.push(format!(
                "The database {k} is not set (SUBMARINE_DB_{}).",
                k.to_ascii_uppercase()
            ));
        }
    }
    if !int_in(get(&["db", "port"]), 1, 65535) {
        p.push("SUBMARINE_DB_PORT must be a port number.".into());
    }
    let signup = get(&["signup"]).and_then(Value::as_str);
    if !matches!(signup, Some("invite" | "open")) {
        p.push("SUBMARINE_SIGNUP must be 'invite' or 'open'.".into());
    }
    if !int_in(get(&["max_accounts"]), 0, i64::MAX) {
        p.push("SUBMARINE_MAX_ACCOUNTS must be 0 (no limit) or a positive number.".into());
    }
    if !int_in(get(&["token_ttl_seconds"]), 3600, i64::MAX) {
        p.push("SUBMARINE_TOKEN_TTL_DAYS must be a whole number of days, 1 or more.".into());
    }
    let bp = text(&["base_path"]);
    if !bp.is_empty() && !is_path(&bp) {
        p.push("SUBMARINE_BASE_PATH must look like '/submarine' (letters, digits, - _ . ~), or be empty.".into());
    }

    for t in as_array(get(&["security", "trusted_proxies"])) {
        let t = php::to_string(t);
        if !valid_proxy_entry(&t) {
            p.push(format!("SUBMARINE_TRUSTED_PROXIES: '{t}' is not an IP address, a CIDR range or a host name."));
        }
    }
    let header = get(&["security", "client_ip_header"]).and_then(Value::as_str);
    if !header.is_some_and(|h| CLIENT_IP_HEADERS.contains(&h)) {
        p.push(format!(
            "SUBMARINE_CLIENT_IP_HEADER must be one of: {}.",
            CLIENT_IP_HEADERS.join(", ")
        ));
    }

    let transport = get(&["mail", "transport"]).and_then(Value::as_str);
    match transport {
        Some("off") => {}
        Some("smtp") => {
            if !filter_validate_email(&text(&["mail", "from_address"])) {
                p.push("SUBMARINE_MAIL_FROM must be the email address mail is sent from.".into());
            }
            let host = text(&["mail", "smtp_host"]);
            if !SMTP_HOST_RE.is_match(without_final_newline(&host)) {
                p.push(
                    "SUBMARINE_SMTP_HOST must be the mail server's host name or address.".into(),
                );
            }
            if !int_in(get(&["mail", "smtp_port"]), 1, 65535) {
                p.push("SUBMARINE_SMTP_PORT must be a port number.".into());
            }
            let sec = get(&["mail", "smtp_security"]).and_then(Value::as_str);
            if !matches!(sec, Some("starttls" | "tls" | "none")) {
                p.push("SUBMARINE_SMTP_SECURITY must be 'starttls', 'tls' or 'none'.".into());
            }
        }
        _ => p.push("SUBMARINE_MAIL_TRANSPORT must be 'off' or 'smtp'.".into()),
    }
    // 0 or a word here would hold back every account mail without a sound.
    if transport != Some("off") && !int_in(get(&["mail", "per_hour"]), 1, i64::MAX) {
        p.push("SUBMARINE_MAIL_PER_HOUR must be a whole number, 1 or more.".into());
    }
    if signup == Some("open") && transport == Some("off") {
        p.push("SUBMARINE_SIGNUP=open needs mail (SUBMARINE_MAIL_TRANSPORT), or nobody gets their code. Use 'invite' without mail.".into());
    }

    let hash = text(&["admin", "password_hash"]);
    if !hash.is_empty() && !is_password_hash(&hash) {
        p.push("SUBMARINE_ADMIN_PASSWORD_HASH is not a password hash. Make one with: submarine-sync-server admin hash-password".into());
    }
    let ap = text(&["admin", "path"]);
    if !is_path(&ap) {
        p.push("SUBMARINE_ADMIN_PATH must look like '/admin' (letters, digits, - _ . ~).".into());
    } else {
        for pre in API_PREFIXES {
            if ap == pre || ap.starts_with(&format!("{pre}/")) {
                p.push(format!(
                    "SUBMARINE_ADMIN_PATH can't be under {pre}: the API answers there."
                ));
            }
        }
    }

    for k in ["login_fail_floor_ms", "account_mail_floor_ms"] {
        if !int_in(get(&["limits", k]), 100, 10000) {
            p.push(format!(
                "limits.{k} must be a number of milliseconds between 100 and 10000."
            ));
        }
    }
    // Each rate limit is [most requests, window in seconds] (config.toml).
    if let Some(limits) = get(&["limits"]).and_then(Value::as_object) {
        for (k, v) in limits {
            let is_rate = ["rate_ip_", "rate_email_", "rate_user_"]
                .iter()
                .any(|pre| k.starts_with(pre));
            if is_rate && !rate_pair_ok(v) {
                p.push(format!(
                    "limits.{k} must be [most requests, seconds], two whole numbers of 1 or more."
                ));
            }
        }
    }
    for k in [
        "bytes",
        "records",
        "profiles",
        "shares",
        "share_bytes",
        "share_records",
    ] {
        if !int_in(get(&["quota", k]), 1, i64::MAX) {
            p.push(format!("quota.{k} must be a positive whole number."));
        }
    }
    if !get(&["listen"])
        .and_then(Value::as_str)
        .is_some_and(|l| l.parse::<SocketAddr>().is_ok())
    {
        p.push("SUBMARINE_LISTEN must be an address and port, for example 0.0.0.0:8080.".into());
    }
    p
}

/// The settings as typed values. Call it only when `problems` is empty.
pub fn typed(c: &Value) -> Config {
    let get = |path: &[&str]| path.iter().try_fold(c, |v, k| v.get(*k));
    let s = |path: &[&str]| get(path).map(php::to_string).unwrap_or_default();
    let i = |path: &[&str]| php::int_cast(get(path));
    let b = |path: &[&str]| !php::empty(get(path));
    let port = |path: &[&str]| u16::try_from(i(path)).unwrap_or(0);
    let size = |path: &[&str]| usize::try_from(i(path)).unwrap_or(0);
    let ms = |path: &[&str]| u64::try_from(i(path)).unwrap_or(0);
    let pair = |k: &str| {
        let v = get(&["limits", k]);
        let at = |n: usize| php::int_cast(v.and_then(|v| v.get(n)));
        (at(0), at(1))
    };
    let l = |k: &str| i(&["limits", k]);

    Config {
        db: DbConfig {
            host: s(&["db", "host"]),
            port: port(&["db", "port"]),
            name: s(&["db", "name"]),
            user: s(&["db", "user"]),
            password: s(&["db", "password"]),
        },
        signup: s(&["signup"]),
        max_accounts: i(&["max_accounts"]),
        base_path: s(&["base_path"]),
        token_ttl_seconds: i(&["token_ttl_seconds"]),
        security: Security {
            token_pepper: s(&["security", "token_pepper"]),
            trusted_proxies: as_array(get(&["security", "trusted_proxies"]))
                .into_iter()
                .map(php::to_string)
                .collect(),
            client_ip_header: s(&["security", "client_ip_header"]),
            keys_need_password: b(&["security", "keys_need_password"]),
        },
        mail: Mail {
            transport: s(&["mail", "transport"]),
            from_address: s(&["mail", "from_address"]),
            from_name: s(&["mail", "from_name"]),
            smtp_host: s(&["mail", "smtp_host"]),
            smtp_port: port(&["mail", "smtp_port"]),
            smtp_security: s(&["mail", "smtp_security"]),
            smtp_user: s(&["mail", "smtp_user"]),
            smtp_password: s(&["mail", "smtp_password"]),
            smtp_verify_peer: b(&["mail", "smtp_verify_peer"]),
            per_hour: i(&["mail", "per_hour"]),
        },
        admin: Admin {
            password_hash: s(&["admin", "password_hash"]),
            path: s(&["admin", "path"]),
            allow_http_local: b(&["admin", "allow_http_local"]),
        },
        quota: Quota {
            bytes: i(&["quota", "bytes"]),
            records: i(&["quota", "records"]),
            profiles: i(&["quota", "profiles"]),
            shares: i(&["quota", "shares"]),
            share_bytes: i(&["quota", "share_bytes"]),
            share_records: i(&["quota", "share_records"]),
        },
        limits: Limits {
            max_json_bytes: size(&["limits", "max_json_bytes"]),
            password_min_length: size(&["limits", "password_min_length"]),
            rate_ip_global: pair("rate_ip_global"),
            rate_ip_signup: pair("rate_ip_signup"),
            rate_ip_login: pair("rate_ip_login"),
            rate_ip_verify: pair("rate_ip_verify"),
            rate_ip_request_reset: pair("rate_ip_request_reset"),
            rate_ip_request_login: pair("rate_ip_request_login"),
            rate_email_signup: pair("rate_email_signup"),
            rate_email_login_attempt: pair("rate_email_login_attempt"),
            rate_email_request_reset: pair("rate_email_request_reset"),
            rate_email_request_login: pair("rate_email_request_login"),
            rate_user_global: pair("rate_user_global"),
            login_fail_threshold: l("login_fail_threshold"),
            lock_duration_seconds: l("lock_duration_seconds"),
            login_fail_floor_ms: ms(&["limits", "login_fail_floor_ms"]),
            account_mail_floor_ms: ms(&["limits", "account_mail_floor_ms"]),
            verify_token_ttl: l("verify_token_ttl"),
            invite_token_ttl: l("invite_token_ttl"),
            claim_token_ttl: l("claim_token_ttl"),
            reset_token_ttl: l("reset_token_ttl"),
            login_token_ttl: l("login_token_ttl"),
            pending_user_max_age: l("pending_user_max_age"),
            audit_retain_seconds: l("audit_retain_seconds"),
            audit_anon_retain_seconds: l("audit_anon_retain_seconds"),
            rate_limit_retain_seconds: l("rate_limit_retain_seconds"),
        },
        listen: s(&["listen"])
            .parse()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 8080))),
    }
}

/// The settings of this process: the file named by SUBMARINE_CONFIG_FILE (or
/// config.toml next to the executable; a missing file is fine), then the
/// environment. Err lists everything that is wrong.
pub fn load(env: &Env) -> Result<Config, Vec<String>> {
    let path = config_path(env);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(vec![format!("{}: {e}", path.display())]),
    };
    let c =
        load_value(env, text.as_deref()).map_err(|e| vec![format!("{}: {e}", path.display())])?;
    let p = problems(&c);
    if p.is_empty() { Ok(typed(&c)) } else { Err(p) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    fn at<'a>(c: &'a Value, path: &[&str]) -> &'a Value {
        path.iter().fold(c, |v, k| &v[*k])
    }

    #[test]
    fn every_setting_reaches_its_place() {
        let pepper = "ab".repeat(20);
        let cases: Vec<(&str, &str, Vec<&str>, Value)> = vec![
            (
                "SUBMARINE_DB_HOST",
                "db.example",
                vec!["db", "host"],
                json!("db.example"),
            ),
            ("SUBMARINE_DB_PORT", "3307", vec!["db", "port"], json!(3307)),
            ("SUBMARINE_DB_NAME", "n1", vec!["db", "name"], json!("n1")),
            ("SUBMARINE_DB_USER", "u1", vec!["db", "user"], json!("u1")),
            (
                "SUBMARINE_DB_PASSWORD",
                "p1",
                vec!["db", "password"],
                json!("p1"),
            ),
            (
                "SUBMARINE_TOKEN_PEPPER",
                &pepper,
                vec!["security", "token_pepper"],
                json!(pepper),
            ),
            ("SUBMARINE_SIGNUP", "open", vec!["signup"], json!("open")),
            (
                "SUBMARINE_MAX_ACCOUNTS",
                "12",
                vec!["max_accounts"],
                json!(12),
            ),
            (
                "SUBMARINE_BASE_PATH",
                "/sub/",
                vec!["base_path"],
                json!("/sub"),
            ),
            (
                "SUBMARINE_TRUSTED_PROXIES",
                "10.0.0.1, caddy",
                vec!["security", "trusted_proxies"],
                json!(["10.0.0.1", "caddy"]),
            ),
            (
                "SUBMARINE_CLIENT_IP_HEADER",
                "X-Real-IP",
                vec!["security", "client_ip_header"],
                json!("X-Real-IP"),
            ),
            (
                "SUBMARINE_KEYS_NEED_PASSWORD",
                "1",
                vec!["security", "keys_need_password"],
                json!(true),
            ),
            (
                "SUBMARINE_MAIL_TRANSPORT",
                "smtp",
                vec!["mail", "transport"],
                json!("smtp"),
            ),
            (
                "SUBMARINE_MAIL_FROM",
                "a@b.example",
                vec!["mail", "from_address"],
                json!("a@b.example"),
            ),
            (
                "SUBMARINE_MAIL_FROM_NAME",
                "Name\r\nX: y",
                vec!["mail", "from_name"],
                json!("NameX: y"),
            ),
            (
                "SUBMARINE_SMTP_HOST",
                "smtp.example",
                vec!["mail", "smtp_host"],
                json!("smtp.example"),
            ),
            (
                "SUBMARINE_SMTP_PORT",
                "465",
                vec!["mail", "smtp_port"],
                json!(465),
            ),
            (
                "SUBMARINE_SMTP_SECURITY",
                "TLS",
                vec!["mail", "smtp_security"],
                json!("tls"),
            ),
            (
                "SUBMARINE_SMTP_USER",
                "user",
                vec!["mail", "smtp_user"],
                json!("user"),
            ),
            (
                "SUBMARINE_SMTP_PASSWORD",
                "secret",
                vec!["mail", "smtp_password"],
                json!("secret"),
            ),
            (
                "SUBMARINE_SMTP_VERIFY_PEER",
                "false",
                vec!["mail", "smtp_verify_peer"],
                json!(false),
            ),
            (
                "SUBMARINE_MAIL_PER_HOUR",
                "55",
                vec!["mail", "per_hour"],
                json!(55),
            ),
            (
                "SUBMARINE_ADMIN_PASSWORD_HASH",
                "$2y$10$abc",
                vec!["admin", "password_hash"],
                json!("$2y$10$abc"),
            ),
            (
                "SUBMARINE_ADMIN_PATH",
                "/manage/",
                vec!["admin", "path"],
                json!("/manage"),
            ),
            (
                "SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL",
                "yes",
                vec!["admin", "allow_http_local"],
                json!(true),
            ),
            (
                "SUBMARINE_QUOTA_MB",
                "7",
                vec!["quota", "bytes"],
                json!(7 * 1024 * 1024),
            ),
            (
                "SUBMARINE_QUOTA_RECORDS",
                "300",
                vec!["quota", "records"],
                json!(300),
            ),
            (
                "SUBMARINE_QUOTA_PROFILES",
                "9",
                vec!["quota", "profiles"],
                json!(9),
            ),
            (
                "SUBMARINE_QUOTA_SHARES",
                "4",
                vec!["quota", "shares"],
                json!(4),
            ),
            (
                "SUBMARINE_TOKEN_TTL_DAYS",
                "30",
                vec!["token_ttl_seconds"],
                json!(30 * 86400),
            ),
            (
                "SUBMARINE_LOGIN_FLOOR_MS",
                "1500",
                vec!["limits", "login_fail_floor_ms"],
                json!(1500),
            ),
            (
                "SUBMARINE_LISTEN",
                "127.0.0.1:9000",
                vec!["listen"],
                json!("127.0.0.1:9000"),
            ),
        ];
        for (name, value, path, want) in cases {
            let c = load_value(&env(&[(name, value)]), None).unwrap();
            assert_eq!(at(&c, &path), &want, "{name}");
        }
    }

    #[test]
    fn shares_follow_account_quotas() {
        let c = load_value(
            &env(&[
                ("SUBMARINE_QUOTA_MB", "3"),
                ("SUBMARINE_QUOTA_RECORDS", "111"),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(
            (&c["quota"]["share_bytes"], &c["quota"]["share_records"]),
            (&json!(3 * 1024 * 1024), &json!(111))
        );
        let c = load_value(&env(&[]), Some("[quota]\nbytes = 1000\nrecords = 7\n")).unwrap();
        assert_eq!(
            (&c["quota"]["share_bytes"], &c["quota"]["share_records"]),
            (&json!(1000), &json!(7))
        );
        let c = load_value(&env(&[]), Some("[quota]\nbytes = 1000\nshare_bytes = 5\n")).unwrap();
        assert_eq!(c["quota"]["share_bytes"], json!(5));
    }

    #[test]
    fn empty_values_keep_the_default() {
        let c = load_value(
            &env(&[
                ("SUBMARINE_TOKEN_TTL_DAYS", ""),
                ("SUBMARINE_SMTP_VERIFY_PEER", ""),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(
            (&c["token_ttl_seconds"], &c["mail"]["smtp_verify_peer"]),
            (&json!(90 * 86400), &json!(true))
        );
    }

    #[test]
    fn env_overrides_the_file_and_the_file_overrides_defaults() {
        let c = load_value(
            &env(&[("SUBMARINE_DB_NAME", "fromenv")]),
            Some("[db]\nname = \"fromfile\"\nuser = \"u\"\n"),
        )
        .unwrap();
        assert_eq!(
            (&c["db"]["name"], &c["db"]["user"], &c["db"]["host"]),
            (&json!("fromenv"), &json!("u"), &json!("127.0.0.1"))
        );
    }

    #[test]
    fn a_word_where_a_number_belongs_is_kept_and_named() {
        let c = load_value(
            &env(&[
                ("SUBMARINE_DB_PORT", "abc"),
                ("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20)),
            ]),
            None,
        )
        .unwrap();
        assert_eq!(c["db"]["port"], json!("abc"));
        assert_eq!(
            problems(&c),
            vec!["SUBMARINE_DB_PORT must be a port number.".to_string()]
        );
    }

    fn base() -> Value {
        load_value(
            &env(&[
                ("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20)),
                ("SUBMARINE_MAIL_TRANSPORT", "smtp"),
                ("SUBMARINE_MAIL_FROM", "a@b.example"),
                ("SUBMARINE_SMTP_HOST", "smtp.example"),
            ]),
            None,
        )
        .unwrap()
    }
    fn has(c: &Value, needle: &str) -> bool {
        problems(c).iter().any(|p| p.contains(needle))
    }

    #[test]
    fn problems_are_named() {
        let c = base();
        assert_eq!(problems(&c), Vec::<String>::new());
        for bad in [json!(0), json!(-3), json!("5")] {
            let mut x = c.clone();
            x["mail"]["per_hour"] = bad.clone();
            assert!(has(&x, "SUBMARINE_MAIL_PER_HOUR"), "{bad}");
        }
        let mut x = c.clone();
        x["mail"]["per_hour"] = json!(0);
        x["mail"]["transport"] = json!("off");
        assert!(!has(&x, "SUBMARINE_MAIL_PER_HOUR"));
        for bad in [
            json!([0, 60]),
            json!([5]),
            json!([5, "60"]),
            json!({"a": 5, "b": 60}),
            json!(5),
            json!([5, 0]),
        ] {
            let mut x = c.clone();
            x["limits"]["rate_ip_login"] = bad.clone();
            assert!(has(&x, "limits.rate_ip_login"), "{bad}");
        }
    }

    #[test]
    fn the_spec_differences() {
        let mut x = base();
        x["mail"]["transport"] = json!("mail");
        assert!(
            problems(&x).contains(&"SUBMARINE_MAIL_TRANSPORT must be 'off' or 'smtp'.".to_string())
        );
        let mut x = base();
        x["admin"]["password_hash"] = json!("not-a-hash");
        assert!(problems(&x).contains(&"SUBMARINE_ADMIN_PASSWORD_HASH is not a password hash. Make one with: submarine-sync-server admin hash-password".to_string()));
        let mut x = base();
        x["listen"] = json!("nowhere");
        assert!(problems(&x).contains(
            &"SUBMARINE_LISTEN must be an address and port, for example 0.0.0.0:8080.".to_string()
        ));
        assert_eq!(typed(&base()).listen.to_string(), "0.0.0.0:8080");
    }

    #[test]
    fn pepper_signup_admin_path() {
        let mut x = base();
        x["security"]["token_pepper"] = json!("short");
        assert!(has(&x, "SUBMARINE_TOKEN_PEPPER"));
        let mut x = base();
        x["security"]["token_pepper"] = json!(format!("{}change", "a".repeat(40)));
        assert!(has(&x, "SUBMARINE_TOKEN_PEPPER"));
        let c = load_value(
            &env(&[
                ("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20)),
                ("SUBMARINE_SIGNUP", "open"),
            ]),
            None,
        )
        .unwrap();
        assert!(has(&c, "SUBMARINE_SIGNUP=open needs mail"));
        let mut x = base();
        x["admin"]["path"] = json!("/sync/admin");
        assert!(has(&x, "SUBMARINE_ADMIN_PATH can't be under /sync"));
    }

    #[test]
    fn a_broken_file_is_an_error() {
        assert!(load_value(&env(&[]), Some("this is = = not toml")).is_err());
    }

    #[test]
    fn typed_reads_the_values() {
        let c = typed(&base());
        assert_eq!(c.limits.rate_ip_global, (180, 60));
        assert_eq!(c.mail.smtp_port, 587);
        assert_eq!(c.quota.bytes, 5 * 1024 * 1024);
        assert!(c.mail.smtp_verify_peer);
    }

    #[test]
    fn the_example_file_loads() {
        let text = include_str!("../config.example.toml");
        let c = load_value(
            &env(&[("SUBMARINE_TOKEN_PEPPER", &"ef".repeat(20))]),
            Some(text),
        )
        .unwrap();
        assert_eq!(problems(&c), Vec::<String>::new());
    }

    #[test]
    fn the_example_file_alone_only_misses_the_pepper() {
        let c = load_value(&env(&[]), Some(include_str!("../config.example.toml"))).unwrap();
        let p = problems(&c);
        assert_eq!(p.len(), 1);
        assert!(p[0].starts_with("SUBMARINE_TOKEN_PEPPER"));
    }

    #[test]
    fn odd_input_does_not_panic_and_is_named() {
        // A parent that is not a table is replaced; a product too big for an int is refused.
        let c = load_value(
            &env(&[
                ("SUBMARINE_DB_HOST", "h"),
                ("SUBMARINE_TOKEN_TTL_DAYS", "99999999999999999"),
            ]),
            Some("db = 5\n"),
        )
        .unwrap();
        assert_eq!(c["db"]["host"], json!("h"));
        assert!(has(&c, "SUBMARINE_TOKEN_TTL_DAYS"));
        let c = load_value(&env(&[("SUBMARINE_DB_PORT", " +0443\n")]), None).unwrap();
        assert_eq!(c["db"]["port"], json!(" +0443\n"));
        let c = load_value(&env(&[("SUBMARINE_DB_PORT", " 443\n")]), None).unwrap();
        assert_eq!(c["db"]["port"], json!(443));
        let mut x = base();
        x["security"]["trusted_proxies"] = json!([
            "10.0.0.0/8",
            "fd00::/8",
            "10.0.0.0/33",
            "bad_host",
            "a.example"
        ]);
        let p = problems(&x);
        assert_eq!(p.len(), 2, "{p:?}");
    }

    #[test]
    fn load_reports_a_bad_file_and_skips_a_missing_one() {
        let dir =
            std::env::temp_dir().join(format!("submarine-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "x = = 1").unwrap();
        let e = load(&env(&[("SUBMARINE_CONFIG_FILE", bad.to_str().unwrap())])).unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].starts_with(bad.to_str().unwrap()));
        let missing = dir.join("none.toml");
        let pepper = "ab".repeat(20);
        let c = load(&env(&[
            ("SUBMARINE_CONFIG_FILE", missing.to_str().unwrap()),
            ("SUBMARINE_TOKEN_PEPPER", &pepper),
        ]))
        .unwrap();
        assert_eq!(c.db.port, 3306);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

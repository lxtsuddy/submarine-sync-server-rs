# Phase 1 Core Server Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust binary `submarine-sync-server` (`serve | migrate | cron | admin`) that reproduces the PHP sync server's HTTP API, CLI and database behaviour 1:1, verified by the PHP repo's own end-to-end suites running against it.

**Architecture:** One crate (lib + bin). A single axum fallback handler reproduces `src/api.php`'s request pipeline by hand (global rate limit → base path → `/api` → `match (method, path)`). Handlers return `Result<Reply, ApiError>`, which replaces PHP's "send and exit". SQL is copied verbatim from PHP and run through sqlx against MariaDB, with connection options set to behave like PDO. The PHP suites are copied into `tests/parity/` and changed only in the four ways the spec allows. They start, restart and stop the Rust server themselves.

**Tech Stack:** Rust 1.97 (edition 2024), axum 0.8, tokio 1, sqlx 0.9 (mysql), bcrypt 0.19, hmac 0.13 + sha2 0.11, flate2, serde_json (preserve_order, unbounded_depth), toml 1, regex, chrono, rustls 0.23 + tokio-rustls 0.26 + webpki-roots (SMTP only), rpassword, tokio-util (TaskTracker). Parity tests: PHP 8.4 CLI + MariaDB 11.4.12 in Docker.

**Spec:** `docs/superpowers/specs/2026-12-02-phase1-core-server-design.md`. Reference implementation: `/home/suddy/submarine-sync-server` at commit `8fcd6f5`. In this plan, every `src/…`, `bin/…` and `tests/…` path written as **PHP `path`** is in that repo.

## Global Constraints

- **Port rule:** a step that says "port PHP `file:A-B`" means the PHP at those lines **is** the reference code. Translate it statement by statement in the same order, with the same SQL text, the same error codes, messages and status codes, and the same audit events and details. Do not simplify, reorder, merge queries or "fix" anything. If something seems wrong, ask; don't change it.
- SQL strings are copied byte for byte, including `"double-quoted"` literals. The only dynamic SQL is `sync_delta`'s table and column names, which come from fixed `&'static str`s.
- Any statement PHP runs between `beginTransaction()` and `commit()`/`rollBack()` runs on the transaction (`&mut *tx`), never on the pool.
- `rowCount()` → `MySqlQueryResult::rows_affected()`. Connections use `found_rows(false)`, so an upsert reports 1 (inserted), 2 (changed) or 0 (unchanged), as PDO does.
- sqlx connect options (all four required): `found_rows(false)`, `pipes_as_concat(false)`, `no_engine_substitution(false)`, `timezone(None)`. Plus `ssl_mode(MySqlSslMode::Disabled)` and `charset("utf8mb4")`. After connecting, drop `ANSI_QUOTES`/`ANSI` from the session `sql_mode` (PHP `Bootstrap::connect`).
- Read column values only through `db::int`, `db::opt_int`, `db::string`, `db::opt_string`, `db::datetime` (Task 5). Never `row.get::<i64,_>` directly: sqlx rejects `INT UNSIGNED` → `i64`.
- Regexes: write `[0-9]`, never `\d` (Rust's `\d` is Unicode). Use `^…$` without the `m` flag where PHP uses `^…\z`.
- PHP string functions: `trim()` → `php::trim` (strips only `" \t\n\r\0\x0B"`); `strtolower` → `to_ascii_lowercase`; `strlen` → `.len()` (bytes); `mb_strlen`/`mb_substr` → `chars()`.
- bcrypt: new hashes are `$2y$12$` (`format_for_version(Version::TwoY)`, cost 12). Every hash and verify runs in `tokio::task::spawn_blocking`.
- Time floors (`hold_until`) are measured from the `tokio::time::Instant` taken when the handler starts.
- Server log lines go to stderr with the `[submarine] ` prefix and PHP's exact texts. Codes, tokens and recipient addresses never appear in the log.
- JSON output: `php::json_encode` (serde_json, plus ` `/` ` escaped as PHP does). JSON input: `php::json_decode` (invalid → empty object, like PHP's `?: []`).
- Intended differences from PHP are exactly the five in the spec: start-time config (TOML), refusal to start on bad config, no `mail` transport, `listen`/`SUBMARINE_LISTEN`, and PHP command names in messages replaced by `submarine-sync-server <cmd>` / `config.toml`.
- Commit after every task with a message ending in:
  ```
  Co-Authored-By: Claude Code <noreply@anthropic.com>
  ```

## File Map

```
Cargo.toml
schema.sql                       copy of PHP schema.sql (embedded)
config.example.toml              Task 4
src/main.rs                      argv dispatch to cli::*
src/lib.rs                       module list
src/php.rs                       PHP semantics: trim, (int), empty(), Util::str, json_encode/decode
src/util.rs                      Util.php: tokens, email, stamps, IPs, json_shape_ok, timing
src/config.rs                    Config.php: defaults → TOML → env, problems(), typed Config
src/db.rs                        Bootstrap::connect, pools, row helpers, error helpers
src/rate_limit.rs  src/audit.rs  src/auth.rs  src/account.rs  src/sync_delta.rs  src/mailer.rs
src/http/mod.rs  src/http/response.rs  src/http/body.rs  src/http/pipeline.rs
src/routes/mod.rs  src/routes/auth.rs  src/routes/sync.rs  src/routes/sharing.rs
src/cli/mod.rs  src/cli/serve.rs  src/cli/migrate.rs  src/cli/cron.rs  src/cli/admin.rs
tests/common/mod.rs              DB test helpers (skips when SUBMARINE_TEST_DB_URL is unset)
tests/cli_usage.rs  tests/db_test.rs  tests/rate_limit_test.rs  tests/pipeline_test.rs  tests/auth_test.rs
scripts/dev-db.sh  scripts/parity.sh
tests/parity/                    copied PHP suites + harness (Task 9)
```

---

### Task 1: Scaffold the crate and the command dispatch

**Files:**
- Create: `Cargo.toml`, `src/main.rs`, `src/lib.rs`, `src/cli/mod.rs`, `schema.sql`, `tests/cli_usage.rs`

**Interfaces:**
- Produces: `submarine_sync_server::cli::main(args: Vec<String>) -> i32` (the exit code). `src/main.rs` calls it. Each subcommand module adds `pub async fn run(args: &[String]) -> i32` in later tasks.

Argument parsing is done by hand rather than with clap, so each subcommand can keep its PHP script's own argument rules and messages (for example `migrate`'s `Unknown option: …`, exit 2).

- [ ] **Step 1: Write `Cargo.toml`**

```toml
[package]
name = "submarine-sync-server"
version = "0.1.0"
edition = "2024"
rust-version = "1.90"
license = "MIT"
description = "Submarine sync server (Rust port of the PHP server)"

[dependencies]
axum = "0.8.9"
base64 = "0.23.1"
bcrypt = "0.19.3"
chrono = { version = "0.4", default-features = false, features = ["clock", "std"] }
flate2 = "1.1.11"
form_urlencoded = "1"
hex = "0.4.3"
hmac = "0.13.0"
indexmap = "2"
rand = "0.10.4"
regex = "1"
rpassword = "7.5.5"
rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }
serde = { version = "1.0.229", features = ["derive"] }
serde_json = { version = "1.0.154", features = ["preserve_order", "unbounded_depth"] }
sha2 = "0.11.3"
sqlx = { version = "0.9.1", default-features = false, features = ["mysql", "runtime-tokio", "chrono"] }
tokio = { version = "1.54.1", features = ["full"] }
tokio-rustls = { version = "0.26.6", default-features = false, features = ["ring", "tls12"] }
tokio-util = { version = "0.7", features = ["rt"] }
toml = "1.2.3"
webpki-roots = "1.0.12"

[dev-dependencies]
tower = { version = "0.5.3", features = ["util"] }
```

- [ ] **Step 2: Copy the schema**

Run: `cp /home/suddy/submarine-sync-server/schema.sql schema.sql`

- [ ] **Step 3: Write the failing usage test** — `tests/cli_usage.rs`

```rust
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_submarine-sync-server"))
}

#[test]
fn no_command_prints_usage_and_exits_2() {
    let out = bin().output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Usage: submarine-sync-server <serve|migrate|cron|admin>"), "{text}");
}

#[test]
fn unknown_command_exits_2() {
    let out = bin().arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Unknown command: bogus"));
}
```

- [ ] **Step 4: Run it to see it fail**

Run: `cargo test --test cli_usage`
Expected: compile error (no `src/main.rs`).

- [ ] **Step 5: Implement the dispatch**

`src/lib.rs`:
```rust
pub mod cli;
```

`src/main.rs`:
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(submarine_sync_server::cli::main(args));
}
```

`src/cli/mod.rs`:
```rust
//! The command line: `submarine-sync-server <serve|migrate|cron|admin> [arguments]`.
//! Each subcommand parses its own arguments the way its PHP script does.

const USAGE: &str = "Usage: submarine-sync-server <serve|migrate|cron|admin> [arguments]

  serve                  Run the HTTP server.
  migrate [--wait=N]     Make or bring up to date the database tables.
  cron [--loop]          Clean up once (or every hour, with --loop).
  admin <command> ...    Accounts and checks; run 'admin help' for the list.
";

pub fn main(args: Vec<String>) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        print!("{USAGE}");
        return 2;
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    let _ = (&rt, rest);
    match cmd.as_str() {
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            0
        }
        _ => {
            eprint!("Unknown command: {cmd}\n\n{USAGE}");
            2
        }
    }
}
```
Later tasks add `"serve" => rt.block_on(serve::run(rest))`, and likewise for `migrate`, `cron` and `admin`.

- [ ] **Step 6: Run the tests and build**

Run: `cargo test --test cli_usage && cargo build`
Expected: 2 passed; the build resolves every dependency. If a version doesn't resolve, use the nearest one that does and keep the feature set.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock schema.sql src tests/cli_usage.rs
git commit -m "Scaffold the crate and the command dispatch

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 2: PHP semantics (`php.rs`)

**Files:**
- Create: `src/php.rs`
- Modify: `src/lib.rs` (add `pub mod php;`)

**Interfaces:**
- Produces (used everywhere):
  - `pub fn trim(s: &str) -> &str`
  - `pub fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value>`
  - `pub fn str_of(v: &Value, key: &str) -> String` (PHP `Util::str`)
  - `pub fn int_cast(v: Option<&Value>) -> i64` (PHP `(int)`)
  - `pub fn int_from_str(s: &str) -> i64`
  - `pub fn empty(v: Option<&Value>) -> bool` (PHP `empty()`)
  - `pub fn to_string(v: &Value) -> String` (PHP `(string)`)
  - `pub fn is_array(v: &Value) -> bool`, `pub fn values(v: &Value) -> Vec<&Value>`, `pub fn count(v: &Value) -> usize`
  - `pub fn is_int(v: &Value) -> bool` (PHP `is_int` on decoded JSON)
  - `pub fn mb_substr(s: &str, max_chars: usize) -> String`
  - `pub fn json_encode(v: &Value) -> String`, `pub fn json_decode(raw: &[u8]) -> Value`

- [ ] **Step 1: Write the failing tests** (in `src/php.rs` under `#[cfg(test)] mod tests`)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trim_is_ascii_only() {
        assert_eq!(trim(" \t\n\r\0\x0Bab \u{a0}"), "ab \u{a0}");
    }

    #[test]
    fn str_of_is_empty_for_non_strings() {
        let b = json!({"a": "x", "n": 5, "l": ["x"], "z": null});
        assert_eq!(str_of(&b, "a"), "x");
        assert_eq!(str_of(&b, "n"), "");
        assert_eq!(str_of(&b, "l"), "");
        assert_eq!(str_of(&b, "z"), "");
        assert_eq!(str_of(&b, "missing"), "");
        assert_eq!(str_of(&json!(["x"]), "0"), "x");
    }

    #[test]
    fn int_cast_follows_php() {
        assert_eq!(int_cast(None), 0);
        assert_eq!(int_cast(Some(&json!(null))), 0);
        assert_eq!(int_cast(Some(&json!(true))), 1);
        assert_eq!(int_cast(Some(&json!(42))), 42);
        assert_eq!(int_cast(Some(&json!(4.9))), 4);
        assert_eq!(int_cast(Some(&json!("12abc"))), 12);
        assert_eq!(int_cast(Some(&json!("  7"))), 7);
        assert_eq!(int_cast(Some(&json!("1e3"))), 1000);
        assert_eq!(int_cast(Some(&json!("abc"))), 0);
        assert_eq!(int_cast(Some(&json!("99999999999999999999"))), i64::MAX);
        assert_eq!(int_cast(Some(&json!([]))), 0);
        assert_eq!(int_cast(Some(&json!([0]))), 1);
        assert_eq!(int_cast(Some(&json!({"a": 1}))), 1);
    }

    #[test]
    fn empty_follows_php() {
        for v in [json!(null), json!(false), json!(0), json!(0.0), json!(""), json!("0"), json!([]), json!({})] {
            assert!(empty(Some(&v)), "{v}");
        }
        for v in [json!(true), json!(1), json!("a"), json!("00"), json!([0]), json!({"a": 0})] {
            assert!(!empty(Some(&v)), "{v}");
        }
        assert!(empty(None));
    }

    #[test]
    fn is_int_only_for_integers() {
        assert!(is_int(&json!(5)));
        assert!(!is_int(&json!(5.0)));
        assert!(!is_int(&json!("5")));
        assert!(!is_int(&json!(18446744073709551615u64)));
    }

    #[test]
    fn values_of_list_and_map_keep_order() {
        let v: Value = json_decode(br#"{"b": 1, "a": 2}"#);
        assert_eq!(values(&v), vec![&json!(1), &json!(2)]);
        assert_eq!(count(&json!([1, 2, 3])), 3);
    }

    #[test]
    fn json_encode_matches_php_flags() {
        assert_eq!(json_encode(&json!({"a": "é/\u{2028}"})), "{\"a\":\"é/\\u2028\"}");
    }

    #[test]
    fn json_decode_falls_back_to_empty_object() {
        assert_eq!(json_decode(b"not json"), json!({}));
        assert_eq!(json_decode(b"\"a string\""), json!({}));
        assert_eq!(json_decode(b"5"), json!({}));
        assert_eq!(json_decode(b"[1]"), json!([1]));
        assert_eq!(json_decode(br#"{"a":"\ud800"}"#), json!({}));
        let deep_ok = format!("{}{}", "[".repeat(512), "]".repeat(512));
        assert_ne!(json_decode(deep_ok.as_bytes()), json!({}));
        let too_deep = format!("{}{}", "[".repeat(513), "]".repeat(513));
        assert_eq!(json_decode(too_deep.as_bytes()), json!({}));
    }

    #[test]
    fn to_string_follows_php() {
        assert_eq!(to_string(&json!(null)), "");
        assert_eq!(to_string(&json!(true)), "1");
        assert_eq!(to_string(&json!(false)), "");
        assert_eq!(to_string(&json!(12)), "12");
        assert_eq!(to_string(&json!(1.5)), "1.5");
        assert_eq!(to_string(&json!(["x"])), "Array");
    }

    #[test]
    fn mb_substr_counts_characters() {
        assert_eq!(mb_substr("ééé", 2), "éé");
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib php`
Expected: compile errors (functions not defined).

- [ ] **Step 3: Implement `src/php.rs`**

```rust
//! The PHP behaviours the port depends on: what trim() strips, what (int)
//! and empty() make of a value, how json_encode()/json_decode() are called.

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// PHP trim(): only " \t\n\r\0\x0B".
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'))
}

/// `$arr[$key]`: a JSON object's member, or a list's element by its index.
pub fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
        _ => None,
    }
}

/// Util::str: a field as a string, '' for anything that isn't one.
pub fn str_of(v: &Value, key: &str) -> String {
    match field(v, key) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn float_to_int(f: f64) -> i64 {
    if f.is_finite() { f as i64 } else { 0 }
}

static NUMERIC_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?").unwrap());

/// (int) of a string: leading whitespace, then the longest numeric prefix.
pub fn int_from_str(s: &str) -> i64 {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let Some(m) = NUMERIC_PREFIX.find(t) else { return 0 };
    let p = m.as_str();
    if p.contains(['.', 'e', 'E']) {
        return float_to_int(p.parse::<f64>().unwrap_or(0.0));
    }
    match p.parse::<i128>() {
        Ok(v) => v.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
        Err(_) => if p.starts_with('-') { i64::MIN } else { i64::MAX },
    }
}

/// PHP (int) of a decoded JSON value.
pub fn int_cast(v: Option<&Value>) -> i64 {
    match v {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| float_to_int(n.as_f64().unwrap_or(0.0))),
        Some(Value::String(s)) => int_from_str(s),
        Some(Value::Array(a)) => i64::from(!a.is_empty()),
        Some(Value::Object(o)) => i64::from(!o.is_empty()),
    }
}

/// PHP empty().
pub fn empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => !b,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.is_empty() || s == "0",
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::Object(o)) => o.is_empty(),
    }
}

/// PHP (string).
pub fn to_string(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                if f.fract() == 0.0 && f.abs() < 1e15 { format!("{}", f as i64) } else { format!("{f}") }
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => "Array".into(),
    }
}

/// is_array() of a decoded value: a JSON list or object.
pub fn is_array(v: &Value) -> bool {
    matches!(v, Value::Array(_) | Value::Object(_))
}

/// foreach ($arr as $v): a list's items, or an object's values in order.
pub fn values(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) => o.values().collect(),
        _ => Vec::new(),
    }
}

pub fn count(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    }
}

/// is_int() of a decoded JSON value (a number past i64 is a float in PHP).
pub fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.as_i64().is_some())
}

/// mb_substr($s, 0, $n).
pub fn mb_substr(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// json_encode($v, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES): PHP still
/// escapes U+2028 and U+2029 under those flags.
pub fn json_encode(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_default()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Deepest [ / { nesting outside strings.
fn nesting_depth(raw: &[u8]) -> usize {
    let (mut depth, mut max, mut in_str, mut esc) = (0usize, 0usize, false, false);
    for &c in raw {
        if in_str {
            if esc { esc = false } else if c == b'\\' { esc = true } else if c == b'"' { in_str = false }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' | b'{' => { depth += 1; max = max.max(depth); }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// json_decode($raw, true, 512), then `is_array($decoded) ? $decoded : []`.
pub fn json_decode(raw: &[u8]) -> Value {
    let empty = || Value::Object(Map::new());
    if nesting_depth(raw) > 512 {
        return empty();
    }
    let mut de = serde_json::Deserializer::from_slice(raw);
    de.disable_recursion_limit();
    let v = Value::deserialize(&mut de).and_then(|v| de.end().map(|_| v));
    match v {
        Ok(v @ (Value::Array(_) | Value::Object(_))) => v,
        _ => empty(),
    }
}
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib php`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/php.rs src/lib.rs
git commit -m "Add the PHP semantics the port relies on

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 3: `util.rs` — tokens, email, stamps, IPs, the JSON shape guard, timing

**Files:**
- Create: `src/util.rs`
- Modify: `src/lib.rs` (add `pub mod util;`)

**Interfaces:**
- Consumes: `php::trim`.
- Produces:
  - `pub fn now() -> i64` (unix seconds), `pub fn now_ms() -> i64`
  - `pub fn hash_token(raw: &str, pepper: &str) -> String`, `pub fn random_token(bytes: usize) -> String`
  - `pub fn valid_email(e: &str) -> bool`, `pub fn filter_validate_email(e: &str) -> bool`
  - `pub fn valid_sync_stamp(uat: &str) -> bool`, `pub fn valid_sync_stamp_at(uat: &str, now_ms: i64) -> bool`
  - `pub fn password_problem(pw: &str, min: usize) -> Option<String>`
  - `pub fn parse_ip(s: &str) -> Option<IpAddr>`, `pub fn is_private_or_reserved(ip: &IpAddr) -> bool`
  - `pub fn ip_in_cidr(ip: &str, cidr: &str) -> bool`, `pub fn rate_key_ip(ip: &str) -> String`
  - `#[derive(Default)] pub struct Resolver`, `pub async fn is_trusted_proxy(ip: &str, trusted: &[String], r: &mut Resolver) -> bool`
  - `pub async fn client_ip(remote: &str, header_value: Option<&str>, trusted: &[String], header_name: &str, r: &mut Resolver) -> String`
  - `pub async fn is_https(remote: &str, forwarded_proto: Option<&str>, trusted: &[String], r: &mut Resolver) -> bool`
  - `pub const MAX_OBJECT_KEYS: usize = 1000;`, `pub fn json_shape_ok(raw: &[u8]) -> bool`
  - `pub async fn hold_until(start: tokio::time::Instant, floor_ms: u64)`, `pub async fn constant_time_jitter()`

These tests are the in-process checks removed from the parity suites (spec, assertion change 4). They come from PHP `tests/api-test.php:219-223`, `:434-466`, `:503-517`, `tests/auth-test.php:228-237` and the whole of `tests/json-shape-test.php` except its RateLimit part, which goes to Task 6.

- [ ] **Step 1: Write the failing tests** (in `src/util.rs`, `#[cfg(test)] mod tests`)

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_plain_printable_form_only() {
        for (addr, ok) in [
            ("first.last+tag@sub.example.co", true), ("o'neil@example.com", true), ("a@b", false),
            ("\"quoted\"@example.com", false), ("\"a\x1b[8mb\"@example.com", false), ("\"a\\ b\"@example.com", false),
            ("x\n@example.com", false), ("a b@example.com", false), ("ab@-example.com", false),
        ] {
            assert_eq!(valid_email(addr), ok, "{addr:?}");
        }
        assert!(!valid_email(&format!("{}@example.com", "a".repeat(65))));
        assert!(!valid_email("a..b@example.com"));
        assert!(!valid_email(".a@example.com"));
        assert!(!valid_email("a@example.1com"));
    }

    #[test]
    fn stamp_rule() {
        let ms = now_ms();
        let stamp = |m: i64, node: &str| format!("{m:015}:{:05}:{node}", 0);
        for (label, s, want) in [
            ("now", stamp(ms, "a1b2c3d4e5f60718"), true),
            ("escrow sentinel", "000000000000000:00000:0".to_string(), true),
            ("backfill sentinel", "000000000000001:00000:backfill".to_string(), true),
            ("23 hours ahead", stamp(ms + 23 * 3_600_000, "a1b2c3d4e5f60718"), true),
            ("25 hours ahead", stamp(ms + 25 * 3_600_000, "a1b2c3d4e5f60718"), false),
            ("all nines", "999999999999999:00000:remote".to_string(), false),
            ("short millis", "1234:00000:node".to_string(), false),
            ("node with a dash", stamp(ms, "ab-cd"), false),
            ("trailing newline", format!("{}\n", stamp(ms, "a1b2c3d4e5f60718")), false),
            ("unicode digits", "١٢٣٤٥٦٧٨٩٠١٢٣٤٥:00000:a".to_string(), false),
        ] {
            assert_eq!(valid_sync_stamp_at(&s, ms), want, "{label}");
        }
    }

    #[test]
    fn rate_keys() {
        for (inp, want) in [
            ("2001:db8:1:2:3:4:5:6", "2001:db8:1:2::/64"), ("2001:db8:1:2:ffff:ffff:ffff:ffff", "2001:db8:1:2::/64"),
            ("2001:db8::1", "2001:db8::/64"), ("::ffff:198.51.100.7", "198.51.100.7"),
            ("198.51.100.7", "198.51.100.7"), ("not an ip", "not an ip"),
        ] {
            assert_eq!(rate_key_ip(inp), want, "{inp}");
        }
    }

    #[test]
    fn cidr() {
        assert!(ip_in_cidr("172.18.0.3", "172.16.0.0/12"));
        assert!(!ip_in_cidr("172.32.0.1", "172.16.0.0/12"));
        assert!(ip_in_cidr("10.0.0.5", "10.0.0.5"));
        assert!(!ip_in_cidr("::ffff:10.0.0.5", "10.0.0.0/8"));
        assert!(ip_in_cidr("2001:db8::5", "2001:db8::/32"));
        assert!(!ip_in_cidr("10.0.0.5", "10.0.0.0/33"));
        assert!(!ip_in_cidr("10.0.0.5", "10.0.0.0/x"));
    }

    fn v(list: &[&str]) -> Vec<String> { list.iter().map(|s| s.to_string()).collect() }

    async fn ip_case(remote: &str, xff: Option<&str>, real: Option<&str>, cf: Option<&str>, trusted: &[&str], header: &str) -> String {
        let value = match header { "X-Real-IP" => real, "CF-Connecting-IP" => cf, _ => xff };
        client_ip(remote, value, &v(trusted), header, &mut Resolver::default()).await
    }

    #[tokio::test]
    async fn client_ip_cases() {
        let x = "X-Forwarded-For";
        assert_eq!(ip_case("198.51.100.7", Some("203.0.113.9"), None, None, &[], x).await, "198.51.100.7");
        assert_eq!(ip_case("198.51.100.7", Some("203.0.113.9"), None, None, &["10.0.0.5"], x).await, "198.51.100.7");
        assert_eq!(ip_case("10.0.0.5", Some("203.0.113.9"), None, None, &["10.0.0.5"], x).await, "203.0.113.9");
        assert_eq!(ip_case("172.18.0.3", Some("203.0.113.9"), None, None, &["172.16.0.0/12"], x).await, "203.0.113.9");
        assert_eq!(ip_case("10.0.0.5", Some("1.2.3.4, 203.0.113.9"), None, None, &["10.0.0.5"], x).await, "203.0.113.9");
        assert_eq!(ip_case("10.0.0.5", Some("1.2.3.4, 203.0.113.9, 10.0.0.6"), None, None, &["10.0.0.0/24"], x).await, "203.0.113.9");
        assert_eq!(ip_case("10.0.0.5", Some("203.0.113.9:4711"), None, None, &["10.0.0.5"], x).await, "203.0.113.9");
        assert_eq!(ip_case("10.0.0.5", Some("[2001:db8::5]:443"), None, None, &["10.0.0.5"], x).await, "2001:db8::5");
        assert_eq!(ip_case("10.0.0.5", Some("nope"), None, None, &["10.0.0.5"], x).await, "10.0.0.5");
        assert_eq!(ip_case("10.0.0.5", Some("1.1.1.1"), Some("203.0.113.9"), None, &["10.0.0.5"], "X-Real-IP").await, "203.0.113.9");
        assert_eq!(ip_case("10.0.0.5", None, None, Some("2001:db8::7"), &["10.0.0.5"], "CF-Connecting-IP").await, "2001:db8::7");
        assert_eq!(ip_case("127.0.0.1", Some("203.0.113.9"), None, None, &["localhost"], x).await, "203.0.113.9");
        assert_eq!(ip_case("127.0.0.1", Some("203.0.113.9"), None, None, &["no-such-host.invalid"], x).await, "127.0.0.1");
        assert_eq!(ip_case("198.51.100.7", Some("203.0.113.9"), None, None, &["localhost"], x).await, "198.51.100.7");
    }

    #[tokio::test]
    async fn https_through_a_trusted_proxy() {
        let mut r = Resolver::default();
        assert!(is_https("10.0.0.5", Some("https"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(!is_https("10.0.0.5", Some("https"), &v(&["10.0.0.9"]), &mut r).await);
        assert!(!is_https("10.0.0.5", Some("https, http"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(is_https("10.0.0.5", Some("http, https"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(!is_https("10.0.0.5", None, &v(&["10.0.0.5"]), &mut r).await);
    }

    #[test]
    fn passwords() {
        assert_eq!(password_problem("short", 8).as_deref(), Some("The password needs 8 characters or more."));
        assert!(password_problem(&"a".repeat(73), 8).unwrap().starts_with("The password is too long"));
        assert_eq!(password_problem("abcd\0efgh", 8).as_deref(), Some("The password has a character that is not allowed."));
        assert_eq!(password_problem("correct horse", 8), None);
    }

    #[test]
    fn tokens() {
        assert_eq!(random_token(24).len(), 48);
        assert_eq!(hash_token("x", "k"), "c38edc8815c8489f64738978f44008f8596345545f0baa68ef6fcf5c53e57189");
    }

    // tests/json-shape-test.php
    fn keys(range: std::ops::RangeInclusive<usize>) -> String {
        range.map(|n| format!("\"k{n}\":1")).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn json_shape_guard() {
        let pad = " ".repeat(20000);
        let mut recs = Vec::new();
        for i in 0..5000 {
            recs.push(serde_json::json!({"uuid": format!("{i:032x}"), "entity_type": "servers", "updated_at": "000001760000000:00001:abcd",
                "deleted": false, "blob": "ab".repeat(350), "rev": i, "edited_by": "me@example.com", "x": 1}));
        }
        let legit = serde_json::to_vec(&serde_json::json!({"profile": "abc", "since": "", "records": recs})).unwrap();
        let t = std::time::Instant::now();
        assert!(json_shape_ok(&legit));
        assert!(t.elapsed().as_secs_f64() < 1.0);
        let tiny = serde_json::to_vec(&serde_json::json!({"records": vec![serde_json::json!({"a":1,"b":2,"c":3}); 100000]})).unwrap();
        assert!(json_shape_ok(&tiny));
        let flood = format!("{{{}}}", keys(0..=107000));
        assert!(!json_shape_ok(flood.as_bytes()));
        let nested = format!("{{\"profile\":\"p\",\"records\":[{{\"uuid\":\"u\",\"blob\":\"b\",{}}}]}}{pad}", keys(0..=5000));
        assert!(!json_shape_ok(nested.as_bytes()));
        assert!(json_shape_ok(format!("{{{}}}{pad}", keys(1..=MAX_OBJECT_KEYS)).as_bytes()));
        assert!(!json_shape_ok(format!("{{{}}}{pad}", keys(1..=MAX_OBJECT_KEYS + 1)).as_bytes()));
        let padded = format!("[{}{flood}]", "{},".repeat(50000));
        assert!(!json_shape_ok(padded.as_bytes()));
        let tricky = format!("{}{pad}", serde_json::json!({"records": [{"name": "a\"b\":1,\"c\":2", "note": "{\"x\":1,\"y\":2,\"z\":3}", "blob": "\"\\\\".repeat(10)}]}));
        assert!(json_shape_ok(tricky.as_bytes()));
        let escaped = format!("{{\"a\\\"b\":1,\"c\\\\\":2,{}}}{pad}", keys(0..=1200));
        assert!(!json_shape_ok(escaped.as_bytes()));
        assert!(!json_shape_ok(format!("{}{}{pad}", "[".repeat(100), "]".repeat(100)).as_bytes()));
        assert!(json_shape_ok(format!("{}{}{pad}", "[".repeat(10), "]".repeat(10)).as_bytes()));
        assert!(json_shape_ok(format!("{{\"a\":\"{}", "x".repeat(20000)).as_bytes()));
        assert!(json_shape_ok("hello ".repeat(5000).as_bytes()));
        assert!(json_shape_ok(b"{\"a\":1}"));
        let small = format!("{{{}}}", keys(0..=1500));
        assert!(small.len() < 16384 && json_shape_ok(small.as_bytes()));
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib util`
Expected: compile errors.

- [ ] **Step 3: Implement `src/util.rs`**

Port PHP `src/lib/Util.php` function by function. The code:

```rust
//! Util.php: small helpers used everywhere.

use crate::php;
use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::LazyLock;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The stored form of a token: HMAC-SHA256 with the pepper, as hex.
pub fn hash_token(raw: &str, pepper: &str) -> String {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(pepper.as_bytes()).expect("HMAC takes any key length");
    m.update(raw.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// Hex of N random bytes.
pub fn random_token(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::fill(&mut b[..]);
    hex::encode(b)
}

static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$").unwrap()
});

/// Util::validEmail.
pub fn valid_email(email: &str) -> bool {
    email.len() <= 191 && EMAIL_RE.is_match(email) && filter_validate_email(email)
}

/// PHP's FILTER_VALIDATE_EMAIL for the unquoted form (quoted local parts are
/// refused): local part 1-64 characters of dot-atoms; a domain of two or more
/// labels whose last starts with a letter (or is xn--); 254 characters at most.
pub fn filter_validate_email(email: &str) -> bool {
    let Some((local, domain)) = email.rsplit_once('@') else { return false };
    if local.is_empty() || local.len() > 64 || email.len() > 254 {
        return false;
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if !local.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-.".contains(&b)) {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for l in &labels {
        if l.is_empty() || l.len() > 63 || l.starts_with('-') || l.ends_with('-')
            || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.as_bytes()[0].is_ascii_alphabetic() || tld.to_ascii_lowercase().starts_with("xn--")
}

static STAMP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{15}):[0-9]{5}:[0-9A-Za-z]{1,26}$").unwrap());

/// Util::validSyncStamp: "{ms:015}:{counter:05}:{node}", at most a day ahead.
pub fn valid_sync_stamp_at(uat: &str, now_ms: i64) -> bool {
    let Some(c) = STAMP_RE.captures(uat) else { return false };
    c[1].parse::<i64>().is_ok_and(|ms| ms <= now_ms + 86_400_000)
}

pub fn valid_sync_stamp(uat: &str) -> bool {
    valid_sync_stamp_at(uat, now_ms())
}

/// Util::passwordProblem.
pub fn password_problem(password: &str, min: usize) -> Option<String> {
    if password.len() < min {
        return Some(format!("The password needs {min} characters or more."));
    }
    if password.len() > 72 {
        return Some("The password is too long: 72 bytes at most (fewer letters outside A-Z, which take 2 to 4 bytes each).".into());
    }
    if password.contains('\0') {
        return Some("The password has a character that is not allowed.".into());
    }
    None
}

/// FILTER_VALIDATE_IP.
pub fn parse_ip(s: &str) -> Option<IpAddr> {
    s.parse().ok()
}

/// The addresses FILTER_FLAG_NO_PRIV_RANGE | FILTER_FLAG_NO_RES_RANGE refuse.
pub fn is_private_or_reserved(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
                || o[0] == 0 || o[0] == 127 || (o[0] == 169 && o[1] == 254) || o[0] >= 240
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || a.is_loopback() || a.is_unspecified()
                || a.to_ipv4_mapped().is_some()
        }
    }
}

fn ip_bytes(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(a) => a.octets().to_vec(),
        IpAddr::V6(a) => a.octets().to_vec(),
    }
}

/// Util::ipInCidr (compares the inet_pton bytes, so v4 never matches a v6 range).
pub fn ip_in_cidr(ip: &str, cidr: &str) -> bool {
    let Some((network, prefix)) = cidr.split_once('/') else {
        return matches!((parse_ip(ip), parse_ip(cidr)), (Some(a), Some(b)) if ip_bytes(a) == ip_bytes(b));
    };
    let (Some(a), Some(n)) = (parse_ip(ip), parse_ip(network)) else { return false };
    let (a, n) = (ip_bytes(a), ip_bytes(n));
    if a.len() != n.len() || prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(prefix) = prefix.parse::<usize>() else { return false };
    if prefix > a.len() * 8 {
        return false;
    }
    let (whole, extra) = (prefix / 8, prefix % 8);
    if a[..whole] != n[..whole] {
        return false;
    }
    if extra == 0 {
        return true;
    }
    let mask = (0xffu16 << (8 - extra)) as u8;
    (a[whole] & mask) == (n[whole] & mask)
}

/// Util::rateKeyIp: an IPv6 address counts as its /64; IPv4-mapped as IPv4.
pub fn rate_key_ip(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let mut o = v6.octets();
            o[8..].fill(0);
            format!("{}/64", Ipv6Addr::from(o))
        }
        _ => ip.to_string(),
    }
}

/// Host names of trusted proxies, looked up once per request.
#[derive(Default)]
pub struct Resolver {
    cache: HashMap<String, Vec<IpAddr>>,
}

impl Resolver {
    pub async fn resolve(&mut self, host: &str) -> Vec<IpAddr> {
        if let Some(v) = self.cache.get(host) {
            return v.clone();
        }
        let v: Vec<IpAddr> = match tokio::net::lookup_host((host, 0)).await {
            Ok(it) => it.map(|sa| sa.ip()).collect(),
            Err(_) => Vec::new(),
        };
        self.cache.insert(host.to_string(), v.clone());
        v
    }
}

/// Util::isTrustedProxy: a host name is looked up only for a private or loopback peer.
pub async fn is_trusted_proxy(ip: &str, trusted: &[String], r: &mut Resolver) -> bool {
    let Some(addr) = parse_ip(ip) else { return false };
    let private = is_private_or_reserved(&addr);
    for entry in trusted {
        if parse_ip(entry).is_some() || entry.contains('/') {
            if ip_in_cidr(ip, entry) {
                return true;
            }
            continue;
        }
        if !private {
            continue;
        }
        if r.resolve(entry).await.contains(&addr) {
            return true;
        }
    }
    false
}

static PORT_V6: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[([0-9A-Fa-f:.]+)\](?::[0-9]+)?$").unwrap());
static PORT_V4: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{1,3}(?:\.[0-9]{1,3}){3}):[0-9]+$").unwrap());

fn strip_port(hop: &str) -> String {
    if let Some(c) = PORT_V6.captures(hop) {
        return c[1].to_string();
    }
    if let Some(c) = PORT_V4.captures(hop) {
        return c[1].to_string();
    }
    hop.to_string()
}

/// Util::clientIp. `header_value` is the configured header's value (several
/// lines of it joined with ", "), or None.
pub async fn client_ip(remote: &str, header_value: Option<&str>, trusted: &[String], header_name: &str, r: &mut Resolver) -> String {
    let value = php::trim(header_value.unwrap_or(""));
    if value.is_empty() || trusted.is_empty() || !is_trusted_proxy(remote, trusted, r).await {
        return remote.to_string();
    }
    if header_name != "X-Forwarded-For" {
        return if parse_ip(value).is_some() { value.to_string() } else { remote.to_string() };
    }
    let chain: Vec<&str> = value.split(',').map(php::trim).collect();
    for i in (0..chain.len()).rev() {
        let hop = strip_port(chain[i]);
        if parse_ip(&hop).is_none() {
            return if i == chain.len() - 1 { remote.to_string() } else { strip_port(chain[i + 1]) };
        }
        if !is_trusted_proxy(&hop, trusted, r).await {
            return hop;
        }
    }
    strip_port(chain[0])
}

/// Util::isHttps. This server speaks plain HTTP itself, so only a trusted
/// proxy's X-Forwarded-Proto (its right-most value) can say https.
pub async fn is_https(remote: &str, forwarded_proto: Option<&str>, trusted: &[String], r: &mut Resolver) -> bool {
    let proto = forwarded_proto.unwrap_or("").rsplit(',').next().map(|p| php::trim(p).to_ascii_lowercase()).unwrap_or_default();
    proto == "https" && !trusted.is_empty() && is_trusted_proxy(remote, trusted, r).await
}

pub const MAX_OBJECT_KEYS: usize = 1000;
const MAX_JSON_DEPTH: usize = 64;

/// Util::jsonShapeOk: one linear pass, refusing an object with more than
/// MAX_OBJECT_KEYS keys or nesting past MAX_JSON_DEPTH. Bodies under 16 KB skip it.
pub fn json_shape_ok(raw: &[u8]) -> bool {
    let len = raw.len();
    if len < 16384 {
        return true;
    }
    let mut keys = vec![0usize; MAX_JSON_DEPTH + 2];
    let mut is_object = vec![false; MAX_JSON_DEPTH + 2];
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < len {
        match raw[i..].iter().position(|&c| matches!(c, b'"' | b'{' | b'}' | b'[' | b']')) {
            None => break,
            Some(p) => i += p,
        }
        let c = raw[i];
        if c == b'"' {
            let mut j = i + 1;
            loop {
                match raw[j..].iter().position(|&c| c == b'"') {
                    None => return true, // not JSON; json_decode says so
                    Some(p) => j += p,
                }
                let mut backslashes = 0;
                let mut k = j - 1;
                while k > i && raw[k] == b'\\' {
                    backslashes += 1;
                    k -= 1;
                }
                if backslashes % 2 == 0 {
                    break;
                }
                j += 1;
            }
            if depth > 0 && is_object[depth] {
                let mut n = j + 1;
                while n < len && matches!(raw[n], b' ' | b'\n' | b'\r' | b'\t') {
                    n += 1;
                }
                if n < len && raw[n] == b':' {
                    keys[depth] += 1;
                    if keys[depth] > MAX_OBJECT_KEYS {
                        return false;
                    }
                }
            }
            i = j + 1;
        } else if c == b'{' || c == b'[' {
            depth += 1;
            if depth > MAX_JSON_DEPTH {
                return false;
            }
            is_object[depth] = c == b'{';
            keys[depth] = 0;
            i += 1;
        } else {
            depth = depth.saturating_sub(1);
            i += 1;
        }
    }
    true
}

/// Util::holdUntil: wait until the request is `floor_ms` old.
pub async fn hold_until(start: tokio::time::Instant, floor_ms: u64) {
    tokio::time::sleep_until(start + std::time::Duration::from_millis(floor_ms)).await;
}

/// Util::constantTimeJitter: 80-220 ms.
pub async fn constant_time_jitter() {
    let us: u64 = rand::random_range(80_000..=220_000);
    tokio::time::sleep(std::time::Duration::from_micros(us)).await;
}
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib util`
Expected: all pass. If `localhost` doesn't resolve to 127.0.0.1 on this machine, check `/etc/hosts`; don't change the test.

- [ ] **Step 5: Commit**

```bash
git add src/util.rs src/lib.rs
git commit -m "Port Util.php helpers with their PHP test cases

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 4: `config.rs` — defaults, TOML, env, problems, typed settings

**Files:**
- Create: `src/config.rs`, `config.example.toml`
- Modify: `src/lib.rs` (add `pub mod config;`)

**Interfaces:**
- Consumes: `php::{to_string, is_int, empty, int_cast, values, trim}`, `util::{filter_validate_email, parse_ip}`.
- Produces:
  - `pub type Env = std::collections::HashMap<String, String>;`
  - `pub fn env_snapshot() -> Env` (every `SUBMARINE_*` variable)
  - `pub fn config_path(env: &Env) -> PathBuf`
  - `pub fn defaults() -> Value`
  - `pub fn load_value(env: &Env, file_text: Option<&str>) -> Result<Value, String>` (Err is the TOML parse error)
  - `pub fn problems(c: &Value) -> Vec<String>`
  - `pub fn typed(c: &Value) -> Config` (only after `problems` is empty)
  - `pub fn load(env: &Env) -> Result<Config, Vec<String>>`
  - `pub struct Config { pub db: DbConfig, pub signup: String, pub max_accounts: i64, pub base_path: String, pub token_ttl_seconds: i64, pub security: Security, pub mail: Mail, pub admin: Admin, pub quota: Quota, pub limits: Limits, pub listen: std::net::SocketAddr }` — all fields listed in Step 3. Derives `Clone, Debug`.

- [ ] **Step 1: Write the failing tests** (port of PHP `tests/config-test.php`; the README and docker-compose checks are phase 3)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    fn at<'a>(c: &'a Value, path: &[&str]) -> &'a Value {
        path.iter().fold(c, |v, k| &v[*k])
    }

    #[test]
    fn every_setting_reaches_its_place() {
        let cases: Vec<(&str, &str, Vec<&str>, Value)> = vec![
            ("SUBMARINE_DB_HOST", "db.example", vec!["db", "host"], json!("db.example")),
            ("SUBMARINE_DB_PORT", "3307", vec!["db", "port"], json!(3307)),
            ("SUBMARINE_DB_NAME", "n1", vec!["db", "name"], json!("n1")),
            ("SUBMARINE_DB_USER", "u1", vec!["db", "user"], json!("u1")),
            ("SUBMARINE_DB_PASSWORD", "p1", vec!["db", "password"], json!("p1")),
            ("SUBMARINE_TOKEN_PEPPER", &"ab".repeat(20), vec!["security", "token_pepper"], json!("ab".repeat(20))),
            ("SUBMARINE_SIGNUP", "open", vec!["signup"], json!("open")),
            ("SUBMARINE_MAX_ACCOUNTS", "12", vec!["max_accounts"], json!(12)),
            ("SUBMARINE_BASE_PATH", "/sub/", vec!["base_path"], json!("/sub")),
            ("SUBMARINE_TRUSTED_PROXIES", "10.0.0.1, caddy", vec!["security", "trusted_proxies"], json!(["10.0.0.1", "caddy"])),
            ("SUBMARINE_CLIENT_IP_HEADER", "X-Real-IP", vec!["security", "client_ip_header"], json!("X-Real-IP")),
            ("SUBMARINE_KEYS_NEED_PASSWORD", "1", vec!["security", "keys_need_password"], json!(true)),
            ("SUBMARINE_MAIL_TRANSPORT", "smtp", vec!["mail", "transport"], json!("smtp")),
            ("SUBMARINE_MAIL_FROM", "a@b.example", vec!["mail", "from_address"], json!("a@b.example")),
            ("SUBMARINE_MAIL_FROM_NAME", "Name\r\nX: y", vec!["mail", "from_name"], json!("NameX: y")),
            ("SUBMARINE_SMTP_HOST", "smtp.example", vec!["mail", "smtp_host"], json!("smtp.example")),
            ("SUBMARINE_SMTP_PORT", "465", vec!["mail", "smtp_port"], json!(465)),
            ("SUBMARINE_SMTP_SECURITY", "TLS", vec!["mail", "smtp_security"], json!("tls")),
            ("SUBMARINE_SMTP_USER", "user", vec!["mail", "smtp_user"], json!("user")),
            ("SUBMARINE_SMTP_PASSWORD", "secret", vec!["mail", "smtp_password"], json!("secret")),
            ("SUBMARINE_SMTP_VERIFY_PEER", "false", vec!["mail", "smtp_verify_peer"], json!(false)),
            ("SUBMARINE_MAIL_PER_HOUR", "55", vec!["mail", "per_hour"], json!(55)),
            ("SUBMARINE_ADMIN_PASSWORD_HASH", "$2y$10$abc", vec!["admin", "password_hash"], json!("$2y$10$abc")),
            ("SUBMARINE_ADMIN_PATH", "/manage/", vec!["admin", "path"], json!("/manage")),
            ("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "yes", vec!["admin", "allow_http_local"], json!(true)),
            ("SUBMARINE_QUOTA_MB", "7", vec!["quota", "bytes"], json!(7 * 1024 * 1024)),
            ("SUBMARINE_QUOTA_RECORDS", "300", vec!["quota", "records"], json!(300)),
            ("SUBMARINE_QUOTA_PROFILES", "9", vec!["quota", "profiles"], json!(9)),
            ("SUBMARINE_QUOTA_SHARES", "4", vec!["quota", "shares"], json!(4)),
            ("SUBMARINE_TOKEN_TTL_DAYS", "30", vec!["token_ttl_seconds"], json!(30 * 86400)),
            ("SUBMARINE_LOGIN_FLOOR_MS", "1500", vec!["limits", "login_fail_floor_ms"], json!(1500)),
            ("SUBMARINE_LISTEN", "127.0.0.1:9000", vec!["listen"], json!("127.0.0.1:9000")),
        ];
        for (name, value, path, want) in cases {
            let c = load_value(&env(&[(name, value)]), None).unwrap();
            assert_eq!(at(&c, &path), &want, "{name}");
        }
    }

    #[test]
    fn shares_follow_account_quotas() {
        let c = load_value(&env(&[("SUBMARINE_QUOTA_MB", "3"), ("SUBMARINE_QUOTA_RECORDS", "111")]), None).unwrap();
        assert_eq!((&c["quota"]["share_bytes"], &c["quota"]["share_records"]), (&json!(3 * 1024 * 1024), &json!(111)));
        let c = load_value(&env(&[]), Some("[quota]\nbytes = 1000\nrecords = 7\n")).unwrap();
        assert_eq!((&c["quota"]["share_bytes"], &c["quota"]["share_records"]), (&json!(1000), &json!(7)));
        let c = load_value(&env(&[]), Some("[quota]\nbytes = 1000\nshare_bytes = 5\n")).unwrap();
        assert_eq!(c["quota"]["share_bytes"], json!(5));
    }

    #[test]
    fn empty_values_keep_the_default() {
        let c = load_value(&env(&[("SUBMARINE_TOKEN_TTL_DAYS", ""), ("SUBMARINE_SMTP_VERIFY_PEER", "")]), None).unwrap();
        assert_eq!((&c["token_ttl_seconds"], &c["mail"]["smtp_verify_peer"]), (&json!(90 * 86400), &json!(true)));
    }

    #[test]
    fn env_overrides_the_file_and_the_file_overrides_defaults() {
        let c = load_value(&env(&[("SUBMARINE_DB_NAME", "fromenv")]), Some("[db]\nname = \"fromfile\"\nuser = \"u\"\n")).unwrap();
        assert_eq!((&c["db"]["name"], &c["db"]["user"], &c["db"]["host"]), (&json!("fromenv"), &json!("u"), &json!("127.0.0.1")));
    }

    #[test]
    fn a_word_where_a_number_belongs_is_kept_and_named() {
        let c = load_value(&env(&[("SUBMARINE_DB_PORT", "abc"), ("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20))]), None).unwrap();
        assert_eq!(c["db"]["port"], json!("abc"));
        assert_eq!(problems(&c), vec!["SUBMARINE_DB_PORT must be a port number.".to_string()]);
    }

    fn base() -> Value {
        load_value(&env(&[("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20)), ("SUBMARINE_MAIL_TRANSPORT", "smtp"),
            ("SUBMARINE_MAIL_FROM", "a@b.example"), ("SUBMARINE_SMTP_HOST", "smtp.example")]), None).unwrap()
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
        for bad in [json!([0, 60]), json!([5]), json!([5, "60"]), json!({"a": 5, "b": 60}), json!(5), json!([5, 0])] {
            let mut x = c.clone();
            x["limits"]["rate_ip_login"] = bad.clone();
            assert!(has(&x, "limits.rate_ip_login"), "{bad}");
        }
    }

    #[test]
    fn the_spec_differences() {
        let mut x = base();
        x["mail"]["transport"] = json!("mail");
        assert!(problems(&x).contains(&"SUBMARINE_MAIL_TRANSPORT must be 'off' or 'smtp'.".to_string()));
        let mut x = base();
        x["admin"]["password_hash"] = json!("not-a-hash");
        assert!(problems(&x).contains(&"SUBMARINE_ADMIN_PASSWORD_HASH is not a password hash. Make one with: submarine-sync-server admin hash-password".to_string()));
        let mut x = base();
        x["listen"] = json!("nowhere");
        assert!(problems(&x).contains(&"SUBMARINE_LISTEN must be an address and port, for example 0.0.0.0:8080.".to_string()));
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
        let c = load_value(&env(&[("SUBMARINE_TOKEN_PEPPER", &"cd".repeat(20)), ("SUBMARINE_SIGNUP", "open")]), None).unwrap();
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
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib config`
Expected: compile errors.

- [ ] **Step 3: Implement `src/config.rs`**

Port PHP `src/lib/Config.php` (all 370 lines). Required pieces:

1. `defaults()` returns `serde_json::json!({...})` with exactly the keys, values and order of PHP `Config::defaults()`, plus `"listen": "0.0.0.0:8080"` as the last top-level key. `token_ttl_seconds` is `7776000` (90 days). `quota.bytes` and `share_bytes` are `5242880`. The limits are copied value by value, including `account_mail_floor_ms: 400` and every `rate_*` pair.
2. `merge(base: &mut Value, over: &Value)`: for each key in `over`, if both values are objects, recurse; otherwise replace.
3. `load_value`:
   ```rust
   pub fn load_value(env: &Env, file_text: Option<&str>) -> Result<Value, String> {
       let mut c = defaults();
       if let Some(text) = file_text {
           let user: Value = toml::from_str(text).map_err(|e| e.to_string())?;
           merge(&mut c, &user);
           if let Some(uq) = user.get("quota").and_then(Value::as_object) {
               if uq.contains_key("bytes") && !uq.contains_key("share_bytes") { c["quota"]["share_bytes"] = uq["bytes"].clone(); }
               if uq.contains_key("records") && !uq.contains_key("share_records") { c["quota"]["share_records"] = uq["records"].clone(); }
           }
       }
       from_env(&mut c, env);
       Ok(c)
   }
   ```
4. `from_env` follows PHP `Config::fromEnv` line by line. An empty env value counts as unset.
   - `str`: set `Value::String`.
   - `int`: PHP `FILTER_VALIDATE_INT`. After trimming ASCII whitespace the value must match `^[+-]?(0|[1-9][0-9]*)$` and fit `i64`; then set a number, otherwise keep the string.
   - `bool`: true only if the lowercased value is one of `1`, `true`, `yes`, `on`.
   - Special cases, each as in PHP: `SUBMARINE_TOKEN_TTL_DAYS` (`ctype_digit` → days × 86400, otherwise the string), `SUBMARINE_TRUSTED_PROXIES` (split on `,`, trim, drop empty items), `SUBMARINE_QUOTA_MB` (`ctype_digit` → MiB, set both `bytes` and `share_bytes`, otherwise the string in both), `SUBMARINE_QUOTA_RECORDS` (an int to `records`; if `ctype_digit`, also to `share_records`).
   - New: `SUBMARINE_LISTEN` → `listen` (str).
   - Normal forms at the end, each via `php::to_string`:
     - `signup`, `mail.transport`, `mail.smtp_security` → lowercased, `php::trim`;
     - `mail.from_name` → CR, LF and NUL removed;
     - `base_path`, `admin.path` → `php::trim` then trailing `/` removed.
   - Setting a nested key whose parent isn't an object replaces the parent with an empty object first. This must not panic.
5. `problems(c)`: PHP `Config::problems` in the same order, with each message copied verbatim, except:
   - the transport check accepts `off` and `smtp`, with the message `SUBMARINE_MAIL_TRANSPORT must be 'off' or 'smtp'.`;
   - the admin-hash message ends `Make one with: submarine-sync-server admin hash-password`;
   - a final check: `listen` parses as `SocketAddr`, otherwise `SUBMARINE_LISTEN must be an address and port, for example 0.0.0.0:8080.`

   Type rules: "is_int" is `php::is_int`. `(array)` of `trusted_proxies` means: Array → its items; Object → its values; Null → nothing; any other value → a list of that one value. A rate pair is valid only as an Array of exactly two `is_int` values, each ≥ 1. A "password hash" is recognised when it starts with `$2y$` and is 60 bytes long, or starts with `$argon2i$` or `$argon2id$`. `filter_var(..., FILTER_VALIDATE_EMAIL)` is `util::filter_validate_email`.
6. `typed(c)` builds the structs. Strings via `php::to_string`. Validated numbers via `as_i64()`. Unvalidated numbers (`max_json_bytes`, `password_min_length`, `login_fail_threshold`, `lock_duration_seconds`, the `*_ttl` values, the retention values) via `php::int_cast`. Booleans via `!php::empty(...)` (`keys_need_password`, `allow_http_local`, `smtp_verify_peer`). `trusted_proxies` via the `(array)` rule, then `php::to_string`. Rate pairs become `(i64, i64)`.
   ```rust
   #[derive(Clone, Debug)] pub struct DbConfig { pub host: String, pub port: u16, pub name: String, pub user: String, pub password: String }
   #[derive(Clone, Debug)] pub struct Security { pub token_pepper: String, pub trusted_proxies: Vec<String>, pub client_ip_header: String, pub keys_need_password: bool }
   #[derive(Clone, Debug)] pub struct Mail { pub transport: String, pub from_address: String, pub from_name: String, pub smtp_host: String, pub smtp_port: u16, pub smtp_security: String, pub smtp_user: String, pub smtp_password: String, pub smtp_verify_peer: bool, pub per_hour: i64 }
   #[derive(Clone, Debug)] pub struct Admin { pub password_hash: String, pub path: String, pub allow_http_local: bool }
   #[derive(Clone, Debug)] pub struct Quota { pub bytes: i64, pub records: i64, pub profiles: i64, pub shares: i64, pub share_bytes: i64, pub share_records: i64 }
   #[derive(Clone, Debug)] pub struct Limits {
       pub max_json_bytes: usize, pub password_min_length: usize,
       pub rate_ip_global: (i64, i64), pub rate_ip_signup: (i64, i64), pub rate_ip_login: (i64, i64), pub rate_ip_verify: (i64, i64),
       pub rate_ip_request_reset: (i64, i64), pub rate_ip_request_login: (i64, i64), pub rate_email_signup: (i64, i64),
       pub rate_email_login_attempt: (i64, i64), pub rate_email_request_reset: (i64, i64), pub rate_email_request_login: (i64, i64),
       pub rate_user_global: (i64, i64), pub login_fail_threshold: i64, pub lock_duration_seconds: i64,
       pub login_fail_floor_ms: u64, pub account_mail_floor_ms: u64, pub verify_token_ttl: i64, pub invite_token_ttl: i64,
       pub claim_token_ttl: i64, pub reset_token_ttl: i64, pub login_token_ttl: i64, pub pending_user_max_age: i64,
       pub audit_retain_seconds: i64, pub audit_anon_retain_seconds: i64, pub rate_limit_retain_seconds: i64,
   }
   ```
7. `env_snapshot()` collects `std::env::vars()` whose keys start with `SUBMARINE_`. `config_path(env)` returns `SUBMARINE_CONFIG_FILE` when it is non-empty, otherwise `config.toml` next to `std::env::current_exe()`. `load(env)`: a file that doesn't exist (`NotFound`) is skipped; any other read error, and any TOML error, becomes `vec![format!("{}: {err}", path.display())]`; otherwise run `problems`, then `typed`.

- [ ] **Step 4: Write `config.example.toml`**

The same settings as PHP `config.example.php`, in TOML, with its comments translated line for line. Replace `php bin/admin.php hash-password` with `submarine-sync-server admin hash-password`. Add a commented `# listen = "0.0.0.0:8080"`. Leave out the `mail()` transport option.

- [ ] **Step 5: Add a test that the example parses without problems once a pepper is set**

```rust
#[test]
fn the_example_file_loads() {
    let text = include_str!("../config.example.toml");
    let c = load_value(&env(&[("SUBMARINE_TOKEN_PEPPER", &"ef".repeat(20))]), Some(text)).unwrap();
    assert_eq!(problems(&c), Vec::<String>::new());
}
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --lib config`
Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add src/config.rs src/lib.rs config.example.toml
git commit -m "Port Config.php: TOML file, env overrides, problems

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 5: `db.rs`, `migrate`, and a dev database

**Files:**
- Create: `src/db.rs`, `src/cli/migrate.rs`, `scripts/dev-db.sh`, `tests/common/mod.rs`, `tests/db_test.rs`
- Modify: `src/lib.rs` (add `pub mod db;`), `src/cli/mod.rs` (add `pub mod migrate;` and the `"migrate"` arm)

**Interfaces:**
- Consumes: `config::{Config, DbConfig, load, env_snapshot}`.
- Produces:
  - `pub fn tune(o: MySqlConnectOptions) -> MySqlConnectOptions` (the PDO-like options)
  - `pub fn connect_options(c: &DbConfig) -> MySqlConnectOptions`
  - `pub fn pool(c: &Config) -> MySqlPool` (lazy, up to 32 connections, 5 s acquire timeout, `fix_sql_mode` after connect)
  - `pub async fn cli_pool(c: &Config) -> Result<MySqlPool, sqlx::Error>` (one connection, connects at once)
  - `pub async fn fix_sql_mode(conn: &mut MySqlConnection) -> Result<(), sqlx::Error>`
  - Row helpers, generic over `I: sqlx::ColumnIndex<MySqlRow> + Copy`: `pub fn int(row: &MySqlRow, i: I) -> i64`, `opt_int -> Option<i64>`, `string -> String`, `opt_string -> Option<String>`, `datetime -> String` (`%Y-%m-%d %H:%M:%S`)
  - `pub fn error_number(e: &sqlx::Error) -> Option<u16>`, `pub fn sqlstate(e: &sqlx::Error) -> Option<String>`, `pub fn is_unavailable(e: &sqlx::Error) -> bool`
  - `pub async fn cli::migrate::apply_schema(pool: &MySqlPool) -> Result<(usize, Vec<String>, usize), sqlx::Error>` (statements run, columns/tables changed, table count)
  - `pub async fn cli::migrate::run(args: &[String]) -> i32`
  - Test helper `tests/common/mod.rs`: `pub async fn test_pool() -> Option<MySqlPool>` (None, and a printed note, when `SUBMARINE_TEST_DB_URL` is unset; otherwise it runs `apply_schema`), `pub fn uniq(prefix: &str) -> String`

- [ ] **Step 1: Write `scripts/dev-db.sh`**

```sh
#!/bin/sh
# A MariaDB for the Rust integration tests. Use:  eval "$(scripts/dev-db.sh)"
# It is disposable: the tests write to it freely.
set -eu
name=submarine-dev-db
if ! docker ps --format '{{.Names}}' | grep -qx "$name"; then
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker run -d --name "$name" -p 127.0.0.1:13306:3306 \
    -e MARIADB_DATABASE=submarine_test -e MARIADB_USER=submarine -e MARIADB_PASSWORD=submarine \
    -e MARIADB_ROOT_PASSWORD=root --tmpfs /var/lib/mysql mariadb:11.4.12 >/dev/null
fi
until docker exec "$name" healthcheck.sh --connect --innodb_initialized >/dev/null 2>&1; do sleep 1; done
echo "export SUBMARINE_TEST_DB_URL=mysql://submarine:submarine@127.0.0.1:13306/submarine_test"
```
Run: `chmod +x scripts/dev-db.sh && eval "$(scripts/dev-db.sh)"`

- [ ] **Step 2: Write the failing DB tests** — `tests/common/mod.rs` and `tests/db_test.rs`

```rust
// tests/common/mod.rs
#![allow(dead_code)]
use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions};
use std::str::FromStr;

pub async fn test_pool() -> Option<MySqlPool> {
    let Ok(url) = std::env::var("SUBMARINE_TEST_DB_URL") else {
        eprintln!("SUBMARINE_TEST_DB_URL is not set: skipped (eval \"$(scripts/dev-db.sh)\")");
        return None;
    };
    let opts = submarine_sync_server::db::tune(MySqlConnectOptions::from_str(&url).expect("a mysql:// URL"));
    let pool = MySqlPoolOptions::new()
        .max_connections(8)
        .after_connect(|c, _| Box::pin(async move { submarine_sync_server::db::fix_sql_mode(c).await }))
        .connect_with(opts)
        .await
        .expect("the test database");
    submarine_sync_server::cli::migrate::apply_schema(&pool).await.expect("schema");
    Some(pool)
}

pub fn uniq(prefix: &str) -> String {
    format!("{prefix}-{}", submarine_sync_server::util::random_token(6))
}
```

```rust
// tests/db_test.rs
mod common;
use submarine_sync_server::db;

#[tokio::test]
async fn session_behaves_like_pdo() {
    let Some(pool) = common::test_pool().await else { return };
    let mode: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode").fetch_one(&pool).await.unwrap();
    assert!(!mode.contains("PIPES_AS_CONCAT") && !mode.contains("ANSI_QUOTES"), "{mode}");
    let tz: String = sqlx::query_scalar("SELECT @@SESSION.time_zone").fetch_one(&pool).await.unwrap();
    let global: String = sqlx::query_scalar("SELECT @@GLOBAL.time_zone").fetch_one(&pool).await.unwrap();
    assert_eq!(tz, global);
}

#[tokio::test]
async fn row_helpers_decode_every_integer_kind() {
    let Some(pool) = common::test_pool().await else { return };
    let row = sqlx::query(
        "SELECT CAST(7 AS UNSIGNED) AS u, COUNT(*) AS n, COALESCE(SUM(LENGTH('ab')), 0) AS s, \
         CAST(5 AS SIGNED) AS i, NULL AS z, 'x' AS t, CAST('2026-01-02 03:04:05' AS DATETIME) AS d",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(db::int(&row, "u"), 7);
    assert_eq!(db::int(&row, "n"), 1);
    assert_eq!(db::int(&row, "s"), 2);
    assert_eq!(db::int(&row, "i"), 5);
    assert_eq!(db::opt_int(&row, "z"), None);
    assert_eq!(db::string(&row, "t"), "x");
    assert_eq!(db::datetime(&row, "d"), "2026-01-02 03:04:05");
    let id_row = sqlx::query("SELECT id, failed_login_count FROM users LIMIT 1").fetch_optional(&pool).await.unwrap();
    if let Some(r) = id_row {
        assert!(db::int(&r, "id") > 0); // INT UNSIGNED
    }
}

#[tokio::test]
async fn upserts_report_changed_rows_like_pdo() {
    let Some(pool) = common::test_pool().await else { return };
    let email = format!("{}@example.com", common::uniq("rc"));
    let q = r#"INSERT INTO users (email, status) VALUES (?, "pending") ON DUPLICATE KEY UPDATE id = id"#;
    assert_eq!(sqlx::query(q).bind(&email).execute(&pool).await.unwrap().rows_affected(), 1);
    assert_eq!(sqlx::query(q).bind(&email).execute(&pool).await.unwrap().rows_affected(), 0);
}

#[tokio::test]
async fn schema_applies_twice() {
    let Some(pool) = common::test_pool().await else { return };
    let (_, changed, tables) = submarine_sync_server::cli::migrate::apply_schema(&pool).await.unwrap();
    assert!(changed.is_empty());
    assert!(tables >= 15);
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --test db_test`
Expected: compile errors.

- [ ] **Step 4: Implement `src/db.rs`**

```rust
//! Bootstrap::connect: a MySQL session that behaves like PHP's PDO one.

use crate::config::{Config, DbConfig};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlPool, MySqlPoolOptions, MySqlRow, MySqlSslMode};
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
    tune(MySqlConnectOptions::new().host(&c.host).port(c.port).database(&c.name).username(&c.user).password(&c.password))
}

/// The queries write text in double quotes ("active"), which ANSI_QUOTES would read as names.
pub async fn fix_sql_mode(conn: &mut MySqlConnection) -> Result<(), sqlx::Error> {
    let mode: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode").fetch_one(&mut *conn).await?;
    let modes: Vec<&str> = mode.split(',').collect();
    let keep: Vec<&str> = modes.iter().copied().filter(|m| !m.is_empty() && *m != "ANSI_QUOTES" && *m != "ANSI").collect();
    if keep.len() != modes.len() {
        sqlx::query("SET SESSION sql_mode = ?").bind(keep.join(",")).execute(&mut *conn).await?;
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
        _ => row.try_get_unchecked::<String, _>(i).ok().map(|s| crate::php::int_from_str(&s)),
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
    if opt_int(row, i).is_some() && raw.type_info().name().contains("INT") {
        return opt_int(row, i).map(|v| v.to_string());
    }
    row.try_get_unchecked::<String, _>(i).ok()
}

pub fn string<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> String {
    opt_string(row, i).unwrap_or_default()
}

pub fn datetime<I: ColumnIndex<MySqlRow> + Copy>(row: &MySqlRow, i: I) -> String {
    row.try_get::<chrono::NaiveDateTime, _>(i).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
}

/// The server's error number (errorInfo[1]): 1020, 1205, 1213, ...
pub fn error_number(e: &sqlx::Error) -> Option<u16> {
    e.as_database_error()?.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>().map(|d| d.number())
}

/// The SQLSTATE (PDOException::getCode()): "23000", "42S02", "40001", ...
pub fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()?.code().map(|c| c.into_owned())
}

/// The database can't be reached (PHP answers 503 db_unavailable then).
pub fn is_unavailable(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) | sqlx::Error::Tls(_) | sqlx::Error::PoolClosed)
}
```
If the row-helper test shows a different type name for a column kind (for example for `COUNT(*)`), add that name to the `match`. Don't change the SQL.

- [ ] **Step 5: Implement `src/cli/migrate.rs`**

Port PHP `bin/migrate.php:22-116`:
- Argument rules: each argument must match `^--wait=([0-9]+)$`, otherwise print `Unknown option: {arg}` to stderr and exit 2.
- Load the config with `config::load(&config::env_snapshot())`. On error, print `The settings need attention:\n  - ` followed by the problems joined by `\n  - `, to stderr, and exit 1. A file/TOML error is printed the same way.
- Connect with `db::cli_pool`. Retry every 2 s until the deadline. Past it, print `Could not connect to the database: {e}` and exit 1.
- `apply_schema(pool)`:
  - `include_str!("../../schema.sql")`;
  - remove `(?m)^\s*--.*$`;
  - split on `;\s*(?:\r?\n|$)`;
  - run each non-empty trimmed statement with `sqlx::raw_sql(stmt).execute(pool)`;
  - then run the three upgrade steps of PHP `migrate.php:76-109` with the same `information_schema` queries and `ALTER` texts, collecting the names it prints;
  - count the tables with `SHOW TABLES`.
- Print `Database ready: {done} statements run, {n} tables` + (`; updated: a, b` if any) + `.`, and exit 0.

Add the `"migrate" => rt.block_on(migrate::run(rest))` arm in `cli/mod.rs`.

- [ ] **Step 6: Run the tests (with the dev DB)**

Run: `eval "$(scripts/dev-db.sh)" && cargo test --test db_test`
Expected: 4 passed.
Run: `SUBMARINE_DB_HOST=127.0.0.1 SUBMARINE_DB_PORT=13306 SUBMARINE_DB_NAME=submarine_test SUBMARINE_DB_PASSWORD=submarine SUBMARINE_TOKEN_PEPPER=$(openssl rand -hex 32) cargo run -q -- migrate --wait=5`
Expected: `Database ready: 15 statements run, 15 tables.`
Run: `cargo run -q -- migrate --bogus; echo $?`
Expected: `Unknown option: --bogus` and `2`.

- [ ] **Step 7: Commit**

```bash
git add src/db.rs src/cli scripts/dev-db.sh tests/common tests/db_test.rs src/lib.rs
git commit -m "Add the PDO-like database layer and migrate

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 6: `rate_limit.rs` and `audit.rs`

**Files:**
- Create: `src/rate_limit.rs`, `src/audit.rs`, `tests/rate_limit_test.rs`
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `db::int`, `util::{now, rate_key_ip}`, `php::mb_substr`.
- Produces:
  - `pub fn rate_limit::key(bucket: &str) -> String`
  - `pub async fn rate_limit::hit(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error>`
  - `pub async fn rate_limit::count(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error>`
  - `pub async fn rate_limit::reset(pool: &MySqlPool, bucket: &str) -> Result<(), sqlx::Error>`
  - (`enforce` comes in Task 7, since it builds an `ApiError`)
  - `#[derive(Clone, Copy)] pub enum audit::Mode { Web, Cli }`, `pub const audit::ANON_FAILURES_PER_HOUR: i64 = 60;`
  - `pub async fn audit::log(pool: &MySqlPool, mode: Mode, user_id: Option<i64>, email: Option<&str>, ip: &str, event: &str, success: bool, detail: Option<&str>) -> Result<(), sqlx::Error>`

- [ ] **Step 1: Write the failing tests**

Unit tests in `src/rate_limit.rs` (the RateLimit part of PHP `tests/json-shape-test.php`):
```rust
#[cfg(test)]
mod tests {
    use super::key;
    #[test]
    fn bucket_keys() {
        let short = "login:email:alice@example.com";
        assert_eq!(key(short), short);
        let long = format!("signup:email:{}@example.com", "a".repeat(160));
        let (k1, k2) = (key(&long), key(&format!("{long}x")));
        assert!(k1.len() <= 191);
        assert_ne!(k1, k2);
        assert_eq!(k1, key(&long));
        assert!(key(&format!("loginlink:email:{}", "b".repeat(191))).len() <= 191);
    }
}
```

`tests/rate_limit_test.rs`:
```rust
mod common;
use submarine_sync_server::{audit, rate_limit};

#[tokio::test]
async fn hits_count_up_and_count_reads() {
    let Some(pool) = common::test_pool().await else { return };
    let b = common::uniq("rl");
    assert_eq!(rate_limit::hit(&pool, &b, 60).await.unwrap(), 1);
    assert_eq!(rate_limit::hit(&pool, &b, 60).await.unwrap(), 2);
    assert_eq!(rate_limit::count(&pool, &b, 60).await.unwrap(), 2);
    rate_limit::reset(&pool, &b).await.unwrap();
    assert_eq!(rate_limit::count(&pool, &b, 60).await.unwrap(), 0);
}

#[tokio::test]
async fn parallel_hits_each_see_their_own_count() {
    let Some(pool) = common::test_pool().await else { return };
    let b = common::uniq("rlp");
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (p, b) = (pool.clone(), b.clone());
        set.spawn(async move { rate_limit::hit(&p, &b, 3600).await.unwrap() });
    }
    let mut got: Vec<i64> = set.join_all().await;
    got.sort();
    assert_eq!(got, (1..=20).collect::<Vec<_>>());
}

#[tokio::test]
async fn anonymous_failures_are_capped_per_hour_on_the_web_only() {
    let Some(pool) = common::test_pool().await else { return };
    let ip = format!("198.51.100.{}", rand_octet());
    sqlx::query("DELETE FROM rate_limits WHERE bucket = ?").bind(format!("audit:anon:{ip}")).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM auth_events WHERE ip_address = ?").bind(&ip).execute(&pool).await.unwrap();
    for _ in 0..65 {
        audit::log(&pool, audit::Mode::Web, None, None, &ip, "invalid_token", false, Some("unknown")).await.unwrap();
    }
    audit::log(&pool, audit::Mode::Cli, None, None, &ip, "x", false, None).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_events WHERE ip_address = ?").bind(&ip).fetch_one(&pool).await.unwrap();
    assert_eq!(n, 61);
}

fn rand_octet() -> u8 {
    rand::random_range(1..=254)
}
```
Add `rand = "0.10.4"` under `[dev-dependencies]` too if the test can't see the main dependency (integration tests can use the crate's dependencies only through the crate itself; adding it to dev-dependencies is the simple fix).

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test rate_limit_test && cargo test --lib rate_limit`
Expected: compile errors.

- [ ] **Step 3: Implement**

`src/rate_limit.rs` ports PHP `src/lib/RateLimit.php`:
```rust
//! Fixed-window rate limiter kept in the database (RateLimit.php).

use crate::{db, util};
use sha2::{Digest, Sha256};
use sqlx::mysql::MySqlPool;

/// Past 120 characters a bucket name is cut and ends in a hash of the whole.
pub fn key(bucket: &str) -> String {
    if bucket.len() <= 120 {
        return bucket.to_string();
    }
    let cut = &bucket.as_bytes()[..55];
    format!("{}#{}", String::from_utf8_lossy(cut), hex::encode(Sha256::digest(bucket.as_bytes())))
}

fn window_start(window: i64) -> i64 {
    util::now() / window * window
}

/// One hit in the current window; the count this hit made. The upsert and
/// LAST_INSERT_ID() must run on one connection.
pub async fn hit(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query(
        "INSERT INTO rate_limits (bucket, window_start, hits) VALUES (?, ?, LAST_INSERT_ID(1))
             ON DUPLICATE KEY UPDATE hits = LAST_INSERT_ID(hits + 1)",
    )
    .bind(key(bucket))
    .bind(window_start(window))
    .execute(&mut *conn)
    .await?;
    let row = sqlx::query("SELECT LAST_INSERT_ID()").fetch_one(&mut *conn).await?;
    Ok(db::int(&row, 0))
}

pub async fn count(pool: &MySqlPool, bucket: &str, window: i64) -> Result<i64, sqlx::Error> {
    let row = sqlx::query("SELECT COALESCE(SUM(hits), 0) FROM rate_limits WHERE bucket = ? AND window_start >= ?")
        .bind(key(bucket))
        .bind(window_start(window))
        .fetch_one(pool)
        .await?;
    Ok(db::int(&row, 0))
}

pub async fn reset(pool: &MySqlPool, bucket: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM rate_limits WHERE bucket = ?").bind(key(bucket)).execute(pool).await?;
    Ok(())
}
```
PHP's `substr($bucket, 0, 55)` cuts bytes. Bucket names are ASCII in practice (emails pass `valid_email`), so the lossy conversion never changes them.

`src/audit.rs` ports PHP `src/lib/Audit.php`. `Mode::Web` is the PHP `$rl !== null` case. When `user_id` is None and `success` is false, hit `audit:anon:{rate_key_ip(ip)}` for 3600 s and skip the insert past `ANON_FAILURES_PER_HOUR`. The insert truncates with `mb_substr`: email 191, ip 45, event 32, detail 255. `created_at` is `util::now()`. Mark it `#[allow(clippy::too_many_arguments)]`.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib rate_limit && cargo test --test rate_limit_test`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/rate_limit.rs src/audit.rs src/lib.rs tests/rate_limit_test.rs Cargo.toml
git commit -m "Port RateLimit and Audit

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 7: HTTP answers and request bodies (`http/response.rs`, `http/body.rs`)

**Files:**
- Create: `src/http/mod.rs`, `src/http/response.rs`, `src/http/body.rs`
- Modify: `src/lib.rs` (add `pub mod http;`), `src/rate_limit.rs` (add `enforce`)

**Interfaces:**
- Consumes: `php::{json_encode, json_decode, int_from_str, trim}`, `util::json_shape_ok`, `rate_limit::hit`.
- Produces:
  ```rust
  pub type After = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>;
  pub struct Reply { pub status: u16, pub body: serde_json::Value, pub headers: Vec<(&'static str, String)>, pub after: Option<After> }
  impl Reply {
      pub fn json(status: u16, body: Value) -> Self;
      pub fn ok(body: Value) -> Self;                       // 200
      pub fn header(self, name: &'static str, value: impl Into<String>) -> Self;
      pub fn then(self, after: impl Future<Output = ()> + Send + 'static) -> Self;
  }
  pub enum ApiError { Reply(Reply), Db(sqlx::Error) }
  impl From<sqlx::Error> for ApiError
  pub fn err(status: u16, code: &str, message: &str) -> ApiError
  pub fn err_extra(status: u16, code: &str, message: &str, extra: serde_json::Map<String, Value>) -> ApiError
  pub type ApiResult = Result<Reply, ApiError>;
  pub fn client_takes_gzip(accept_encoding: Option<&str>) -> bool
  pub fn render(reply: Reply, compression: bool, takes_gzip: bool) -> (axum::response::Response, Option<After>)
  // body.rs
  pub async fn read_json(body: Option<axum::body::Body>, headers: &HeaderMap, max: usize, compression: bool) -> Result<Value, ApiError>
  // rate_limit.rs
  pub async fn enforce(pool: &MySqlPool, bucket: &str, max: i64, window: i64) -> Result<(), ApiError>
  ```

- [ ] **Step 1: Write the failing tests** (in `response.rs` and `body.rs`)

```rust
// response.rs tests
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn h(r: &axum::response::Response, n: &str) -> Option<String> {
        r.headers().get(n).map(|v| v.to_str().unwrap().to_string())
    }

    #[test]
    fn every_json_answer_has_the_security_headers() {
        let (r, _) = render(Reply::ok(json!({"ok": true})), false, false);
        assert_eq!(r.status(), 200);
        assert_eq!(h(&r, "content-type").as_deref(), Some("application/json"));
        assert_eq!(h(&r, "cache-control").as_deref(), Some("no-store"));
        assert_eq!(h(&r, "x-content-type-options").as_deref(), Some("nosniff"));
        assert_eq!(h(&r, "referrer-policy").as_deref(), Some("no-referrer"));
        assert_eq!(h(&r, "x-frame-options").as_deref(), Some("DENY"));
        assert_eq!(h(&r, "content-security-policy").as_deref(), Some("default-src 'none'; frame-ancestors 'none'"));
        assert_eq!(h(&r, "strict-transport-security").as_deref(), Some("max-age=63072000"));
        assert_eq!(h(&r, "accept-encoding"), None);
    }

    #[test]
    fn errors_have_the_php_shape() {
        let ApiError::Reply(rep) = err(404, "no_route", "Not found") else { panic!() };
        assert_eq!(rep.body, json!({"error": "no_route", "message": "Not found"}));
        let mut extra = serde_json::Map::new();
        extra.insert("x".into(), json!(1));
        let ApiError::Reply(rep) = err_extra(400, "a", "b", extra) else { panic!() };
        assert_eq!(crate::php::json_encode(&rep.body), r#"{"error":"a","message":"b","x":1}"#);
    }

    #[test]
    fn gzip_only_when_enabled_asked_and_big() {
        let big = json!({"records": "x".repeat(2000)});
        let (r, _) = render(Reply::ok(big.clone()), true, true);
        assert_eq!(h(&r, "content-encoding").as_deref(), Some("gzip"));
        assert_eq!(h(&r, "accept-encoding").as_deref(), Some("gzip"));
        assert_eq!(h(&r, "vary").as_deref(), Some("Accept-Encoding"));
        let (r, _) = render(Reply::ok(big.clone()), false, true);
        assert_eq!(h(&r, "content-encoding"), None);
        let (r, _) = render(Reply::ok(json!({"a": 1})), true, true);
        assert_eq!(h(&r, "content-encoding"), None);
        assert_eq!(h(&r, "accept-encoding").as_deref(), Some("gzip"));
    }

    #[test]
    fn accept_encoding_q_values() {
        assert!(client_takes_gzip(Some("gzip")));
        assert!(client_takes_gzip(Some("br, GZIP;q=0.5")));
        assert!(!client_takes_gzip(Some("gzip;q=0, identity")));
        assert!(!client_takes_gzip(None));
    }
}
```

```rust
// body.rs tests
#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn hdrs(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }
    fn gz(b: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::new(6));
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }
    async fn read(b: Vec<u8>, h: HeaderMap, max: usize, comp: bool) -> Result<Value, (u16, String)> {
        let len = b.len();
        let mut h = h;
        if !h.contains_key("content-length") && len > 0 {
            h.insert("content-length", HeaderValue::from(len));
        }
        read_json(Some(axum::body::Body::from(b)), &h, max, comp).await.map_err(|e| match e {
            ApiError::Reply(r) => (r.status, r.body["error"].as_str().unwrap().to_string()),
            ApiError::Db(_) => (0, "db".into()),
        })
    }

    #[tokio::test]
    async fn plain_json() {
        let v = read(br#"{"a":"b"}"#.to_vec(), hdrs(&[("content-type", "application/json; charset=utf-8")]), 100, false).await.unwrap();
        assert_eq!(v["a"], "b");
        assert_eq!(read(Vec::new(), hdrs(&[]), 100, false).await.unwrap(), serde_json::json!({}));
        assert_eq!(read(b"nope".to_vec(), hdrs(&[("content-type", "application/json")]), 100, false).await.unwrap(), serde_json::json!({}));
    }

    #[tokio::test]
    async fn refusals() {
        let j = ("content-type", "application/json");
        assert_eq!(read(vec![b' '; 101], hdrs(&[j]), 100, false).await.unwrap_err(), (413, "body_too_large".into()));
        assert_eq!(read(b"a=b".to_vec(), hdrs(&[("content-type", "application/x-www-form-urlencoded")]), 100, false).await.unwrap_err(), (415, "unsupported_media_type".into()));
        assert_eq!(read(b"{}".to_vec(), hdrs(&[j, ("content-encoding", "br")]), 100, true).await.unwrap_err(), (415, "unsupported_content_encoding".into()));
        assert_eq!(read(gz(b"{}"), hdrs(&[j, ("content-encoding", "gzip")]), 100, false).await.unwrap_err(), (415, "unsupported_content_encoding".into()));
        let flood = format!("{{{}}}", (0..2000).map(|n| format!("\"k{n}\":1")).collect::<Vec<_>>().join(","));
        assert_eq!(read(flood.into_bytes(), hdrs(&[j]), 1 << 20, false).await.unwrap_err(), (400, "bad_body".into()));
    }

    #[tokio::test]
    async fn gzip_bodies() {
        let j = ("content-type", "application/json");
        let g = ("content-encoding", "gzip");
        let v = read(gz(br#"{"a":1}"#), hdrs(&[j, g]), 100, true).await.unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(read(b"not gzip".to_vec(), hdrs(&[j, g]), 100, true).await.unwrap_err(), (400, "bad_body".into()));
        let max = 4 * 1024 * 1024;
        let over = format!("{{\"pad\":\"{}\"}}", "x".repeat(max));
        assert_eq!(read(gz(over.as_bytes()), hdrs(&[j, g]), max, true).await.unwrap_err(), (413, "body_too_large".into()));
        let bomb = gz(&vec![0u8; 200 * 1024 * 1024]);
        let t = std::time::Instant::now();
        assert_eq!(read(bomb, hdrs(&[j, g]), max, true).await.unwrap_err(), (400, "bad_body".into()));
        assert!(t.elapsed().as_secs() < 2);
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib http`
Expected: compile errors.

- [ ] **Step 3: Implement `response.rs`**

```rust
//! Util::sendJson / sendError / jsonHeaders.

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use flate2::{write::GzEncoder, Compression};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;

pub type After = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub headers: Vec<(&'static str, String)>,
    pub after: Option<After>,
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Reply { status, body, headers: Vec::new(), after: None }
    }
    pub fn ok(body: Value) -> Self {
        Self::json(200, body)
    }
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
    /// Work done after the answer has gone out (PHP sendJsonThenContinue).
    pub fn then(mut self, after: impl Future<Output = ()> + Send + 'static) -> Self {
        self.after = Some(Box::pin(after));
        self
    }
}

pub enum ApiError {
    Reply(Reply),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError::Db(e)
    }
}

pub type ApiResult = Result<Reply, ApiError>;

/// The error shape every endpoint uses: { error, message, ...extra }.
pub fn err(status: u16, code: &str, message: &str) -> ApiError {
    err_extra(status, code, message, Map::new())
}

pub fn err_extra(status: u16, code: &str, message: &str, extra: Map<String, Value>) -> ApiError {
    let mut body = json!({"error": code, "message": message});
    if let Value::Object(m) = &mut body {
        m.extend(extra);
    }
    ApiError::Reply(Reply::json(status, body))
}

/// Whether Accept-Encoding takes gzip (q above 0).
pub fn client_takes_gzip(accept_encoding: Option<&str>) -> bool {
    for part in accept_encoding.unwrap_or("").split(',') {
        let bits: Vec<&str> = part.split(';').map(str::trim).collect();
        if !bits[0].eq_ignore_ascii_case("gzip") {
            continue;
        }
        let mut q = 1.0f64;
        for p in &bits[1..] {
            if p.len() >= 2 && p[..2].eq_ignore_ascii_case("q=") {
                q = p[2..].trim().parse().unwrap_or(0.0);
            }
        }
        return q > 0.0;
    }
    false
}

/// The answer, with PHP's headers; gzipped when `compression` is on for this
/// endpoint, the client takes gzip and the JSON is 1024 bytes or more.
pub fn render(reply: Reply, compression: bool, takes_gzip: bool) -> (Response, Option<After>) {
    let json = crate::php::json_encode(&reply.body);
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let (bytes, gz) = if compression && json.len() >= 1024 && takes_gzip {
        let mut e = GzEncoder::new(Vec::new(), Compression::new(6));
        let ok = e.write_all(json.as_bytes()).is_ok();
        match (ok, e.finish()) {
            (true, Ok(b)) => (b, true),
            _ => (json.into_bytes(), false),
        }
    } else {
        (json.into_bytes(), false)
    };
    let mut resp = (status, bytes).into_response();
    let h = resp.headers_mut();
    let mut set = |k: &'static str, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set("content-type", "application/json");
    set("cache-control", "no-store");
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "no-referrer");
    set("x-frame-options", "DENY");
    set("content-security-policy", "default-src 'none'; frame-ancestors 'none'");
    set("strict-transport-security", "max-age=63072000");
    if compression {
        set("accept-encoding", "gzip");
        set("vary", "Accept-Encoding");
    }
    if gz {
        set("content-encoding", "gzip");
    }
    for (k, v) in &reply.headers {
        set(k, v);
    }
    (resp, reply.after)
}
```

- [ ] **Step 4: Implement `body.rs`**

Port PHP `Util::readJson` (`Util.php:121-162`) exactly:

```rust
//! Util::readJson.

use super::response::{ApiError, err};
use axum::http::HeaderMap;
use flate2::read::GzDecoder;
use serde_json::{Map, Value};
use std::io::Read;

fn header(h: &HeaderMap, name: &str) -> String {
    h.get_all(name).iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(", ")
}

/// PHP's gzdecode($raw, $max) inflates in growing rounds and gives up once a
/// round starts past the cap. A body that finishes inflating within twice the
/// cap is judged by its size afterwards (413); one that doesn't is refused as
/// unreadable (400).
fn gunzip(raw: &[u8], max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut d = GzDecoder::new(raw).take((2 * max + 1) as u64);
    d.read_to_end(&mut out).ok()?;
    if out.len() > 2 * max { None } else { Some(out) }
}

pub async fn read_json(body: Option<axum::body::Body>, headers: &HeaderMap, max: usize, compression: bool) -> Result<Value, ApiError> {
    let too_large = || err(413, "body_too_large", &format!("Body exceeds {max} bytes"));
    let len = crate::php::int_from_str(&header(headers, "content-length"));
    if len > max as i64 {
        return Err(too_large());
    }
    let ctype = header(headers, "content-type");
    let is_json = crate::php::trim(ctype.split(';').next().unwrap_or("")).eq_ignore_ascii_case("application/json");
    if len > 0 && !is_json {
        return Err(err(415, "unsupported_media_type", "Send the body as application/json"));
    }
    let encoding = crate::php::trim(&header(headers, "content-encoding")).to_ascii_lowercase();
    let gzipped = encoding == "gzip";
    if !encoding.is_empty() && encoding != "identity" && !(gzipped && compression) {
        return Err(err(415, "unsupported_content_encoding", "Send the body uncompressed"));
    }
    let raw = match body {
        None => Vec::new(),
        Some(b) => match axum::body::to_bytes(b, max + 1).await {
            Ok(bytes) => bytes.to_vec(),
            Err(_) => return Err(too_large()),
        },
    };
    if raw.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    if raw.len() > max {
        return Err(too_large());
    }
    if !is_json {
        return Err(err(415, "unsupported_media_type", "Send the body as application/json"));
    }
    let raw = if gzipped {
        let Some(out) = gunzip(&raw, max) else {
            return Err(err(400, "bad_body", "The gzipped body could not be read, or is too large"));
        };
        if out.len() > max {
            return Err(too_large());
        }
        out
    } else {
        raw
    };
    if !crate::util::json_shape_ok(&raw) {
        return Err(err(400, "bad_body", "The body has an object with too many keys"));
    }
    Ok(crate::php::json_decode(&raw))
}
```
`src/http/mod.rs`: `pub mod body; pub mod response; pub mod pipeline;`. Pipeline comes in Task 8; until then declare only `body` and `response`.

- [ ] **Step 5: Add `rate_limit::enforce`**

```rust
/// Count a hit; past `max` in the window, 429 (the bucket isn't named: it can hold an email or an address).
pub async fn enforce(pool: &MySqlPool, bucket: &str, max: i64, window: i64) -> Result<(), crate::http::response::ApiError> {
    if hit(pool, bucket, window).await? > max {
        let crate::http::response::ApiError::Reply(r) = crate::http::response::err(429, "rate_limited", "Too many requests, slow down") else { unreachable!() };
        return Err(crate::http::response::ApiError::Reply(r.header("retry-after", window.to_string())));
    }
    Ok(())
}
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --lib http`
Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add src/http src/lib.rs src/rate_limit.rs
git commit -m "Port the JSON answers and request body rules

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 8: The request pipeline, `serve`, and `/health`

**Files:**
- Create: `src/http/pipeline.rs`, `src/cli/serve.rs`, `src/routes/mod.rs`, `tests/pipeline_test.rs`
- Modify: `src/http/mod.rs`, `src/cli/mod.rs`, `src/lib.rs` (add `pub mod routes;`)

**Interfaces:**
- Consumes: everything above.
- Produces:
  ```rust
  pub struct AppState { pub config: Arc<Config>, pub pool: MySqlPool, pub tasks: tokio_util::task::TaskTracker }
  pub struct Ctx {
      pub state: Arc<AppState>, pub start: tokio::time::Instant, pub method: Method,
      pub route: String,      // after base_path, before /api is taken off
      pub path: String,       // what handlers match on
      pub query: Option<String>, pub headers: HeaderMap, pub remote: String, pub ip: String, pub rl_ip: String,
      pub compression: bool,  // Util::enableCompression() for this request
      body: Option<axum::body::Body>,
  }
  impl Ctx {
      pub fn cfg(&self) -> &Config; pub fn pool(&self) -> &MySqlPool;
      pub fn header(&self, name: &str) -> Option<String>;          // several lines joined with ", "
      pub async fn read_json(&mut self, max: usize) -> Result<Value, ApiError>;
      pub fn enable_compression(&mut self);
      pub async fn hold_until(&self, floor_ms: u64);
      pub async fn audit(&self, user_id: Option<i64>, email: Option<&str>, event: &str, success: bool, detail: Option<&str>) -> Result<(), sqlx::Error>; // Mode::Web, ctx.ip
  }
  pub fn router(state: Arc<AppState>) -> axum::Router;
  pub fn strip_base(path: &str, base: &str) -> Option<String>;   // None: outside the base path
  pub fn strip_api(path: &str) -> String;
  pub async fn routes::dispatch(ctx: &mut Ctx) -> ApiResult;     // grows in later tasks
  pub async fn cli::serve::run(args: &[String]) -> i32;
  ```

- [ ] **Step 1: Write the failing tests**

Unit tests in `pipeline.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base_path_and_api_prefix() {
        assert_eq!(strip_base("/health", ""), Some("/health".into()));
        assert_eq!(strip_base("/submarine", "/submarine"), Some("/".into()));
        assert_eq!(strip_base("/submarine/health", "/submarine"), Some("/health".into()));
        assert_eq!(strip_base("/submarineX/health", "/submarine"), None);
        assert_eq!(strip_base("/health", "/submarine"), None);
        assert_eq!(strip_api("/api/health"), "/health");
        assert_eq!(strip_api("/api"), "/");
        assert_eq!(strip_api("/apix/health"), "/apix/health");
        assert_eq!(strip_api("/health"), "/health");
    }
}
```

`tests/pipeline_test.rs`, using `tower::ServiceExt::oneshot` and `MockConnectInfo`:
```rust
mod common;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::Request;
use std::{net::SocketAddr, sync::Arc};
use submarine_sync_server::{config, http::pipeline};
use tower::ServiceExt;

async fn app(extra: &[(&str, &str)]) -> Option<axum::Router> {
    let pool = common::test_pool().await?;
    let mut env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))].into_iter().collect();
    for (k, v) in extra {
        env.insert(k.to_string(), v.to_string());
    }
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let state = Arc::new(pipeline::AppState { config: Arc::new(c), pool, tasks: Default::default() });
    Some(pipeline::router(state).layer(MockConnectInfo(SocketAddr::from(([203, 0, 113, rand::random_range(1..=254)], 5555)))))
}

async fn get(app: &axum::Router, path: &str) -> (u16, serde_json::Value) {
    let r = app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

#[tokio::test]
async fn health_and_routing() {
    let Some(app) = app(&[]).await else { return };
    let (s, b) = get(&app, "/health").await;
    assert_eq!((s, b["ok"].as_bool()), (200, Some(true)));
    assert_eq!(get(&app, "/api/health").await.0, 200);
    let (s, b) = get(&app, "/nope").await;
    assert_eq!((s, b["error"].as_str()), (404, Some("no_route")));
    let r = app.clone().oneshot(Request::post("/health").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn base_path() {
    let Some(app) = app(&[("SUBMARINE_BASE_PATH", "/submarine")]).await else { return };
    assert_eq!(get(&app, "/submarine/health").await.0, 200);
    assert_eq!(get(&app, "/submarine/api/health").await.0, 200);
    assert_eq!(get(&app, "/health").await.0, 404);
    assert_eq!(get(&app, "/submarineX/health").await.0, 404);
}
```
Add `rand` to `[dev-dependencies]` if Task 6 didn't.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib pipeline && cargo test --test pipeline_test`
Expected: compile errors.

- [ ] **Step 3: Implement `pipeline.rs`**

`handle` follows PHP `src/api.php:27-38` and `:164-205`, then `routes::dispatch`, then `:793-808`:

```rust
pub fn router(state: Arc<AppState>) -> Router {
    Router::new().fallback(handle).with_state(state)
}

async fn handle(State(state): State<Arc<AppState>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request) -> Response {
    let start = tokio::time::Instant::now();
    let remote = match addr.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        ip => ip,
    }
    .to_string();
    let (parts, body) = req.into_parts();
    let cfg = state.config.clone();
    let mut resolver = util::Resolver::default();
    let header_value = joined(&parts.headers, &cfg.security.client_ip_header);
    let ip = util::client_ip(&remote, header_value.as_deref(), &cfg.security.trusted_proxies, &cfg.security.client_ip_header, &mut resolver).await;
    let rl_ip = util::rate_key_ip(&ip);
    let mut ctx = Ctx { state: state.clone(), start, method: parts.method, route: String::new(), path: String::new(),
        query: parts.uri.query().map(str::to_string), headers: parts.headers, remote, ip, rl_ip, compression: false, body: Some(body) };
    let raw_path = parts.uri.path().to_string();
    let result = run(&mut ctx, &raw_path).await;
    let reply = match result {
        Ok(r) => r,
        Err(ApiError::Reply(r)) => r,
        Err(ApiError::Db(e)) => db_error_reply(&e),
    };
    let takes_gzip = response::client_takes_gzip(ctx.header("accept-encoding").as_deref());
    let (resp, after) = response::render(reply, ctx.compression, takes_gzip);
    if let Some(job) = after {
        state.tasks.spawn(job);
    }
    resp
}
```
- `run` does:
  1. The global limit (`api.php:164-177`): `hit("global:ip:{rl_ip}", window)`. If the count is `max + 1`, `audit(None, None, "rate_limited", false, Some("global"))`. Past `max`, return 429 `rate_limited` with `Slow down (too many requests from this address)` and `Retry-After: {window}`.
  2. `strip_base` (outside the base path → 404 `no_route` `Not found`). Set `ctx.route`, then `ctx.path = strip_api(&route)`.
  3. The admin panel branch from `api.php:197-202`, as a comment for phase 2. In phase 1, fall through.
  4. `routes::dispatch(ctx).await`.
- `db_error_reply(e)` ports the catch at `api.php:794-808`:
  - `error_number` in `[1020, 1205, 1213]` → `eprintln!("[submarine] busy: {e}")`, 503 `busy` `The server was busy; try again.` with `Retry-After: 1`;
  - `db::is_unavailable(e)` → `eprintln!("[submarine] database connection failed: {e}")`, 503 `db_unavailable` `The database is not reachable.`;
  - anything else → `eprintln!("[submarine] {e}")`, 500 `internal` `Internal server error`.
- `strip_base(path, base)`: `base` empty → `Some(path)`; `path == base` → `Some("/")`; `path.starts_with(&format!("{base}/"))` → `Some(rest)`; otherwise `None`. An empty request path counts as `/`.
- `strip_api(path)`: remove `^/api(?=/|$)`; an empty result becomes `/`.
- `Ctx::read_json` → `body::read_json(self.body.take(), &self.headers, max, self.compression)`.

`src/routes/mod.rs`:
```rust
pub mod auth;
pub mod sharing;
pub mod sync;

use crate::http::pipeline::Ctx;
use crate::http::response::{ApiResult, Reply, err};
use axum::http::Method;
use serde_json::json;

/// api.php's routes, in its order. Each later task adds its arms here.
pub async fn dispatch(ctx: &mut Ctx) -> ApiResult {
    let m = ctx.method.clone();
    let path = ctx.path.clone();
    match (m, path.as_str()) {
        (Method::GET, "/health") => Ok(Reply::ok(json!({"ok": true, "time": crate::util::now()}))),
        _ => Err(err(404, "no_route", "Not found")),
    }
}
```
Create `routes/auth.rs`, `routes/sync.rs`, `routes/sharing.rs` as empty modules (`//! …` doc line only) so the crate compiles.

- [ ] **Step 4: Implement `cli/serve.rs`**

```rust
pub async fn run(_args: &[String]) -> i32 {
    let config = match crate::config::load(&crate::config::env_snapshot()) {
        Ok(c) => c,
        Err(problems) => {
            for p in problems {
                eprintln!("[submarine] config: {p}");
            }
            return 1;
        }
    };
    let pool = crate::db::pool(&config);
    let listener = match tokio::net::TcpListener::bind(config.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[submarine] could not listen on {}: {e}", config.listen);
            return 1;
        }
    };
    let state = std::sync::Arc::new(crate::http::pipeline::AppState { config: std::sync::Arc::new(config), pool, tasks: Default::default() });
    let app = crate::http::pipeline::router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let served = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await;
    state.tasks.close();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), state.tasks.wait()).await;
    if let Err(e) = served {
        eprintln!("[submarine] {e}");
        return 1;
    }
    0
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
}
```
Add the `"serve"` arm in `cli/mod.rs`.

- [ ] **Step 5: Run the tests**

Run: `cargo test --lib pipeline && cargo test --test pipeline_test`
Expected: all pass.
Run: `SUBMARINE_TOKEN_PEPPER=short cargo run -q -- serve; echo $?`
Expected: a `[submarine] config: SUBMARINE_TOKEN_PEPPER ...` line and `1`.

- [ ] **Step 6: Commit**

```bash
git add src tests/pipeline_test.rs Cargo.toml
git commit -m "Add the request pipeline, serve and /health

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 9: The parity harness

**Files:**
- Create: `tests/parity/` (`README.md`, `Dockerfile`, `compose.yml`, `run.sh`, `toml.php`, `write-toml.php`, `lib.php`, `harness-test.php`, `php-lib/*.php`, the copied suites), `scripts/parity.sh`

**Interfaces:**
- Produces the `lib.php` API the suites use. Unchanged: `check`, `done`, `section`, `clearRL`, `req`, `api`, `race`, `rec`, `stamp`, `rows`, `one`, `mkuser`, `mkpending`, `mktoken`, `waitFor`, `wipe`, `setConfig`, `restoreConfig`, `header_of`, plus `$pdo` and `$cfg`. New: `cli(string ...$args): array` (now runs `BIN admin ...`), `bin_run(array $argv, string $stdin = ''): array`, `expectStartFailure(array $over): array`, `server_start()`, `server_stop()`.
- `scripts/parity.sh [suite ...]` builds the release binary and runs the suites; it exits non-zero if any suite fails.

- [ ] **Step 1: Copy the PHP pieces**

```bash
mkdir -p tests/parity/php-lib
cp /home/suddy/submarine-sync-server/src/lib/*.php tests/parity/php-lib/
for f in api-test auth-test delta-test gzip-test mail-test smoke-test admin-test lib fake-smtp; do
  cp /home/suddy/submarine-sync-server/tests/$f.php tests/parity/
done
```
`json-shape-test.php` and `config-test.php` are not copied: Tasks 3, 4 and 6 ported them to Rust.

- [ ] **Step 2: Write `tests/parity/toml.php`** (shared by `lib.php` and `write-toml.php`)

```php
<?php
// The Rust server's settings: a PHP settings array written as TOML.
declare(strict_types=1);

function toml_value($v): string
{
    if (is_bool($v)) return $v ? 'true' : 'false';
    if (is_int($v)) return (string) $v;
    if (is_float($v)) return is_finite($v) ? var_export($v, true) : '0';
    if (is_array($v)) return '[' . implode(', ', array_map('toml_value', array_values($v))) . ']';
    return json_encode((string) $v, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
}

function toml_of(array $a, string $prefix = ''): string
{
    $out = '';
    $tables = [];
    foreach ($a as $k => $v) {
        if (is_array($v) && $v !== [] && !array_is_list($v)) {
            $tables[$k] = $v;
            continue;
        }
        $out .= json_encode((string) $k) . ' = ' . toml_value($v) . "\n";
    }
    foreach ($tables as $k => $v) {
        $name = ($prefix === '' ? '' : $prefix . '.') . json_encode((string) $k);
        $out .= "\n[$name]\n" . toml_of($v, $name);
    }
    return $out;
}

/** The PHP settings file as TOML for the server, listening where the tests send requests. */
function write_toml_for(string $phpFile, string $tomlFile, string $base): void
{
    $arr = require $phpFile;
    $u = parse_url($base);
    $arr['listen'] = ($u['host'] ?? '127.0.0.1') . ':' . ($u['port'] ?? 80);
    $tmp = $tomlFile . '.tmp-' . bin2hex(random_bytes(4));
    file_put_contents($tmp, toml_of($arr));
    chmod($tmp, 0600);
    rename($tmp, $tomlFile);
}
```

`tests/parity/write-toml.php`:
```php
<?php
declare(strict_types=1);
require __DIR__ . '/toml.php';
$php = (string) getenv('SUBMARINE_CONFIG_FILE');
write_toml_for($php, $php . '.toml', (string) (getenv('SUBMARINE_TEST_URL') ?: 'http://127.0.0.1:18120'));
```

- [ ] **Step 3: Change `tests/parity/lib.php`**

Each change goes at the matching place in the copied file:

1. Replace `const ROOT = __DIR__ . '/..';` and the two `require`/`registerAutoload` lines with:
   ```php
   const ROOT = __DIR__;
   require ROOT . '/php-lib/Bootstrap.php';
   require ROOT . '/toml.php';
   \Submarine\Lib\Bootstrap::registerAutoload();
   ```
2. After the `CFG_ORIG` definition, add:
   ```php
   define('BIN', (string) getenv('SUBMARINE_TEST_BIN'));
   if (BIN === '' || !is_file(BIN)) {
       fwrite(STDERR, "Set SUBMARINE_TEST_BIN to the submarine-sync-server binary.\n");
       exit(2);
   }
   define('TOML_FILE', CFG_FILE . '.toml');
   define('SERVER_LOG', (string) (getenv('SUBMARINE_TEST_SERVER_LOG') ?: '/dev/null'));
   ```
3. Rename the existing `writeConfig` to `write_config_file` (same body). Add:
   ```php
   /** Replace the settings and restart the server with them (it reads them only when it starts). */
   function writeConfig(string $text): void
   {
       write_config_file($text);
       server_stop();
       server_start();
   }
   function server_env(): array
   {
       return ['PATH' => (string) getenv('PATH'), 'SUBMARINE_CONFIG_FILE' => TOML_FILE];
   }
   $GLOBALS['server'] = null;
   function server_start(): void
   {
       write_toml_for(CFG_FILE, TOML_FILE, BASE);
       $p = proc_open([BIN, 'serve'], [0 => ['file', '/dev/null', 'r'], 1 => ['file', SERVER_LOG, 'a'], 2 => ['file', SERVER_LOG, 'a']], $pipes, null, server_env());
       $GLOBALS['server'] = $p;
       $u = parse_url(BASE);
       $until = microtime(true) + 15;
       while (microtime(true) < $until) {
           $st = proc_get_status($p);
           if (!$st['running']) {
               fwrite(STDERR, "The server did not start (exit {$st['exitcode']}); see " . SERVER_LOG . "\n");
               exit(2);
           }
           $s = @fsockopen($u['host'] ?? '127.0.0.1', (int) ($u['port'] ?? 80), $errno, $errstr, 0.2);
           if ($s) {
               fclose($s);
               return;
           }
           usleep(50000);
       }
       fwrite(STDERR, "The server did not listen within 15 s\n");
       exit(2);
   }
   function server_stop(): void
   {
       $p = $GLOBALS['server'] ?? null;
       if (!$p) return;
       proc_terminate($p, 15);
       $until = microtime(true) + 10;
       while (proc_get_status($p)['running'] && microtime(true) < $until) usleep(20000);
       if (proc_get_status($p)['running']) proc_terminate($p, 9);
       proc_close($p);
       $GLOBALS['server'] = null;
   }
   /** Run the binary with the test settings: [exit code, stdout and stderr together]. */
   function bin_run(array $argv, string $stdin = ''): array
   {
       write_toml_for(CFG_FILE, TOML_FILE, BASE);
       $p = proc_open([BIN, ...$argv], [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['redirect', 1]], $pipes, null, server_env());
       fwrite($pipes[0], $stdin);
       fclose($pipes[0]);
       $out = (string) stream_get_contents($pipes[1]);
       fclose($pipes[1]);
       $rc = proc_close($p);
       return [$rc, rtrim($out, "\n")];
   }
   /** Start the server with these settings and expect it to refuse: [exit code, what it printed]. The normal server is back afterwards. */
   function expectStartFailure(array $over): array
   {
       $base = require CFG_FILE . '.orig-for-tests';
       write_config_file("<?php\nreturn " . var_export(array_replace_recursive($base, $over), true) . ";\n");
       server_stop();
       write_toml_for(CFG_FILE, TOML_FILE, BASE);
       $p = proc_open([BIN, 'serve'], [0 => ['file', '/dev/null', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, server_env());
       $until = microtime(true) + 10;
       $rc = -1;
       do {
           $st = proc_get_status($p);
           if (!$st['running']) { $rc = $st['exitcode']; break; }
           usleep(20000);
       } while (microtime(true) < $until);
       if ($rc === -1) proc_terminate($p, 9);
       $out = stream_get_contents($pipes[1]) . stream_get_contents($pipes[2]);
       proc_close($p);
       restoreConfig();
       return [$rc, (string) $out];
   }
   ```
4. Replace the body of `cli()` with `return bin_run(['admin', ...$args]);` and update its comment.
5. In the `register_shutdown_function` that puts the config back, call `write_config_file(CFG_ORIG)` (not `writeConfig`). Then register a second shutdown function, `static function (): void { server_stop(); }`.
6. At the end of the file's top-level code (after `$pdo` is made and the shutdown functions are registered), call `server_start();`.

- [ ] **Step 4: Write `tests/parity/harness-test.php`**

```php
<?php
// The harness itself: the server starts, takes new settings, refuses bad ones; the command line runs.
//   php tests/parity/harness-test.php
declare(strict_types=1);
require __DIR__ . '/lib.php';

section('the server answers');
$r = req('GET', '/health');
check('/health', [$r['code'], $r['json']['ok'] ?? null], [200, true]);

section('new settings mean a restart');
setConfig(['base_path' => '/submarine']);
check('/submarine/health after setConfig', req('GET', '/submarine/health')['code'], 200);
check('/health is outside the base path now', req('GET', '/health')['code'], 404);
restoreConfig();
check('/health after restoreConfig', req('GET', '/health')['code'], 200);

section('bad settings: no start');
[$rc, $err] = expectStartFailure(['security' => ['token_pepper' => 'short']]);
check('exit 1, and the problem is printed', [$rc, str_contains($err, 'SUBMARINE_TOKEN_PEPPER')], [1, true]);
check('the normal server is back', req('GET', '/health')['code'], 200);

section('the command line');
[$rc, $out] = bin_run(['migrate']);
check('migrate', [$rc, str_contains($out, 'Database ready')], [0, true]);

done();
```

- [ ] **Step 5: Write the container, the runner and the script**

`tests/parity/Dockerfile`:
```dockerfile
FROM php:8.4-cli-trixie
RUN set -eux; \
    apt-get update; apt-get install -y --no-install-recommends openssl; rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pdo_mysql
```

`tests/parity/compose.yml`:
```yaml
name: submarine-parity
services:
  db:
    image: mariadb:11.4.12
    environment:
      MARIADB_DATABASE: submarine_test
      MARIADB_USER: submarine
      MARIADB_PASSWORD: submarine
      MARIADB_ROOT_PASSWORD: root
    tmpfs: [/var/lib/mysql]
    healthcheck:
      test: ["CMD", "healthcheck.sh", "--connect", "--innodb_initialized"]
      interval: 2s
      timeout: 5s
      retries: 60
  runner:
    build: .
    depends_on:
      db: { condition: service_healthy }
    working_dir: /work
    volumes:
      - ../..:/work:ro
      - ../../target/parity:/out
    environment:
      SUBMARINE_TEST_DISPOSABLE: "1"
      SUBMARINE_TEST_BIN: /work/target/release/submarine-sync-server
```

`tests/parity/run.sh`:
```sh
#!/bin/sh
# Inside the runner container: settings, tables, then the suites (all, or the ones named).
set -u
mkdir -p /tmp/parity
cat > /tmp/parity/test-config.php <<'PHP'
<?php
return [
    'db' => ['host' => 'db', 'port' => 3306, 'name' => 'submarine_test', 'user' => 'submarine', 'password' => 'submarine'],
    'security' => ['token_pepper' => 'parity-pepper-0123456789abcdef0123456789abcdef'],
];
PHP
export SUBMARINE_CONFIG_FILE=/tmp/parity/test-config.php
export SUBMARINE_TEST_URL=http://127.0.0.1:18120
export SUBMARINE_TEST_SERVER_LOG=/out/server.log
TOML=/tmp/parity/test-config.php.toml
: > /out/server.log
php tests/parity/write-toml.php
SUBMARINE_CONFIG_FILE=$TOML "$SUBMARINE_TEST_BIN" migrate --wait=60 || exit 1

suites=${*:-harness-test api-test auth-test delta-test gzip-test mail-test admin-cli-test smoke-test}
failed=""
for s in $suites; do
  echo "==== $s"
  if [ "$s" = smoke-test ]; then
    SUBMARINE_CONFIG_FILE=$TOML "$SUBMARINE_TEST_BIN" serve >>/out/server.log 2>&1 &
    pid=$!
    php -r 'for ($i = 0; $i < 150 && !@fsockopen("127.0.0.1", 18120); $i++) usleep(100000);'
    SUBMARINE_TEST_URL=http://127.0.0.1:18120 \
    SUBMARINE_TEST_ADMIN_CMD="env SUBMARINE_CONFIG_FILE=$TOML $SUBMARINE_TEST_BIN admin" \
      php tests/parity/smoke-test.php || failed="$failed $s"
    kill "$pid"; wait "$pid" 2>/dev/null
  else
    php "tests/parity/$s.php" || failed="$failed $s"
  fi
done
if [ -n "$failed" ]; then echo "FAILED:$failed"; exit 1; fi
echo "ALL SUITES PASS"
```

`scripts/parity.sh`:
```sh
#!/bin/sh
# Run the PHP repo's end-to-end suites against this server, in Docker.
#   scripts/parity.sh                 every suite
#   scripts/parity.sh delta-test      one or more by name
# The server's log is kept in target/parity/server.log.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
mkdir -p target/parity
compose="docker compose -f tests/parity/compose.yml"
trap '$compose down -v --remove-orphans >/dev/null 2>&1' EXIT
$compose build -q runner
$compose up -d --wait db
$compose run --rm -T runner sh tests/parity/run.sh "$@"
```
Run: `chmod +x scripts/parity.sh tests/parity/run.sh`

- [ ] **Step 6: Make the four kinds of change to the copied suites** (each one recorded in `tests/parity/README.md`)

1. **Startup failure instead of 500 `misconfigured`.**
   - `api-test.php:139-141`: replace the `setConfig(['signup' => 'open'])` line, the `req` after it and the check with:
     ```php
     [$rc, $err] = expectStartFailure(['signup' => 'open']);
     check('open needs mail: the server refuses to start with that setting', [$rc, str_contains($err, 'SUBMARINE_SIGNUP=open needs mail')], [1, true]);
     ```
   - `api-test.php:421-432`: replace the whole section with:
     ```php
     section('bad settings stop the server from starting');
     [$rc, $err] = expectStartFailure(['security' => ['token_pepper' => 'short']]);
     check('a short pepper: it does not start, and says which setting', [$rc, str_contains($err, 'SUBMARINE_TOKEN_PEPPER')], [1, true]);
     [$rc, $err] = expectStartFailure(['admin' => ['password_hash' => 'not-a-hash']]);
     check('a bad admin hash: it does not start', [$rc, str_contains($err, 'SUBMARINE_ADMIN_PASSWORD_HASH')], [1, true]);
     [$rc, $err] = expectStartFailure(['admin' => ['password_hash' => password_hash('x', PASSWORD_DEFAULT), 'path' => '/sync/admin']]);
     check('an admin path under the API: it does not start', [$rc, str_contains($err, 'SUBMARINE_ADMIN_PATH')], [1, true]);
     check('back to normal', req('GET', '/health')['code'], 200);
     ```
2. **No `mail` transport.** `grep -n "'transport' => 'mail'" tests/parity/*.php` finds nothing; record that in the README.
3. **`admin-test.php` split.** Create `tests/parity/admin-cli-test.php`:
   ```php
   <?php
   // The admin command line (the panel is phase 2: admin-test.php).
   //   php tests/parity/admin-cli-test.php
   declare(strict_types=1);
   require __DIR__ . '/lib.php';

   wipe();
   [$rc, $out] = cli('invite', 'bob@stage.test');
   check('an invitation from the command line', [$rc, str_contains($out, 'Invitation for bob@stage.test')], [0, true]);

   section('invitations at one moment: no deadlock');
   $invited = fn (string $like) => [
       (int) one('SELECT COUNT(*) FROM users WHERE email LIKE ? AND status = "pending"', [$like]),
       (int) one('SELECT COUNT(*) FROM verify_tokens v JOIN users u ON u.id = v.user_id WHERE u.email LIKE ? AND v.purpose = "invite"', [$like]),
   ];
   ```
   Then append, unchanged, PHP `tests/admin-test.php:168-180` (the eight concurrent invites), with the `proc_open` line changed to:
   ```php
       $p = proc_open([BIN, 'admin', 'invite', "many-$i@stage.test"], [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, server_env());
   ```
   Then PHP `tests/admin-test.php:255-327` (the "the command line" section through `done();`), with these replacements:
   - lines 279-292 (the two `hash-password` runs) become:
     ```php
     [$rc, $out] = bin_run(['admin', 'hash-password'], "a long admin password\na long admin password\n");
     preg_match("/SUBMARINE_ADMIN_PASSWORD_HASH='([^']+)'/", $out, $m);
     check('hash-password prints a hash that matches', password_verify('a long admin password', $m[1] ?? ''), true);
     [$rc, $out] = bin_run(['admin', 'hash-password'], "short\nshort\n");
     check('a short admin password is refused', [$rc, str_contains($out, '12 characters')], [1, true]);
     ```
   - each `exec(escapeshellarg(PHP_BINARY) . ' ' . escapeshellarg(ROOT . '/bin/cron.php') . ' 2>&1', $out, $rc);` becomes `[$rc, $o] = bin_run(['cron']); $out = explode("\n", $o);`;
   - the `migrate.php` exec becomes `[$rc, $o] = bin_run(['migrate']); $out = explode("\n", $o);`.

   In `tests/parity/admin-test.php`, delete lines 168-180 and 255-326 (now in the CLI suite), and add at the top: `// Phase 2: the web admin panel. Not in run.sh's default list until then.`
4. **In-process PHP checks moved to Rust** (Tasks 3, 4, 6; Task 10 for the dummy hash):
   - `api-test.php`: delete the `validEmail` loop (`:219-225`, keeping the HTTP check after it at `:226-228`); the in-process part of the client IP section (`:434-466`, the `$ipCase` closure, its checks and the `isHttps` checks; keep the `section(...)` line only if something HTTP-level is left, otherwise delete it too); and the `stamp rule` section (`:503-517`).
   - `auth-test.php`: delete the `dummyHash` check (`:83-84`) and the `rateKeyIp` loop (`:228-237`). The cron `exec` at `:579` becomes `[$cronRc, $o] = bin_run(['cron']); $cronOut = explode("\n", $o);`.

- [ ] **Step 7: Write `tests/parity/README.md`**

It records:
- the source commit `8fcd6f5`;
- that `php-lib/` exists only to compute settings in the test process;
- the two-file settings scheme (a PHP array file, from which `lib.php` writes TOML for the server);
- `scripts/parity.sh` usage and the server log location;
- every change above, file by file, with the spec's change kind (1-4).

- [ ] **Step 8: Run the harness test**

Run: `scripts/parity.sh harness-test`
Expected: every check `PASS`, `ALL PASS`, then `ALL SUITES PASS`.
Run: `scripts/parity.sh api-test 2>&1 | grep -c '^PASS'`
Expected: it runs to the end. Most checks fail until Tasks 12-17; it must not crash.

- [ ] **Step 9: Commit**

```bash
git add tests/parity scripts/parity.sh
git commit -m "Add the parity harness: the PHP suites against the Rust server

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 10: `auth.rs` — tokens, password checks, the lockout

**Files:**
- Create: `src/auth.rs`, `tests/auth_test.rs`
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `Ctx`, `util::hash_token`, `audit`, `db`.
- Produces:
  ```rust
  pub const BCRYPT_COST: u32 = 12;
  pub const DUMMY_HASH: &str = "$2y$12$Ul8mg3GWqYwspSW2GscX4OqUNnC0XF6oNjrnmvy8y.lBlZ/YTiSDu";
  pub async fn password_hash(password: &str) -> String;
  pub async fn password_verify(password: &str, hash: &str) -> bool;
  pub fn needs_rehash(hash: &str) -> bool;
  pub struct Caller { pub user_id: i64, pub email: String, pub token_hash: String }
  pub fn read_auth_token(headers: &HeaderMap) -> String;
  pub async fn require_auth(ctx: &Ctx) -> Result<Caller, ApiError>;
  pub async fn record_failed_login(pool: &MySqlPool, cfg: &Config, user_id: i64) -> Result<bool, sqlx::Error>;
  pub async fn confirm_password(pool: &MySqlPool, cfg: &Config, user_id: i64, given: &str) -> Result<bool, sqlx::Error>;
  pub async fn clear_failed_logins(pool: &MySqlPool, user_id: i64, ip: &str) -> Result<(), sqlx::Error>;
  ```

- [ ] **Step 1: Write the failing tests** (unit tests in `auth.rs`)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[tokio::test]
    async fn new_hashes_are_2y_cost_12_and_php_hashes_verify() {
        let h = password_hash("correct horse 1").await;
        assert!(h.starts_with("$2y$12$") && h.len() == 60, "{h}");
        assert!(password_verify("correct horse 1", &h).await);
        assert!(!password_verify("wrong", &h).await);
        assert!(!needs_rehash(&h));
        assert!(needs_rehash("$2y$10$ayFmJjNLWeoP6V0OuGZ.aODZVRCTu08j07Y4smSZH.QN7R2WE1LCe"));
    }

    #[tokio::test]
    async fn the_dummy_hash_has_todays_cost_and_matches_nothing() {
        assert!(DUMMY_HASH.starts_with(&format!("$2y${BCRYPT_COST:02}$")));
        assert!(!password_verify("", DUMMY_HASH).await);
        assert!(!password_verify("password", DUMMY_HASH).await);
    }

    #[tokio::test]
    async fn bcrypt_reads_72_bytes_like_php() {
        let long = "a".repeat(100);
        let h = password_hash(&long[..72]).await;
        assert!(password_verify(&long, &h).await);
    }

    #[test]
    fn tokens_come_from_x_auth_token_first() {
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("Bearer bbb"));
        assert_eq!(read_auth_token(&h), "bbb");
        h.insert("x-auth-token", HeaderValue::from_static(" aaa "));
        assert_eq!(read_auth_token(&h), "aaa");
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("bearer ccc"));
        assert_eq!(read_auth_token(&h), "ccc");
        h.insert("authorization", HeaderValue::from_static("Basic x"));
        assert_eq!(read_auth_token(&h), "");
        let mut h = HeaderMap::new();
        h.insert("x-auth-token", HeaderValue::from_static("0"));
        h.insert("authorization", HeaderValue::from_static("Bearer ddd"));
        assert_eq!(read_auth_token(&h), "ddd", "PHP's empty('0') skips the header");
    }
}
```

`tests/auth_test.rs` (the lockout count):
```rust
mod common;
use submarine_sync_server::{auth, config};

#[tokio::test]
async fn five_failures_lock_and_reset_the_count() {
    let Some(pool) = common::test_pool().await else { return };
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))].into_iter().collect();
    let cfg = config::typed(&config::load_value(&env, None).unwrap());
    let email = format!("{}@example.com", common::uniq("lock"));
    let id = sqlx::query(r#"INSERT INTO users (email, status) VALUES (?, "active")"#).bind(&email).execute(&pool).await.unwrap().last_insert_id() as i64;
    for _ in 0..4 {
        assert!(!auth::record_failed_login(&pool, &cfg, id).await.unwrap());
    }
    assert!(auth::record_failed_login(&pool, &cfg, id).await.unwrap());
    let n: u32 = sqlx::query_scalar("SELECT failed_login_count FROM users WHERE id = ?").bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib auth && cargo test --test auth_test`
Expected: compile errors.

- [ ] **Step 3: Implement**

Port PHP `src/lib/Auth.php`:
- `password_hash`: `spawn_blocking(move || bcrypt::hash_with_result(pw, BCRYPT_COST).map(|h| h.format_for_version(bcrypt::Version::TwoY)))`, unwrapping the hash (a bcrypt error here is a bug).
- `password_verify`: `spawn_blocking(move || bcrypt::verify(pw, &hash).unwrap_or(false))`, and false on a join error.
- `needs_rehash(h)`: `!(h.starts_with("$2y$12$") && h.len() == 60)`.
- `read_auth_token`: PHP `Auth::readAuthToken` + `readHeader`. A header counts only if `!php::empty` (not `""`, not `"0"`). `X-Auth-Token` is trimmed with `php::trim`. Otherwise `Authorization` whose first 7 bytes are `Bearer ` (compared case-insensitively) → `php::trim` of the rest. Otherwise `""`.
- `require_auth`: PHP `Auth::requireAuth` (`Auth.php:52-103`), with the same audit details (`malformed`, `unknown`, `expired`, `banned`), messages and statuses. `Token expired — sign in again` uses an em dash. Audit runs through `ctx.audit(...)`.
- `record_failed_login`: `Auth.php:117-148`, in one transaction with `SELECT ... FOR UPDATE`. Threshold and duration come from `cfg.limits`.
- `confirm_password`: `Auth.php:161-178`. Use `DUMMY_HASH` when there is no real hash. `usable` means: length 1-1024 and no NUL. Run the bcrypt check only when usable; when not usable, `good` is false without a check, as in PHP's short-circuit `&&`.
- `clear_failed_logins`: `Auth.php:254-261`.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib auth && cargo test --test auth_test`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/auth.rs src/lib.rs tests/auth_test.rs
git commit -m "Port Auth: tokens, bcrypt, lockout

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 11: `mailer.rs` — the SMTP client and the account emails

**Files:**
- Create: `src/mailer.rs`
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `Config`, `audit`, `php`, `util::filter_validate_email`.
- Produces:
  ```rust
  pub fn enabled(cfg: &Config) -> bool;
  pub fn duration(seconds: i64) -> String;
  pub async fn send_verify(pool: &MySqlPool, cfg: &Config, to: &str, token: &str, ip: &str) -> bool;
  pub async fn send_reset(pool: &MySqlPool, cfg: &Config, to: &str, token: &str, ip: &str) -> bool;
  pub async fn send_login_link(pool: &MySqlPool, cfg: &Config, to: &str, token: &str, ip: &str) -> bool;
  pub async fn send_key_notice(pool: &MySqlPool, cfg: &Config, to: &str, ip: &str) -> bool;
  pub fn message(cfg: &Config, to: &str, subject: &str, body: &str, date: &str, message_id: &str) -> String;
  pub async fn smtp_send(cfg: &Config, to: &str, subject: &str, body: &str) -> Result<(), String>;
  ```

- [ ] **Step 1: Write the failing tests** — a scripted fake SMTP server inside the test module

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn cfg(port: u16, security: &str, user: &str) -> Config {
        let env: crate::config::Env = [
            ("SUBMARINE_TOKEN_PEPPER", "ab".repeat(20)), ("SUBMARINE_MAIL_TRANSPORT", "smtp".into()),
            ("SUBMARINE_MAIL_FROM", "sync@stage.test".into()), ("SUBMARINE_MAIL_FROM_NAME", "Test sync".into()),
            ("SUBMARINE_SMTP_HOST", "127.0.0.1".into()), ("SUBMARINE_SMTP_PORT", port.to_string()),
            ("SUBMARINE_SMTP_SECURITY", security.into()), ("SUBMARINE_SMTP_USER", user.into()),
            ("SUBMARINE_SMTP_PASSWORD", "mail secret 1".into()),
        ].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        crate::config::typed(&crate::config::load_value(&env, None).unwrap())
    }

    /// A one-connection SMTP server: `ehlo` is its EHLO answer; `bare` ends
    /// every answer with the code alone. Returns what the client sent.
    async fn fake(ehlo: &'static str, bare: bool) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            let mut seen = Vec::new();
            let say = |s: &str| if bare { let (c, t) = s.split_at(3); format!("{c}-{}\r\n{c}\r\n", t.trim_start()) } else { format!("{s}\r\n") };
            w.write_all(say("220 fake.test ESMTP").as_bytes()).await.unwrap();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 { break; }
                let l = line.trim_end_matches(['\r', '\n']).to_string();
                seen.push(l.clone());
                if in_data {
                    if l == "." { in_data = false; w.write_all(say("250 queued").as_bytes()).await.unwrap(); }
                    continue;
                }
                let up = l.to_ascii_uppercase();
                let ans = if up.starts_with("EHLO") { ehlo.to_string() }
                    else if up.starts_with("AUTH PLAIN") { "235 ok".into() }
                    else if up == "AUTH LOGIN" { "334 VXNlcm5hbWU6".into() }
                    else if up.starts_with("MAIL") || up.starts_with("RCPT") { "250 ok".into() }
                    else if up == "DATA" { in_data = true; "354 go".into() }
                    else if up == "QUIT" { w.write_all(say("221 bye").as_bytes()).await.ok(); break; }
                    else if seen.iter().rev().nth(1).is_some_and(|p| p.to_ascii_uppercase() == "AUTH LOGIN") { "334 UGFzc3dvcmQ6".into() }
                    else { "235 ok".into() };
                w.write_all(if ans.contains("\r\n") { format!("{ans}\r\n") } else { say(&ans) }.as_bytes()).await.unwrap();
            }
            seen
        });
        (port, h)
    }

    #[tokio::test]
    async fn plain_with_auth_plain() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH PLAIN LOGIN", false).await;
        let c = cfg(port, "none", "mailer");
        smtp_send(&c, "two@stage.test", "Your Submarine verification code", "Hi,\r\n.dot line").await.unwrap();
        let seen = h.await.unwrap();
        assert!(seen.iter().any(|l| l == &format!("AUTH PLAIN {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "\0mailer\0mail secret 1"))));
        assert!(seen.contains(&"MAIL FROM:<sync@stage.test>".to_string()));
        assert!(seen.contains(&"RCPT TO:<two@stage.test>".to_string()));
        assert!(seen.contains(&"From: \"Test sync\" <sync@stage.test>".to_string()));
        assert!(seen.contains(&"To: <two@stage.test>".to_string()));
        assert!(seen.contains(&"Subject: Your Submarine verification code".to_string()));
        assert!(seen.contains(&"..dot line".to_string()), "dot-stuffed");
    }

    #[tokio::test]
    async fn auth_login_when_plain_is_not_offered() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH LOGIN", false).await;
        smtp_send(&cfg(port, "none", "mailer"), "a@stage.test", "s", "b").await.unwrap();
        assert!(h.await.unwrap().contains(&"AUTH LOGIN".to_string()));
    }

    #[tokio::test]
    async fn no_user_no_auth_and_bare_answers() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH PLAIN", true).await;
        smtp_send(&cfg(port, "none", ""), "a@stage.test", "s", "b").await.unwrap();
        assert!(!h.await.unwrap().iter().any(|l| l.starts_with("AUTH")));
    }

    #[tokio::test]
    async fn starttls_required_but_not_offered() {
        let (port, _h) = fake("250-fake.test\r\n250 AUTH PLAIN", false).await;
        let e = smtp_send(&cfg(port, "starttls", "mailer"), "a@stage.test", "s", "b").await.unwrap_err();
        assert!(e.contains("does not offer STARTTLS"), "{e}");
    }

    #[test]
    fn durations_and_headers() {
        assert_eq!(duration(86400), "24 hours");
        assert_eq!(duration(7 * 86400), "7 days");
        assert_eq!(duration(3600), "1 hour");
        assert_eq!(duration(900), "15 minutes");
        let mut c = cfg(25, "none", "");
        c.mail.from_name = "Sync Bcc: x".into();
        let m = message(&c, "a@b.example", "Subject é", "body", "Thu, 01 Jan 2026 00:00:00 +0000", "abc@stage.test");
        assert!(m.starts_with("To: <a@b.example>\r\nSubject: =?UTF-8?B?"));
        assert!(m.contains("From: \"Sync Bcc: x\" <sync@stage.test>\r\nDate: Thu, 01 Jan 2026 00:00:00 +0000\r\nMessage-ID: <abc@stage.test>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\nAuto-Submitted: auto-generated\r\n\r\nbody"));
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib mailer`
Expected: compile errors.

- [ ] **Step 3: Implement**

Port PHP `src/lib/Mailer.php` (`:1-299`):
- `duration`: `Mailer::duration`, lines 30-41.
- The four `send_*` functions build PHP's line lists (`:43-107`) word for word. `send_key_notice` keeps only `[0-9A-Fa-f:.]` of the IP and adds `chrono::Utc::now().format("%Y-%m-%d %H:%M")`.
- The shared `send` (`:109-136`):
  - when `!enabled` → `eprintln!("[submarine] mail is off: nothing sent")` and return false;
  - when `!util::filter_validate_email(to)` → audit `mail_failed`, detail `invalid_recipient`, return false;
  - add `""` and `"— {from_name or 'Submarine sync'}"`, join with `\r\n`;
  - on `smtp_send` failure → `eprintln!("[submarine] mail not sent: {e}")`, audit `(None, Some(to), ip, "mail_failed", false, Some(mb_substr(e, 200)))`, return false.
  - Audit uses `Mode::Web`.
- `message(...)` follows `headers()` (`:138-154`) with `To` and `Subject` first, then `\r\n\r\n`, then the body. `date` is `Utc::now().format("%a, %d %b %Y %H:%M:%S +0000")`, and `message_id` is `{random_token(12)}@{message_domain}`. `encoded_subject` and `encoded_display` are `:276-297`.
- `smtp_send` follows `:170-252`:
  - Connection type: an enum over `TcpStream` and `tokio_rustls::client::TlsStream<TcpStream>`, with its own line reader. A read returns at most 2047 bytes or up to and including `\n`. Every read and write has a 10 s timeout.
  - Connect: `tls` mode does TLS right away. Connect or handshake errors become `could not connect to {host}:{port} ({e})`.
  - `expect(codes)`: `:254-280`, with the same three error texts and `the mail server said: {php::trim(mb_substr(buf, 300))}`.
  - STARTTLS:
    - the offer check uses the regex `(?mi)^250[ -]STARTTLS\b`;
    - the upgrade requires an empty read buffer, otherwise it fails;
    - a failed handshake becomes `the TLS handshake with the mail server failed`.
  - AUTH: the PLAIN check uses `(?mi)^250[ -]AUTH\b[^\r\n]*\bPLAIN\b`.
  - DATA: dot-stuff with `(?m)^\.` → `..`.
  - QUIT: errors are ignored.
  - The hello name is `/proc/sys/kernel/hostname` trimmed when it matches `^[A-Za-z0-9.-]+\.[A-Za-z0-9-]+$`, otherwise the message domain.
- rustls:
  - `rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions()`;
  - `smtp_verify_peer` true → roots from `webpki_roots::TLS_SERVER_ROOTS`;
  - `smtp_verify_peer` false → a `dangerous` verifier that accepts every certificate and delegates signature checks to the provider's algorithms;
  - `ServerName::try_from(host.to_string())`, which also covers IP literals.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib mailer`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/mailer.rs src/lib.rs
git commit -m "Port Mailer: SMTP with STARTTLS, the account emails

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 12: Auth routes A — shared helpers, login, logout, delete-account, sign-in codes

**Files:**
- Create: `src/account.rs`
- Modify: `src/routes/auth.rs`, `src/routes/mod.rs`, `src/lib.rs`

**Interfaces:**
- Consumes: `Ctx`, `auth::*`, `mailer::*`, `rate_limit::{hit, count, enforce}`, `audit`, `util`.
- Produces (in `routes/auth.rs`; `pub(crate)` where Task 13 or 16 uses them):
  ```rust
  pub(crate) fn mail_cap(cfg: &Config, kind: &str) -> (Option<&'static str>, i64);
  pub(crate) async fn mail_budget_left(ctx: &Ctx, kind: &str) -> Result<bool, sqlx::Error>;
  pub(crate) async fn send_account_mail(state: Arc<AppState>, ip: String, kind: &'static str, user_id: i64, email: String, send: impl Future<Output = bool> + Send) -> Result<(), sqlx::Error>;
  pub(crate) async fn full_server(ctx: &Ctx) -> Result<bool, sqlx::Error>;
  pub(crate) async fn consume_token(tx: &mut MySqlConnection, token_hash: &str, purpose: &str) -> Result<bool, sqlx::Error>;
  pub(crate) async fn prune_tokens(ctx: &Ctx, user_id: i64, purpose: &str) -> Result<(), sqlx::Error>;
  pub(crate) async fn same_answer(ctx: &Ctx, answer: Value, after: Option<After>) -> ApiResult;
  pub(crate) async fn issue_token(tx: &mut MySqlConnection, ctx: &Ctx, user_id: i64) -> Result<String, sqlx::Error>;
  pub async fn login(ctx: &mut Ctx) -> ApiResult;            // and logout, delete_account, request_login, login_with_link
  // account.rs
  pub async fn delete(pool: &MySqlPool, uid: i64) -> Result<(), sqlx::Error>;
  ```

- [ ] **Step 1: The failing tests are the parity sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- password lockout/,/---- single-use/p'`
Expected: FAIL lines (the routes don't exist yet).

- [ ] **Step 2: Port the helpers** — PHP `src/api.php:57-161`

- `mail_cap`: `api.php:57-60` (`(all + 1) / 2`, at least 1).
- `mail_budget_left`: `:67-73`.
- `send_account_mail`: `:76-92`. It runs inside the after-task. `$send()` is the `send` future; its bool result is ignored, as in PHP.
- `full_server`: `:95-98`.
- `consume_token`: `:105-114`, on the transaction.
- `prune_tokens`: `:121-136`.
- `same_answer`: `:143-151`. `ctx.hold_until(cfg.limits.account_mail_floor_ms)`, then `Reply::ok(answer)`, plus `.then(after)` when given.
- `issue_token`: `:153-161`. `random_token(32)`, insert on the transaction, return the raw token.

The after-task built by the routes:
```rust
let (state, ip) = (ctx.state.clone(), ctx.ip.clone());
let job = async move {
    let cfg = state.config.clone();
    let pool = state.pool.clone();
    let send = { let (cfg, pool, email, token, ip) = (cfg.clone(), pool.clone(), email.clone(), token.clone(), ip.clone());
                 async move { crate::mailer::send_login_link(&pool, &cfg, &email, &token, &ip).await } };
    if let Err(e) = send_account_mail(state, ip, "login_link", user_id, email, send).await {
        eprintln!("[submarine] {e}");
    }
};
same_answer(ctx, answer, Some(Box::pin(job))).await
```

- [ ] **Step 3: Port the routes**

Port each PHP route to its own `pub async fn` and add an arm in `routes::dispatch`:

| Route | PHP |
|---|---|
| `POST /auth/login` → `login` | `api.php:433-512` |
| `POST /auth/logout` → `logout` | `api.php:514-520` |
| `POST /auth/delete-account` → `delete_account` | `api.php:526-544` |
| `POST /auth/request-login` → `request_login` | `api.php:642-678` |
| `POST /auth/login-with-link` → `login_with_link` | `api.php:680-720` |

Points the port must keep:
- `login`:
  - `Util::constantTimeJitter()` on bad input.
  - On a usable, unlocked account with no NUL, run `password_verify` against the real hash. Otherwise verify `str_replace("\0", '', $password)` against `DUMMY_HASH`. So exactly one bcrypt check on every path.
  - `hold_until(login_fail_floor_ms)` before each 401.
  - The `$byMail` sentence depends on `mailer::enabled`.
  - The rehash happens inside the transaction, before `issue_token`.
  - `clear_failed_logins` and the audit run after the commit.
  - The response is `{"token": ..., "email": $email}`.
- `delete_account`: the body limit is `4096`. Rate buckets `delete-account:user:{id}` (5/3600) and `delete-account:ip:{rl_ip}` (20/3600). Audit the deletion with `(None, None, ip, "account_deleted", true, "uid=N")`.
- `request_login`: the same answer on every branch through `same_answer`, and the token is pruned before it is made.

`src/account.rs` ports PHP `src/lib/Account.php:28-89` in one transaction, with the same lock order and statements, including `FORCE INDEX (idx_writer)`. Sort the share ids with plain byte ordering (`sort()` on `String`s), the same order as PHP's `SORT_STRING`.

- [ ] **Step 4: Run the sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- password lockout/,/---- single-use/p'`
Expected: every check in "password lockout: no oracle, no endless lock", "every failed sign-in leaves at the same moment" and "old password hashes are redone at today's cost" is `PASS`. Sections after them may still FAIL.

- [ ] **Step 5: Commit**

```bash
git add src/routes src/account.rs src/lib.rs
git commit -m "Port login, logout, account deletion and sign-in codes

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 13: Auth routes B — sign-up, verify, set-password, resets

**Files:**
- Modify: `src/routes/auth.rs`, `src/routes/mod.rs`

**Interfaces:**
- Consumes: Task 12's helpers.
- Produces: `signup`, `verify`, `set_password`, `request_reset`, `reset_with_token` (each `pub async fn(ctx: &mut Ctx) -> ApiResult`).

- [ ] **Step 1: The failing tests are the parity sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- single-use/,/---- sharing: lookups/p'`
Expected: FAIL lines.

- [ ] **Step 2: Port the routes**

| Route | PHP |
|---|---|
| `POST /auth/signup` → `signup` | `api.php:215-305` |
| `GET` and `POST /auth/verify` → `verify` | `api.php:307-361` |
| `POST /auth/set-password` → `set_password` | `api.php:363-431` |
| `POST /auth/request-reset` → `request_reset` | `api.php:546-582` |
| `POST /auth/reset-with-token` → `reset_with_token` | `api.php:584-640` |

Points the port must keep:
- `signup`:
  - the IP rate limit comes before the `signup` mode check;
  - the full-server check comes before the body is read;
  - `INSERT ... ON DUPLICATE KEY UPDATE id = id` with `made = rows_affected() == 1`, inside the transaction;
  - old `verify` codes are deleted one by one by their key;
  - `random_token(24)`;
  - the after-task sends `send_verify` under the `verify` cap.
- `verify` with `GET`: the token comes from the query string with `$_GET` rules. Parse `ctx.query` with `form_urlencoded::parse`; the last pair whose key is `token` or starts with `token[` wins. If that last one is the bracket form, the token is `''` (PHP makes it an array). With `POST`, `read_json(max_json_bytes)`.
- `set_password`: `password_hash` runs before the transaction (PHP order). The `invite` exception to the full-server rule is kept.
- `reset_with_token`: deletes every other code of the account and every sign-in, then issues a new token, all in the transaction.

- [ ] **Step 3: Run the sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- single-use/,/---- sharing: lookups/p'`
Expected: every check `PASS` from "single-use codes stay single-use under a race" through "limits and their answers".

- [ ] **Step 4: Commit**

```bash
git add src/routes
git commit -m "Port sign-up, verification, first password and resets

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 14: Delta sync and the personal sync routes

**Files:**
- Create: `src/sync_delta.rs`
- Modify: `src/routes/sync.rs`, `src/routes/mod.rs`, `src/lib.rs`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone)] pub enum Part { User { user_id: i64, profile: String }, Share { share_id: String } }
  pub struct Rec { pub uuid: String, pub entity_type: String, pub updated_at: String, pub deleted: bool, pub blob: Option<String> }
  impl Rec { pub fn from_row(row: &MySqlRow) -> Rec; pub fn to_json(&self) -> Value }  // "blob" only when Some
  pub async fn ensure(pool: &MySqlPool, part: &Part, writing: bool) -> Result<(), sqlx::Error>;
  pub struct Delta { /* private fields */ }
  pub async fn open(tx: &mut MySqlConnection, part: Part, body: &Value) -> Result<Delta, sqlx::Error>;
  impl Delta {
      pub fn next_rev(&mut self) -> i64;
      pub fn noted(&mut self, uuid: &str, updated_at: &str, affected: u64);
      pub async fn finish(&self, tx: &mut MySqlConnection) -> Result<(), sqlx::Error>;
      pub fn is_delta(&self) -> bool;
      pub async fn rows(&self, tx: &mut MySqlConnection) -> Result<Vec<Rec>, sqlx::Error>;
      pub fn meta(&self) -> serde_json::Map<String, Value>;
  }
  pub async fn lock_for_delete(tx: &mut MySqlConnection, part: &Part) -> Result<(), sqlx::Error>;
  pub async fn forget(tx: &mut MySqlConnection, part: &Part) -> Result<(), sqlx::Error>;
  // routes/sync.rs
  pub async fn sync(ctx: &mut Ctx) -> ApiResult;
  pub async fn profiles(ctx: &mut Ctx) -> ApiResult;
  pub async fn delete(ctx: &mut Ctx) -> ApiResult;
  ```

- [ ] **Step 1: The failing tests are the parity suites**

Run: `scripts/parity.sh delta-test gzip-test`
Expected: FAIL lines.

- [ ] **Step 2: Port `src/lib/SyncDelta.php` to `src/sync_delta.rs`**

`Part` supplies the fixed SQL pieces:

| | `Part::User` | `Part::Share` |
|---|---|---|
| rev table | `sync_revs` | `shared_revs` |
| record table | `sync_records` | `shared_records` |
| key columns | `user_id, profile` | `share_id` |
| placeholders | `?, ?` | `?` |
| where clause | `user_id = ? AND profile = ?` | `share_id = ?` |

Plus `fn bind<'q>(&self, q: Query<'q, MySql, MySqlArguments>) -> Query<'q, MySql, MySqlArguments>`, which binds the key values (cloned Strings).

Each method is the PHP method with the same SQL shape:
- `ensure`: `SyncDelta.php:55-76`, on the pool. The epoch is `random_token(8)`.
- `open`: `:79-95`.
  - `since_rev` is `Some(n)` only when the field `php::is_int` and is ≥ 0.
  - The epoch is the field when it is a string, else `""`.
- `noted`: `:111-120`. `affected > 0` → written (and removed from kept); otherwise `rev -= 1` and `kept.insert` (an `IndexMap`, `shift_remove` on written).
- `finish`: `:123-129`.
- `is_delta`: `:138-141`.
- `rows`: `:148-175`. The output keeps the rev order, then the kept order. Compare `updated_at` with plain `>` on the `String`s (byte order, as `strcmp`).
- `meta`: `:211-224`.
- `lock_for_delete` and `forget`: `:184-209`. Ignore an error whose `db::sqlstate` is `42S02`.

- [ ] **Step 3: Port the routes**

| Route | PHP |
|---|---|
| `POST /sync` → `sync` | the whole of `src/sync.php` (`:26-255`) |
| `GET /sync/profiles` → `profiles` | `api.php:723-754` |
| `POST /sync/delete` → `delete` | `api.php:756-780` |

Points the port must keep in `sync`:
- `require_auth` and the `user:{id}:global` limit come first, then `ctx.enable_compression()`, then `read_json(4 * 1024 * 1024)`.
- `records = php::field(body, "records")`, with missing or `null` meaning an empty list. It must be `php::is_array`, otherwise 400. Iterate with `php::values` and count with `php::count`. `(bool) $records` means count > 0.
- Name and profile checks use the regex `^[A-Za-z0-9_-]{1,32}$` after `php::trim`.
- Per record, skip unless:
  - the element is an array or object;
  - `uuid` matches `^[0-9a-f]{1,64}$`;
  - `entity_type` matches `^[a-z0-9_]{1,24}$`;
  - `valid_sync_stamp(updated_at)`;
  - the blob, when present and not null, is a string of at most 2 MiB matching `^[0-9a-f]*$`.
- `deleted = !php::empty(field(r, "deleted"))`.
- The upsert is the PHP statement, with named parameters (`:uid` etc.) rewritten as positional `?` in the same order. `noted(uuid, uat, rows_affected())`.
- The quota check compares before and after the push, inside the transaction. On a refusal: `rollback`, then the drop-empty-counter statement, then the audit, then 507 with PHP's message. The quota text is `round(QUOTA_BYTES / 1048576, 1) . ' MB'`. PHP's `round` prints `5` for `5.0` and `1.5` for `1.5`; format with `{}` on the f64 rounded to one decimal, then strip a trailing `.0`.
- Lock order: the `users` row `FOR UPDATE` first, then `SyncDelta::open`, as in PHP.
- The full answer's `since` is `''` when the body has the key `since_rev` (whatever its value), otherwise `str_of(body, "since")`.
- The answer is `{"records": [...]}` merged with `delta.meta()`, keeping the key order `records`, `rev`, `epoch`, `full`.

`profiles` returns PHP's five keys per profile in order. `live_records` comes through `db::int` (DECIMAL). `delete` returns `{"deleted": n}`.

- [ ] **Step 4: Run the suites and sections**

Run: `scripts/parity.sh delta-test gzip-test`
Expected: every check in delta-test before `---- shared profiles` and in gzip-test before `---- shared profiles` is `PASS`. The shared sections need Task 17.
Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- quotas hold/,/---- two accounts/p;/---- an account deleted/,/---- a share deleted while a create/p;/---- the profile cap/,$p'`
Expected: those sections `PASS`.

- [ ] **Step 5: Commit**

```bash
git add src/sync_delta.rs src/routes src/lib.rs
git commit -m "Port delta sync and the personal sync routes

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 15: The admin command line and cron

**Files:**
- Create: `src/cli/admin.rs`, `src/cli/cron.rs`
- Modify: `src/cli/mod.rs`

**Interfaces:**
- Consumes: `account::delete`, `audit::log` (`Mode::Cli`, actor ip `"cli"`), `auth::{password_hash, password_verify, DUMMY_HASH}`, `db::cli_pool`.
- Produces: `pub async fn cli::admin::run(args: &[String]) -> i32`, `pub async fn cli::cron::run(args: &[String]) -> i32`.

- [ ] **Step 1: The failing tests are the parity suites**

Run: `scripts/parity.sh admin-cli-test`
Expected: FAIL lines.

- [ ] **Step 2: Port `bin/admin.php` + `src/lib/Admin.php` to `cli/admin.rs`**

- Argument handling: PHP `admin.php:38-44`. Drop every `--yes` from the list and remember it; the command is the first remaining argument.
- `$usage`: `:62-77`, with `Usage: php bin/admin.php` replaced by `Usage: submarine-sync-server admin`. `""`, `help`, `--help`, `-h` print it to stdout; the exit code is 2 for `""`, else 0. An unknown command prints `Unknown command: {cmd}\n\n{usage}` to stderr and exits 2.
- `hash-password`: `:84-97`, before the config is loaded.
  - `ask(prompt, hidden)` prints the prompt to stdout and flushes. When `std::io::stdin().is_terminal()`, it uses `rpassword::read_password()`; otherwise it reads one line from stdin. It strips `\r\n` from the end.
  - The final hint line reads: `or in config.toml:  [admin] password_hash = '{hash}'`.
- `fail(msg)`: print to stderr, exit 1.
- After that, load the config and connect (`db::cli_pool`). A failure prints the problems as in `Bootstrap::cli` (`The settings need attention:\n  - …`) and exits 1.
- Commands port `Admin.php` (`invite` `:59-112`, `resetCode` `:114-139`, `suspend`, `unsuspend`, `signOut`, `delete`, `list` `:175-233`, `count`, `filter`) and the `switch` at `admin.php:115-232`, keeping every printed line. Replacements:
  - `(run php bin/migrate.php)` → `(run submarine-sync-server migrate)`;
  - `(php bin/admin.php invite <email>)` → `(submarine-sync-server admin invite <email>)`.
  - `InvalidArgumentException` messages go through `fail`.
- `list` formatting:
  - PHP `printf("%-6s %-40s %-9s %-19s %-16s %8s %10s\n", ...)`. PHP pads by bytes; pad by bytes too.
  - `mb_strimwidth(clean(email), 0, 40, '…')`: when the string has more than 40 characters, keep 39 and add `…`.
  - `number_format(bytes/1024, 1)` → thousands separated by `,`, one decimal, then ` KB`.
  - Times via `chrono::DateTime::from_timestamp(seen, 0).format("%Y-%m-%d %H:%M")`.
  - `created` via `db::datetime`.
- `clean(s)`: every byte `0x00-0x1f` or `0x7f` becomes `?`.
- `check`: `:182-231`.
  - Use `DUMMY_HASH`'s cost and every `$2y$` cost found in `users`, capped at 14.
  - Make the measurement hash with `bcrypt::hash_with_result(..., cost)` in `spawn_blocking`, then time three verifies.
  - Print the same `Password check (bcrypt cost N): …` line, with the same RAISE advice.
  - The private-address test uses `util::is_private_or_reserved` on the address with a trailing `/64` removed.

- [ ] **Step 3: Port `bin/cron.php` to `cli/cron.rs`**

- `--loop` anywhere in the arguments means loop; every other argument is ignored.
- Each pass opens a `db::cli_pool`. On failure, print `[cron] {msg}` and the pass returns 1.
- `SELECT GET_LOCK('submarine_cron', 0)`: when it isn't 1, print `[cron] another pass is running; skipped` and the pass returns 0.
- Then run the same statements in the same order with the same labels (`cron.php:41-80`, including the batched anonymous delete: up to 200 batches of 5000).
- Always `SELECT RELEASE_LOCK('submarine_cron')`.
- Print `[cron {Y-m-d H:i} UTC] {report joined by ", "}`.
- `--loop` passes every 3600 s; without it, exit with the pass's code.

- [ ] **Step 4: Run the suites**

Run: `scripts/parity.sh admin-cli-test`
Expected: `ALL PASS`.
Run: `scripts/parity.sh api-test 2>&1 | sed -n '/---- sign-up by invitation/,/---- JSON bodies only/p'`
Expected: "sign-up by invitation", "reset codes from the command line" and "open sign-up" all `PASS`.

- [ ] **Step 5: Commit**

```bash
git add src/cli
git commit -m "Port the admin command line and cron

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 16: Sharing keys — `/keys/*` and the sharing prelude

**Files:**
- Modify: `src/routes/sharing.rs`, `src/routes/mod.rs`

**Interfaces:**
- Produces:
  - `pub async fn sharing::handle(ctx: &mut Ctx) -> ApiResult`: everything under `/keys/` and `/shares/`. It authenticates, applies `user:{id}:global`, then matches; anything unmatched is 404 `not_found` `Unknown sharing endpoint`.
  - `pub(crate) async fn share_deleted(pool, share_id: &str) -> Result<bool, sqlx::Error>`
  - `pub(crate) struct Membership { pub role: String, pub status: String, pub sealed_dek: String }`
  - `pub(crate) async fn share_role(exec, share_id: &str, uid: i64) -> Result<Option<Membership>, sqlx::Error>`, in two variants: on the pool, and on `&mut MySqlConnection` (used inside the `/shares/sync` transaction).

- [ ] **Step 1: The failing tests are the parity sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- replacing a published/,/---- quotas hold/p'`
Expected: FAIL lines.

- [ ] **Step 2: Port**

- In `routes::dispatch`, after the `/sync` arms: `if path.starts_with("/keys/") || path.starts_with("/shares/") { return sharing::handle(ctx).await; }`. This holds for any method.
- Prelude: `sharing.php:21-49`.
- `POST /keys/publish`: `:55-133`.
  - The body limit is `256 * 1024`.
  - The password check (`$checkPassword`) uses `keys-password:user:{id}` (5/3600) and `auth::confirm_password`.
  - A duplicate-key insert error (`db::sqlstate == "23000"`) → 409 `key_exists`.
  - When mail is enabled, the answer goes out first, and `send_key_notice` runs in `Reply::then`.
- `GET /keys/me`: `:138-151`.
- `POST /keys/lookup`: `:157-199`. The co-member check decides whether `user:{id}:lookup` (60/3600) is enforced.

- [ ] **Step 3: Run the sections**

Run: `scripts/parity.sh auth-test 2>&1 | sed -n '/---- replacing a published/,/---- quotas hold/p'`
Expected: "replacing a published sharing key takes the account password", "the first sharing key" and "the sharing key password: 5 tries an hour per account" all `PASS`.
Run: `scripts/parity.sh mail-test 2>&1 | sed -n '/---- a first sharing key/,/---- a name with/p'`
Expected: `PASS`.

- [ ] **Step 4: Commit**

```bash
git add src/routes
git commit -m "Port the sharing keys

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 17: Shared profiles — `/shares/*`

**Files:**
- Modify: `src/routes/sharing.rs`

**Interfaces:**
- Consumes: `sync_delta::{Part::Share, ensure, open, lock_for_delete, forget, Rec}`, Task 16's helpers.

- [ ] **Step 1: The failing tests are the parity sections**

Run: `scripts/parity.sh auth-test delta-test gzip-test 2>&1 | grep -E '^(----|FAIL)'`
Expected: FAILs in the sharing sections.

- [ ] **Step 2: Port each route**

| Route | PHP `sharing.php` |
|---|---|
| `POST /shares/create` | `:208-322` |
| `POST /shares/invite` | `:325-382` |
| `POST /shares/list` | `:389-411` |
| `POST /shares/dek` | `:415-431` |
| `POST /shares/members` | `:434-463` |
| `POST /shares/accept` | `:466-480` |
| `POST /shares/sync` | `:486-637` |
| `POST /shares/set-role` | `:640-662` |
| `POST /shares/revoke` | `:665-688` |
| `POST /shares/delete` | `:691-722` |
| `POST /shares/leave` | `:725-745` |

Points the port must keep:
- `create`:
  - The name filter removes `[\p{Cc}\x{061C}\x{200E}\x{200F}\x{202A}-\x{202E}\x{2066}-\x{2069}]` (Rust regex, Unicode mode), then `php::trim`, then checks 1–64 characters (`chars().count()`).
  - Two tries: SQLSTATE `40001` or error number `1020` rolls back, sleeps 20–80 ms (random) and retries once. A second failure → 503 `busy` with `Retry-After: 1`.
  - A plain insert that fails with SQLSTATE 23000 → 409 `share_exists`.
- `set-role` and `revoke`: `member_user_id` is `php::int_cast`.
- `members`: SQL `ORDER BY FIELD(m.role, "owner", "editor", "user"), u.email` copied verbatim.
- `/shares/sync`:
  - compression on;
  - membership checked before and after `open`, with the second check on the transaction;
  - `writer` is the caller's id;
  - quota messages as PHP, with `round(.., 1)` as in Task 14;
  - the full-answer `since` rule as in Task 14.
- `delete`: tolerates `42S02` on the `shared_records` delete only.

- [ ] **Step 3: Run the suites**

Run: `scripts/parity.sh auth-test delta-test gzip-test`
Expected: `ALL PASS` for each.

- [ ] **Step 4: Commit**

```bash
git add src/routes
git commit -m "Port shared profiles

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 18: Acceptance

**Files:**
- Modify: `CLAUDE.md` (the commands section), `tests/parity/README.md`

- [ ] **Step 1: Run everything**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings`
Expected: no output, exit 0.
Run: `eval "$(scripts/dev-db.sh)" && cargo test`
Expected: every test passes; none is skipped for lack of a DB.
Run: `scripts/parity.sh`
Expected: `ALL SUITES PASS`.
Run it a second time.
Expected: `ALL SUITES PASS` again. The timing checks must pass twice in a row on an idle machine. If a timing check fails, rerun just that suite once before investigating; a repeated failure is a bug.

- [ ] **Step 2: Check the server log**

Run: `grep -E '[0-9a-f]{48}' target/parity/server.log | head`
Expected: nothing. Codes and tokens never reach the log (`mail-test` checks this too).

- [ ] **Step 3: Record the commands in `CLAUDE.md`**

Replace the "State: nothing is written yet…" paragraph with a **Commands** section:
- `cargo build`, `cargo test`, `cargo test --lib <module>`;
- `eval "$(scripts/dev-db.sh)"` for the DB integration tests;
- `scripts/parity.sh [suite ...]`, with the server log in `target/parity/server.log`;
- `cargo clippy --all-targets -- -D warnings`.

Also update the "Running the reference suites" section to say the suites now run through `scripts/parity.sh` from `tests/parity/`.

- [ ] **Step 4: Commit**

```bash
git add CLAUDE.md tests/parity/README.md
git commit -m "Phase 1 acceptance: every suite passes against the Rust server

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

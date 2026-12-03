# Phase 2 Admin Panel Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port the PHP web admin panel (`src/admin-panel.php`) to the Rust server 1:1, so that the PHP `admin-test` suite passes against it alongside the eight phase-1 suites.

**Architecture:** The panel is a branch of the existing request pipeline (`pipeline::run`), taken after the base path is stripped and before `/api` is, exactly where `api.php:197-202` requires `admin-panel.php`. It returns the existing `Reply` type, extended with an HTML payload that carries the panel's own header set. The admin actions move from `src/cli/admin.rs` into a shared `src/admin.rs` that both the CLI and the panel call. HTML is built by string concatenation that copies PHP's strings byte for byte. Three golden pages, generated from the PHP panel's own code, check the output.

**Tech Stack:** Rust 1.97 (edition 2024), axum 0.8, sqlx 0.9 (mysql), plus new crates `multer` 3 (multipart forms), `futures-util` 0.3 and `bytes` 1 (to feed multer), and `argon2` 0.6 (PHP's argon2 hashes). Parity: PHP 8.4 CLI and MariaDB 11.4.12 in Docker (`scripts/parity.sh`).

**Spec:** `docs/superpowers/specs/2026-12-03-phase2-admin-panel-design.md`. Reference implementation: `/home/suddy/submarine-sync-server` at commit `8fcd6f5`. A path written as **PHP `path`** is in that repo; every other path is in this repo.

## Global Constraints

- **Port rule:** "port PHP `file:A-B`" means the PHP at those lines **is** the reference code. Translate it statement by statement, in the same order, with the same SQL text, messages, status codes and audit events. Do not simplify, reorder or "fix" anything. If something looks wrong, ask; don't change it.
- **HTML strings are copied byte for byte** from PHP `src/admin-panel.php`. The golden files in `src/panel/testdata/` (Task 5) are generated from the PHP code and are the oracle. Never edit them by hand; regenerate them with `src/panel/testdata/make.sh`.
- **The only text changes from PHP** are in two panel strings, where `php bin/admin.php` becomes `submarine-sync-server admin`:
  - the "HTTPS needed" page;
  - the sign-in rate-limit message `Too many failed tries. Wait a while, or use submarine-sync-server admin on the server.`
  Task 5 gives both strings in full.
- SQL strings are copied byte for byte from PHP, `"double-quoted"` literals included.
- Read column values only through `db::int`, `db::opt_int`, `db::string`, `db::opt_string` and `db::datetime`.
- PHP string functions:
  - `trim()` → `php::trim`
  - `strtolower` → `to_ascii_lowercase`
  - `strlen` → `.len()` (bytes)
  - `mb_substr($s, 0, $n)` → `php::mb_substr`
  - `hash_equals` → `php::hash_equals`
  - `ctype_digit` → `php::ctype_digit` (Task 1)
  - `(int)` of a string → `php::int_from_str`
- `Reply::header` names must be lowercase: it panics otherwise. Use `set-cookie`, `location`, `allow`, `x-robots-tag`.
- Regexes: write `[0-9]`, never `\d`.
- No template engine.
- New dependencies are limited to exactly these: `multer = "3"`, `futures-util = "0.3"`, `bytes = "1"`, `argon2 = "0.6.0"`.
- DB integration tests skip themselves when `SUBMARINE_TEST_DB_URL` is unset. Before running `cargo test`, run `eval "$(scripts/dev-db.sh)"` in the same shell, so they actually run.
- Every task ends with `cargo fmt`, then `cargo clippy --all-targets -- -D warnings` clean, then `cargo test` passing, then a commit whose message ends with:
  ```
  Co-Authored-By: Claude Code <noreply@anthropic.com>
  ```
- Work on the branch `phase2-admin-panel` (it already exists and holds the spec).

## File Map

```
Cargo.toml                       + multer, futures-util, bytes, argon2; dev profile opt-level for argon2/blake2
src/lib.rs                       + pub mod admin; pub mod panel;
src/php.rs                       + urlencode, http_build_query, number_format, ctype_digit (moved from config.rs)
src/config.rs                    uses php::ctype_digit
src/http/mod.rs                  + pub mod vars;
src/http/vars.rs                 NEW  $_GET / $_POST / $_COOKIE as PHP fills them
src/auth.rs                      password_verify: bcrypt or argon2
src/util.rs                      + docker_gateway, gateway_from_route
src/admin.rs                     NEW  Admin.php (moved out of cli/admin.rs) + totals()
src/cli/admin.rs                 bin/admin.php only; calls crate::admin
src/http/response.rs             Reply.body: Payload { Json, Html }; HTML header set; Set-Cookie appended
src/http/pipeline.rs             Ctx::read_post; db_error_reply pub(crate); the panel branch
src/panel/mod.rs                 NEW  admin-panel.php's flow
src/panel/html.rs                NEW  page text: h(), admin_page, login, dashboard, helpers
src/panel/session.rs             NEW  cookie name/path/Set-Cookie, admin_sessions rows
src/panel/testdata/make.sh       NEW  makes the golden pages from the PHP code
src/panel/testdata/*.html        NEW  login.html, dashboard.html, dashboard-empty.html (generated)
tests/admin_test.rs              NEW  Admin::totals against the dev DB
tests/panel_test.rs              NEW  the panel through the router against the dev DB
tests/parity/admin-test.php      drop the dockerGateway check (line 56); new line-2 comment
tests/parity/run.sh              admin-test in the default list
tests/parity/README.md           phase 2 notes
CLAUDE.md                        command-name deviation covers the panel; form parsing; argon2
docs/superpowers/phase1-followups.md   "Before phase 2" done; two new small differences
```

---

### Task 1: PHP helpers and request variables

**Files:**
- Modify: `Cargo.toml` (dependencies)
- Modify: `src/php.rs`, `src/config.rs:320-322` (move `ctype_digit`)
- Create: `src/http/vars.rs`
- Modify: `src/http/mod.rs` (add `pub mod vars;`)

**Interfaces:**
- Produces:
  - `php::urlencode(&str) -> String`
  - `php::http_build_query(&[(&str, String)]) -> String`
  - `php::number_format(i64) -> String`
  - `php::ctype_digit(&str) -> bool`
  - `http::vars::{Var, Vars, POST_MAX, MAX_VARS, parse_urlencoded, parse_cookies, parse_multipart, read_post}`
  - `Vars::str(&self, &str) -> &str`: `is_string($v[$k] ?? null) ? $v[$k] : ''`
  - `Vars::get(&self, &str) -> Option<&Var>`
  - `Vars::len`, `Vars::is_empty`
  - `read_post(Option<axum::body::Body>, &HeaderMap) -> Vars` (async)

The expected values in this task's tests were produced by PHP 8.4 (`php-cgi` in the parity runner image). For example, the query string ` a.b=1&c d=2&e[x]=3&f[=4&=5&q=a+b%2B&q=last&page[]=1&%20do=x&g.h[i.j]=6` gave `{"a_b":"1","c_d":"2","e":{"x":"3"},"f_":"4","q":"last","page":["1"],"do":"x","g_h":{"i.j":"6"}}`, and the Cookie header `a=1; a=2; b=x+y%20z; c.d=3;  e=4; f[x]=5; =6; g` gave `{"a":"1","b":"x+y z","c_d":"3","e":"4","f":{"x":"5"},"g":""}`.

- [ ] **Step 1: Add the dependencies**

In `Cargo.toml` `[dependencies]`, keep the list alphabetical and add:

```toml
bytes = "1"
futures-util = "0.3"
multer = "3"
```

- [ ] **Step 2: Write the failing tests for the PHP helpers**

Add to the `mod tests` at the end of `src/php.rs`:

```rust
    #[test]
    fn urlencode_like_php() {
        // php -r 'echo urlencode("a*b~c d");' → a%2Ab%7Ec+d
        assert_eq!(urlencode("a*b~c d"), "a%2Ab%7Ec+d");
        assert_eq!(urlencode("AZaz09_.-"), "AZaz09_.-");
        assert_eq!(urlencode("a&b=c/é"), "a%26b%3Dc%2F%C3%A9");
        // http_build_query(['q' => 'a b*~', 'page' => 3])
        assert_eq!(
            http_build_query(&[("q", "a b*~".to_string()), ("page", "3".to_string())]),
            "q=a+b%2A%7E&page=3"
        );
        assert_eq!(http_build_query(&[]), "");
    }

    #[test]
    fn number_format_like_php() {
        assert_eq!(number_format(0), "0");
        assert_eq!(number_format(999), "999");
        assert_eq!(number_format(1000), "1,000");
        assert_eq!(number_format(1234567), "1,234,567");
        assert_eq!(number_format(-1234), "-1,234");
    }

    #[test]
    fn ctype_digit_like_php() {
        assert!(ctype_digit("0123"));
        assert!(!ctype_digit(""));
        assert!(!ctype_digit("12a"));
        assert!(!ctype_digit("-1"));
        assert!(!ctype_digit(" 1"));
    }
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --lib php`
Expected: compile errors, because `urlencode`, `http_build_query`, `number_format` and `ctype_digit` are not found.

- [ ] **Step 4: Implement the helpers**

Add to `src/php.rs`, after `round_1`:

```rust
/// urlencode(): only `[A-Za-z0-9_.-]` stay; a space is `+`; every other byte is `%XX`
/// (upper-case hex). Unlike form_urlencoded, `*` and `~` are encoded too.
pub fn urlencode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// http_build_query() of string fields, in their order.
pub fn http_build_query(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// number_format($n) of an integer: thousands separated by commas.
pub fn number_format(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut o = String::new();
    if n < 0 {
        o.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// ctype_digit() of a string: not empty, ASCII digits only.
pub fn ctype_digit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
```

In `src/config.rs`, delete the private `fn ctype_digit` (lines 320-322). Change each call to `ctype_digit(` in that file to `php::ctype_digit(`. `config.rs` already imports `php`; check with `grep -n "^use" src/config.rs`, and add `use crate::php;` if it is missing.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo test --lib php && cargo test --lib config`
Expected: PASS.

- [ ] **Step 6: Write the failing tests for `http::vars`**

Create `src/http/vars.rs` with only the test module for now:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn query_names_and_duplicates_like_php() {
        let g = parse_urlencoded(
            b" a.b=1&c d=2&e[x]=3&f[=4&=5&q=a+b%2B&q=last&page[]=1&%20do=x&g.h[i.j]=6",
        );
        assert_eq!(g.str("a_b"), "1");
        assert_eq!(g.str("c_d"), "2");
        assert_eq!(g.get("e"), Some(&Var::Arr));
        assert_eq!(g.str("e"), "");
        assert_eq!(g.str("f_"), "4");
        assert_eq!(g.str("q"), "last");
        assert_eq!(g.get("page"), Some(&Var::Arr));
        assert_eq!(g.str("do"), "x");
        assert_eq!(g.get("g_h"), Some(&Var::Arr));
        assert_eq!(g.len(), 8);
        assert_eq!(parse_urlencoded(b"pw=a+b%26c&x").str("pw"), "a b&c");
        assert_eq!(parse_urlencoded(b"pw=a+b%26c&x").get("x"), Some(&Var::Str(String::new())));
        assert!(parse_urlencoded(b"").is_empty());
    }

    #[test]
    fn cookies_keep_the_first_and_decode_raw() {
        let c = parse_cookies("a=1; a=2; b=x+y%20z; c.d=3;  e=4; f[x]=5; =6; g");
        assert_eq!(c.str("a"), "1");
        assert_eq!(c.str("b"), "x+y z");
        assert_eq!(c.str("c_d"), "3");
        assert_eq!(c.str("e"), "4");
        assert_eq!(c.get("f"), Some(&Var::Arr));
        assert_eq!(c.get("g"), Some(&Var::Str(String::new())));
        assert_eq!(c.len(), 6);
        assert_eq!(parse_cookies("k=%zz%4").str("k"), "%zz%4");
    }

    #[test]
    fn at_most_max_input_vars() {
        let q: Vec<String> = (0..1001).map(|i| format!("v{i}={i}")).collect();
        let v = parse_urlencoded(q.join("&").as_bytes());
        assert_eq!(v.len(), MAX_VARS);
        assert_eq!(v.str("v999"), "999");
        assert_eq!(v.get("v1000"), None);
    }

    const MULTIPART: &str = "--XX\r\nContent-Disposition: form-data; name=\"do\"\r\n\r\nlogin\r\n--XX\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\n\r\nfile\r\n--XX\r\nContent-Disposition: form-data; name=\"a.b\"\r\n\r\nv\r\n--XX--\r\n";

    fn headers(ctype: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("content-type", HeaderValue::from_str(ctype).unwrap());
        h
    }

    #[tokio::test]
    async fn multipart_fields_without_files() {
        let v = read_post(
            Some(Body::from(MULTIPART)),
            &headers("multipart/form-data; boundary=XX"),
        )
        .await;
        assert_eq!(v.str("do"), "login");
        assert_eq!(v.str("a_b"), "v");
        assert_eq!(v.get("f"), None);
        assert_eq!(v.len(), 2);
    }

    #[tokio::test]
    async fn post_bodies_php_reads_and_ones_it_doesnt() {
        let h = headers("Application/X-WWW-Form-Urlencoded; charset=utf-8");
        assert_eq!(read_post(Some(Body::from("do=login")), &h).await.str("do"), "login");
        let plain = headers("text/plain");
        assert!(read_post(Some(Body::from("do=login")), &plain).await.is_empty());
        assert!(read_post(None, &h).await.is_empty());
        // Past post_max_size: no fields at all, by Content-Length or by what arrives.
        let mut big = h.clone();
        big.insert("content-length", HeaderValue::from(POST_MAX + 1));
        assert!(read_post(Some(Body::from("do=login")), &big).await.is_empty());
        let mut body = b"do=login&x=".to_vec();
        body.resize(POST_MAX + 1, b'a');
        assert!(read_post(Some(Body::from(body)), &h).await.is_empty());
        // multipart without a boundary
        let nob = headers("multipart/form-data");
        assert!(read_post(Some(Body::from(MULTIPART)), &nob).await.is_empty());
    }
}
```

Add `pub mod vars;` to `src/http/mod.rs`, after `pub mod response;`.

- [ ] **Step 7: Run them to see them fail**

Run: `cargo test --lib vars`
Expected: compile errors (`parse_urlencoded`, `Var` and the others are not found).

- [ ] **Step 8: Implement `http::vars`**

Put this above the test module in `src/http/vars.rs`:

```rust
//! The request variables the admin panel reads: PHP's $_GET, $_POST and $_COOKIE, filled
//! the way main/php_variables.c fills them (names, duplicates, arrays), with the limits of
//! the PHP deployment (docker/php.ini: post_max_size = 6M; max_input_vars at its default).

use super::header_joined;
use crate::php;
use axum::http::HeaderMap;
use indexmap::IndexMap;

/// post_max_size = 6M: a bigger body gives no fields at all.
pub const POST_MAX: usize = 6 * 1024 * 1024;
/// max_input_vars: past this many variables, the rest are dropped.
pub const MAX_VARS: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Var {
    Str(String),
    /// `name[...]`: an array. The panel reads only strings, so its contents aren't kept.
    Arr,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vars(IndexMap<String, Var>);

impl Vars {
    pub fn get(&self, k: &str) -> Option<&Var> {
        self.0.get(k)
    }

    /// `is_string($v[$k] ?? null) ? $v[$k] : ''`.
    pub fn str(&self, k: &str) -> &str {
        match self.0.get(k) {
            Some(Var::Str(s)) => s,
            _ => "",
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// php_register_variable: GET and POST keep a name's last value, COOKIE its first; an
    /// array always replaces what was there.
    fn register(&mut self, raw_name: &str, value: String, first_wins: bool) {
        let Some((key, arr)) = mangle(raw_name) else {
            return;
        };
        if arr {
            self.0.insert(key, Var::Arr);
            return;
        }
        if first_wins && self.0.contains_key(&key) {
            return;
        }
        self.0.insert(key, Var::Str(value));
    }
}

/// The name as PHP keeps it: leading spaces dropped; `.` and ` ` before the first `[` made
/// `_`; `name[...]` is an array called `name`; a `[` with no `]` after it becomes `_`.
/// None for an empty name.
fn mangle(name: &str) -> Option<(String, bool)> {
    let name = name.trim_start_matches(' ');
    let mut key = String::new();
    let mut arr = false;
    for (i, c) in name.char_indices() {
        match c {
            ' ' | '.' => key.push('_'),
            '[' => {
                if name[i + 1..].contains(']') {
                    arr = true;
                } else {
                    key.push('_');
                    key.push_str(&name[i + 1..]);
                }
                break;
            }
            _ => key.push(c),
        }
    }
    (!key.is_empty()).then_some((key, arr))
}

/// A query string, or an application/x-www-form-urlencoded body.
pub fn parse_urlencoded(raw: &[u8]) -> Vars {
    let mut v = Vars::default();
    for (n, (k, val)) in form_urlencoded::parse(raw).enumerate() {
        if n >= MAX_VARS {
            break;
        }
        v.register(&k, val.into_owned(), false);
    }
    v
}

/// rawurldecode(): `%XX` decoded, `+` left alone, a broken `%` kept as it is.
fn raw_url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
        {
            o.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(0));
            i += 3;
        } else {
            o.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// The Cookie header: pairs split at `;`, white space off the front of each name, the value
/// raw-url-decoded, the name not decoded at all; a name's first value counts.
pub fn parse_cookies(header: &str) -> Vars {
    let mut v = Vars::default();
    let mut n = 0;
    for part in header.split(';') {
        let part = part.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        if name.is_empty() {
            continue;
        }
        n += 1;
        if n > MAX_VARS {
            break;
        }
        v.register(name, raw_url_decode(value), true);
    }
    v
}

/// A multipart/form-data body. Parts with a file name go to $_FILES in PHP, so not here.
/// Odd bodies (no name, a broken boundary) go the way multer reads them.
pub async fn parse_multipart(raw: bytes::Bytes, boundary: &str) -> Vars {
    let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(raw) });
    let mut m = multer::Multipart::new(stream, boundary);
    let mut v = Vars::default();
    let mut n = 0;
    while let Ok(Some(field)) = m.next_field().await {
        let name = field.name().map(str::to_string);
        let is_file = field.file_name().is_some();
        let Ok(data) = field.bytes().await else {
            break;
        };
        let Some(name) = name else {
            continue;
        };
        if is_file {
            continue;
        }
        n += 1;
        if n > MAX_VARS {
            break;
        }
        v.register(&name, String::from_utf8_lossy(&data).into_owned(), false);
    }
    v
}

/// $_POST: a POST body read as PHP reads it. Too big, of another type, or unreadable:
/// no fields at all.
pub async fn read_post(body: Option<axum::body::Body>, headers: &HeaderMap) -> Vars {
    let ctype = header_joined(headers, "content-type").unwrap_or_default();
    let media = php::trim(ctype.split(';').next().unwrap_or("")).to_ascii_lowercase();
    let len = php::int_from_str(&header_joined(headers, "content-length").unwrap_or_default());
    if len > POST_MAX as i64 {
        return Vars::default();
    }
    let Some(body) = body else {
        return Vars::default();
    };
    let Ok(raw) = axum::body::to_bytes(body, POST_MAX).await else {
        return Vars::default();
    };
    match media.as_str() {
        "application/x-www-form-urlencoded" => parse_urlencoded(&raw),
        "multipart/form-data" => match multer::parse_boundary(&ctype) {
            Ok(b) => parse_multipart(raw, &b).await,
            Err(_) => Vars::default(),
        },
        _ => Vars::default(),
    }
}
```

- [ ] **Step 9: Run the tests to see them pass**

Run: `cargo test --lib vars`
Expected: PASS (5 tests).

- [ ] **Step 10: fmt, clippy, full test run, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add Cargo.toml Cargo.lock src/php.rs src/config.rs src/http/mod.rs src/http/vars.rs
git commit -m "PHP request variables and URL helpers for the admin panel

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 2: argon2 password hashes and the Docker gateway

**Files:**
- Modify: `Cargo.toml` (argon2, dev profile)
- Modify: `src/auth.rs:29-34` (`password_verify`) and its tests
- Modify: `src/util.rs` (add `docker_gateway`, `gateway_from_route`) and its tests

**Interfaces:**
- Produces:
  - `auth::password_verify(&str, &str) -> bool` (async; same signature, now also takes argon2 hashes)
  - `util::docker_gateway() -> Option<String>`
  - `util::gateway_from_route(&str) -> Option<String>`

- [ ] **Step 1: Add the dependency and keep argon2 fast in debug tests**

In `Cargo.toml` `[dependencies]` (alphabetical), add `argon2 = "0.6.0"`. At the end of the file, add:

```toml
# PHP's argon2 hashes cost 64 MiB and 4 passes; unoptimised, one check takes seconds.
[profile.dev.package.argon2]
opt-level = 3

[profile.dev.package.blake2]
opt-level = 3

# A cost-12 bcrypt hash takes seconds unoptimised; tests/panel_test.rs makes three.
[profile.dev.package.bcrypt]
opt-level = 3

[profile.dev.package.blowfish]
opt-level = 3
```

If cargo warns that a `profile.dev.package` spec matches no package, run `cargo tree -i argon2 -e normal` (or `-i bcrypt`) and use the name of the crate it actually pulls in. Never lower the bcrypt cost or shorten the hash in a test to save time: the config check needs a 60-character `$2y$` hash.

- [ ] **Step 2: Write the failing argon2 test**

The two hashes below were made by PHP 8.4 in the parity runner image (`password_hash('admin pass phrase 1', PASSWORD_ARGON2I)` and `PASSWORD_ARGON2ID`). Add to `mod tests` in `src/auth.rs`:

```rust
    #[tokio::test]
    async fn php_argon2_hashes_verify() {
        const I: &str = "$argon2i$v=19$m=65536,t=4,p=1$VjRzMTJLbjhGc2NVanNzeQ$i0IjKpRm7gl6q+XamUd5xdgSXaJzyDrM/w59PrjoErs";
        const ID: &str = "$argon2id$v=19$m=65536,t=4,p=1$eUlyNVpXLmdsVkowZWIzSQ$H0Tl8VHcoVkEJWDKAFjgw+lrjP0ZgLRGpgkYpyzh950";
        assert!(password_verify("admin pass phrase 1", I).await);
        assert!(password_verify("admin pass phrase 1", ID).await);
        assert!(!password_verify("admin pass phrase 2", ID).await);
        assert!(!password_verify("admin pass phrase 1", "$argon2id$v=19$m=65536,t=4,p=1$junk").await);
        assert!(!password_verify("x", "$argon2i$").await);
    }
```

- [ ] **Step 3: Run it to see it fail**

Run: `cargo test --lib auth::tests::php_argon2_hashes_verify`
Expected: FAIL. bcrypt rejects the argon2 strings, so the first assert fails.

- [ ] **Step 4: Implement**

Replace `password_verify` in `src/auth.rs` with:

```rust
pub async fn password_verify(password: &str, hash: &str) -> bool {
    let (pw, hash) = (password.to_string(), hash.to_string());
    tokio::task::spawn_blocking(move || verify_now(&pw, &hash))
        .await
        .unwrap_or(false)
}

/// PHP's password_verify for the hashes PHP makes: bcrypt (`$2y$`) and argon2 (`$argon2i$`,
/// `$argon2id$`, which the admin password hash may be). The parameters come from the hash.
fn verify_now(pw: &str, hash: &str) -> bool {
    if hash.starts_with("$argon2i$") || hash.starts_with("$argon2id$") {
        use argon2::{Argon2, PasswordHash, PasswordVerifier};
        return PasswordHash::new(hash)
            .is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok());
    }
    bcrypt::verify(pw, hash).unwrap_or(false)
}
```

- [ ] **Step 5: Run the auth tests**

Run: `cargo test --lib auth`
Expected: PASS, the existing bcrypt tests included.

- [ ] **Step 6: Write the failing gateway tests**

These replace the PHP check at `tests/parity/admin-test.php:56` ("the gateway rule is only for the Docker image"). Add to `mod tests` in `src/util.rs`:

```rust
    const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
eth0\t00000000\t0101A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
eth0\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";

    #[test]
    #[cfg(target_endian = "little")]
    fn the_default_route_gives_the_gateway() {
        // The gateway is a 32-bit number in the machine's own byte order (PHP: pack('L')).
        assert_eq!(gateway_from_route(ROUTE).as_deref(), Some("192.168.1.1"));
        assert_eq!(
            gateway_from_route("eth0 00000000 010011AC 0003\n").as_deref(),
            Some("172.17.0.1")
        );
    }

    #[test]
    fn no_default_route_no_gateway() {
        assert_eq!(gateway_from_route(""), None);
        assert_eq!(gateway_from_route("eth0\t0001A8C0\t0101A8C0\t0001\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t00000000\t0001\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t0101A8C\t0003\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t0101A8CZ\t0003\n"), None);
    }

    #[test]
    fn the_gateway_rule_is_only_for_the_docker_image() {
        // SUBMARINE_IN_DOCKER is not set where the tests run.
        assert_eq!(std::env::var("SUBMARINE_IN_DOCKER").ok(), None);
        assert_eq!(docker_gateway(), None);
    }
```

- [ ] **Step 7: Run them to see them fail**

Run: `cargo test --lib util`
Expected: compile errors (`gateway_from_route` and `docker_gateway` are not found).

- [ ] **Step 8: Implement**

Add to `src/util.rs`, after `is_https`. Use whatever is already imported; add `std::net::Ipv4Addr` and `std::sync::OnceLock` to the imports if they are missing.

```rust
/// Util::dockerGateway: in the Docker image (SUBMARINE_IN_DOCKER=1), the container's default
/// gateway, the address connections from the host machine to the published port arrive
/// from. None anywhere else, and when it can't be read: outside a container, the default
/// gateway is a router.
pub fn docker_gateway() -> Option<String> {
    static GW: OnceLock<Option<String>> = OnceLock::new();
    GW.get_or_init(|| {
        if std::env::var("SUBMARINE_IN_DOCKER").as_deref() != Ok("1") {
            return None;
        }
        gateway_from_route(&std::fs::read_to_string("/proc/net/route").ok()?)
    })
    .clone()
}

/// The default route's gateway in /proc/net/route text. Destination 0.0.0.0 is the default
/// route; the gateway is a 32-bit number in the machine's own byte order.
pub fn gateway_from_route(text: &str) -> Option<String> {
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let gw = f.get(2).copied().unwrap_or("");
        if f.get(1) == Some(&"00000000")
            && gw.len() == 8
            && gw.bytes().all(|b| b.is_ascii_hexdigit())
            && gw != "00000000"
        {
            let n = u32::from_str_radix(gw, 16).ok()?;
            return Some(Ipv4Addr::from(n.to_ne_bytes()).to_string());
        }
    }
    None
}
```

- [ ] **Step 9: Run the tests**

Run: `cargo test --lib util`
Expected: PASS.

- [ ] **Step 10: fmt, clippy, full test run, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add Cargo.toml Cargo.lock src/auth.rs src/util.rs
git commit -m "argon2 admin password hashes; Util::dockerGateway

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 3: Shared admin actions (`src/admin.rs`) and `totals()`

**Files:**
- Create: `src/admin.rs`
- Modify: `src/lib.rs` (add `pub mod admin;`)
- Modify: `src/cli/admin.rs` (remove what moves; call `crate::admin`)
- Create: `tests/admin_test.rs`

**Interfaces:**
- Produces (all in `crate::admin`):
  - `pub enum AdminError { Invalid(String), Db(sqlx::Error), Internal(&'static str) }` (derives `Debug`; `From<sqlx::Error>`)
  - `pub type R<T> = Result<T, AdminError>;`
  - `pub fn invalid<T>(s: impl Into<String>) -> R<T>`
  - `pub struct Found { pub id: i64, pub email: String, pub status: String }`
  - `pub struct Code { pub code: String, pub ttl: i64, pub email: String }`
  - `pub struct Listed { pub id: i64, pub email: String, pub status: String, pub created: String, pub last_login: Option<i64>, pub last_seen: Option<i64>, pub profiles: i64, pub bytes: i64 }`
  - `pub struct Totals { pub active: i64, pub pending: i64, pub banned: i64, pub profiles: i64, pub shares: i64, pub records: i64, pub bytes: i64 }`
  - `pub struct Admin<'a> { pub pool: &'a MySqlPool, pub config: &'a Config, mode: audit::Mode, actor_ip: &'a str }`
  - `Admin::new(pool, config, mode, actor_ip)`
  - `Admin` methods (all `pub async fn`, all returning `R<...>`): `find(&str) -> Option<Found>`, `by_id(i64) -> Option<Found>`, `invite(&str) -> Code`, `reset_code(&str) -> Code`, `suspend(i64) -> ()`, `unsuspend(i64) -> ()`, `sign_out(i64) -> u64`, `delete(i64) -> String`, `list(&str, i64, i64) -> Vec<Listed>`, `count(&str) -> i64`, `totals() -> Totals`

This is a move: the method bodies (and their SQL) stay exactly as they are today in `src/cli/admin.rs`. Only the error type, the visibility and the audit mode change. The CLI's output and exit codes must not change; the parity suite `admin-cli-test` checks them in Task 7.

- [ ] **Step 1: Write the failing totals test**

Create `tests/admin_test.rs`:

```rust
mod common;
use submarine_sync_server::{account, admin::Admin, audit, config};

#[tokio::test]
async fn totals_count_accounts_profiles_shares_and_bytes() {
    let Some(pool) = common::test_pool().await else {
        return;
    };
    let env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    let cfg = config::typed(&config::load_value(&env, None).unwrap());
    let admin = Admin::new(&pool, &cfg, audit::Mode::Cli, "cli");
    let before = admin.totals().await.unwrap();

    let mut ids = Vec::new();
    for status in ["active", "pending", "banned"] {
        let email = format!("{}@stage.test", common::uniq("totals"));
        let r = sqlx::query("INSERT INTO users (email, status) VALUES (?, ?)")
            .bind(&email)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        ids.push(r.last_insert_id() as i64);
    }
    // Two profiles of the active account: three records, two with a blob (10 + 4 hex digits).
    for (profile, uuid, blob) in [("p1", "u1", Some("aaaaaaaaaa")), ("p1", "u2", None), ("p2", "u3", Some("bbbb"))] {
        sqlx::query(
            "INSERT INTO sync_records (user_id, profile, uuid, entity_type, updated_at, deleted, `blob`)
             VALUES (?, ?, ?, 'servers', '000000000000001:00000:a', ?, ?)",
        )
        .bind(ids[0])
        .bind(profile)
        .bind(uuid)
        .bind(i64::from(blob.is_none()))
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }
    // One share with two records (4 + 2 hex digits).
    let share = common::uniq("share");
    sqlx::query("INSERT INTO shared_profiles (share_id, owner_user_id, name, created_at) VALUES (?, ?, 'S', 0)")
        .bind(&share)
        .bind(ids[0])
        .execute(&pool)
        .await
        .unwrap();
    for (uuid, blob) in [("s1", "cccc"), ("s2", "dd")] {
        sqlx::query(
            "INSERT INTO shared_records (share_id, uuid, entity_type, updated_at, `blob`)
             VALUES (?, ?, 'servers', '000000000000001:00000:a', ?)",
        )
        .bind(&share)
        .bind(uuid)
        .bind(blob)
        .execute(&pool)
        .await
        .unwrap();
    }

    let after = admin.totals().await.unwrap();
    assert_eq!(after.active - before.active, 1);
    assert_eq!(after.pending - before.pending, 1);
    assert_eq!(after.banned - before.banned, 1);
    assert_eq!(after.profiles - before.profiles, 2);
    assert_eq!(after.shares - before.shares, 1);
    assert_eq!(after.records - before.records, 5);
    // 20 more hex digits: 10 more bytes, whatever the old total was (intdiv by 2).
    assert_eq!(after.bytes - before.bytes, 10);

    for q in ["DELETE FROM shared_records WHERE share_id = ?", "DELETE FROM shared_profiles WHERE share_id = ?"] {
        sqlx::query(q).bind(&share).execute(&pool).await.unwrap();
    }
    for id in ids {
        account::delete(&pool, id).await.unwrap();
    }
}
```

(`cargo test` runs the test binaries one after another, so the before/after difference is not disturbed by other test files.)

- [ ] **Step 2: Run it to see it fail**

Run: `eval "$(scripts/dev-db.sh)" && cargo test --test admin_test`
Expected: compile error, because `submarine_sync_server::admin` doesn't exist.

- [ ] **Step 3: Create `src/admin.rs` with the new parts**

Write the head of the file:

```rust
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
```

- [ ] **Step 4: Move the rest out of `src/cli/admin.rs`**

Cut these items from `src/cli/admin.rs` and paste them into `src/admin.rs`, below the head, in this order:
- `struct Found`, `struct Code`, `struct Listed`;
- `struct Admin<'a>` and its whole `impl` block;
- `fn filter`.

Then edit only the following:
- `Found`, `Code` and `Listed` become `pub struct`, and every field gets `pub`.
- The `Admin` struct becomes:
  ```rust
  /// The admin's actions (Admin.php). The command line acts as `(Mode::Cli, "cli")`, the
  /// panel as `(Mode::Web, <the client's address>)`.
  pub struct Admin<'a> {
      pub pool: &'a MySqlPool,
      pub config: &'a Config,
      mode: audit::Mode,
      actor_ip: &'a str,
  }
  ```
- The `impl Admin<'_>` block becomes `impl<'a> Admin<'a>` and starts with:
  ```rust
      pub fn new(pool: &'a MySqlPool, config: &'a Config, mode: audit::Mode, actor_ip: &'a str) -> Self {
          Admin { pool, config, mode, actor_ip }
      }
  ```
- These methods become `pub async fn`: `find`, `by_id`, `invite`, `reset_code`, `suspend`, `unsuspend`, `sign_out`, `delete`, `list`, `count`. The private ones stay private: `norm_email`, `new_code`, `invite_in`, `must_exist`, `log`.
- In the moved code: replace `fail(` with `invalid(`, and `Stop::Internal(` with `AdminError::Internal(`.
- In `log`, replace `audit::Mode::Cli` with `self.mode`.

Then add `totals` at the end of the `impl` block. The SQL is PHP `src/lib/Admin.php:268-279`, verbatim:

```rust
    /// Admin.php totals().
    pub async fn totals(&self) -> R<Totals> {
        let mut t = Totals { active: 0, pending: 0, banned: 0, profiles: 0, shares: 0, records: 0, bytes: 0 };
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
```

Add `pub mod admin;` to `src/lib.rs` (alphabetical, before `pub mod audit;`).

- [ ] **Step 5: Point the CLI at `crate::admin`**

In `src/cli/admin.rs`:
- Delete `enum Stop`, its `impl From<sqlx::Error>`, `type R<T>` and `fn fail`.
- Change the imports to:
  ```rust
  use crate::admin::{Admin, AdminError, Found, R, invalid};
  use crate::{audit, auth, config, db, php, util};
  use std::io::{BufRead, IsTerminal, Write};
  ```
  Keep any other import the remaining code still uses: the compiler will say if one is missing, and clippy will say if one is unused.
- Replace every remaining `fail(` with `invalid(`.
- Replace the `Admin { pool: &pool, config: &config, actor_ip: "cli" }` literal with `Admin::new(&pool, &config, audit::Mode::Cli, "cli")`.
- In `run`, the match arms become `Err(AdminError::Invalid(msg))` (prints msg, 1), `Err(AdminError::Db(e))` (prints `Database error: {e}`, 255) and `Err(AdminError::Internal(msg))` (prints msg, 255). The printed text and the exit codes stay as they are.
- `check` keeps reading `admin.pool` and `admin.config`; those fields are `pub` now.
- Update the module doc comment to `//! \`admin <command>\`: bin/admin.php. The actions themselves are in crate::admin (Admin.php).`

- [ ] **Step 6: Build and run every test**

Run: `cargo build && cargo test`
Expected: PASS, `admin_test` included (with the dev DB). `cargo test --test cli_usage` must still pass unchanged.

- [ ] **Step 7: Run the CLI parity suite**

Run: `scripts/parity.sh admin-cli-test`
Expected: ends with `ALL SUITES PASS`.

- [ ] **Step 8: fmt, clippy, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings
git add src/admin.rs src/lib.rs src/cli/admin.rs tests/admin_test.rs
git commit -m "Move the admin actions into src/admin.rs; add totals()

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 4: HTML replies, `Ctx::read_post`, and the DB error reply

**Files:**
- Modify: `src/http/response.rs` (`Reply`, `render`, tests)
- Modify: `src/http/pipeline.rs` (`Ctx::read_post`; make `db_error_reply` `pub(crate)`)

**Interfaces:**
- Consumes: `http::vars::{read_post, Vars}` (Task 1).
- Produces:
  - `pub enum Payload { Json(Value), Html { text: String, nonce: String, https: bool } }`
  - `Reply.body: Payload`
  - `Reply::html(status: u16, text: String, nonce: &str, https: bool) -> Reply`
  - `render` sends `set-cookie` with append (so several lines survive) and inserts every other header
  - `Ctx::read_post(&mut self) -> Vars` (async)
  - `pub(crate) fn db_error_reply(e: &sqlx::Error) -> Reply` in `http::pipeline`

The panel's header set is PHP `src/admin-panel.php:71-81`.

- [ ] **Step 1: Write the failing tests**

In `src/http/response.rs` `mod tests`, change `errors_have_the_php_shape` to read the JSON through `Payload`:

```rust
    #[test]
    fn errors_have_the_php_shape() {
        let ApiError::Reply(rep) = err(404, "no_route", "Not found") else {
            panic!()
        };
        let Payload::Json(body) = &rep.body else { panic!() };
        assert_eq!(body, &json!({"error": "no_route", "message": "Not found"}));
        let mut extra = serde_json::Map::new();
        extra.insert("x".into(), json!(1));
        let ApiError::Reply(rep) = err_extra(400, "a", "b", extra) else {
            panic!()
        };
        let Payload::Json(body) = &rep.body else { panic!() };
        assert_eq!(
            crate::php::json_encode(body),
            r#"{"error":"a","message":"b","x":1}"#
        );
    }
```

And add:

```rust
    #[test]
    fn panel_pages_have_the_panel_headers() {
        let rep = Reply::html(401, "<p>x</p>".into(), "Tk9OQ0U=", false)
            .header("set-cookie", "a=1")
            .header("set-cookie", "b=2");
        let (r, _) = render(rep, false, true);
        assert_eq!(r.status(), 401);
        assert_eq!(h(&r, "content-type").as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(
            h(&r, "content-security-policy").as_deref(),
            Some("default-src 'none'; style-src 'nonce-Tk9OQ0U='; form-action 'self'; base-uri 'none'; frame-ancestors 'none'")
        );
        assert_eq!(h(&r, "x-frame-options").as_deref(), Some("DENY"));
        assert_eq!(h(&r, "x-content-type-options").as_deref(), Some("nosniff"));
        assert_eq!(h(&r, "referrer-policy").as_deref(), Some("no-referrer"));
        assert_eq!(h(&r, "cache-control").as_deref(), Some("no-store"));
        assert_eq!(h(&r, "x-robots-tag").as_deref(), Some("noindex, nofollow"));
        assert_eq!(h(&r, "strict-transport-security"), None);
        let cookies: Vec<&str> = r
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(cookies, ["a=1", "b=2"]);

        let rep = Reply::html(303, String::new(), "n", true).header("location", "/admin");
        let (r, _) = render(rep, false, false);
        assert_eq!(r.status(), 303);
        assert_eq!(h(&r, "location").as_deref(), Some("/admin"));
        assert_eq!(
            h(&r, "strict-transport-security").as_deref(),
            Some("max-age=63072000")
        );
        assert_eq!(h(&r, "content-encoding"), None);
    }
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib response`
Expected: compile errors (`Payload` and `Reply::html` are not found).

- [ ] **Step 3: Implement `Payload` and the HTML rendering**

In `src/http/response.rs`:

```rust
/// What an answer carries: JSON (every API endpoint), or a page of the admin panel. A panel
/// page goes out with the panel's own headers (admin-panel.php:71-81). A redirect is a page
/// with no text.
pub enum Payload {
    Json(Value),
    Html {
        text: String,
        nonce: String,
        https: bool,
    },
}

pub struct Reply {
    pub status: u16,
    pub body: Payload,
    pub headers: Vec<(&'static str, String)>,
    pub after: Option<After>,
}
```

In `impl Reply`, `json` now builds `body: Payload::Json(body)`. Add:

```rust
    /// A page of the admin panel: its text, the CSP nonce of its style, and whether HSTS goes out.
    pub fn html(status: u16, text: String, nonce: &str, https: bool) -> Self {
        Reply {
            status,
            body: Payload::Html {
                text,
                nonce: nonce.to_string(),
                https,
            },
            headers: Vec::new(),
            after: None,
        }
    }
```

Replace `render` with the version below. The JSON part is today's code, unchanged, moved into `json_response`.

```rust
/// The answer, with PHP's headers. JSON is gzipped when `compression` is on for this
/// endpoint, the client takes gzip and the JSON is 1024 bytes or more.
pub fn render(reply: Reply, compression: bool, takes_gzip: bool) -> (Response, Option<After>) {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = match reply.body {
        Payload::Json(v) => json_response(status, &v, compression, takes_gzip),
        Payload::Html { text, nonce, https } => html_response(status, text, &nonce, https),
    };
    let h = resp.headers_mut();
    for (k, v) in &reply.headers {
        if let Ok(v) = HeaderValue::from_str(v) {
            // setcookie() adds a line; header() replaces one.
            if *k == "set-cookie" {
                h.append(*k, v);
            } else {
                h.insert(*k, v);
            }
        }
    }
    (resp, reply.after)
}

/// Util::sendJson / jsonHeaders (today's render, unchanged but for the header loop).
fn json_response(status: StatusCode, body: &Value, compression: bool, takes_gzip: bool) -> Response {
    let json = crate::php::json_encode(body);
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
    set(
        "content-security-policy",
        "default-src 'none'; frame-ancestors 'none'",
    );
    set("strict-transport-security", "max-age=63072000");
    if compression {
        set("accept-encoding", "gzip");
        set("vary", "Accept-Encoding");
    }
    if gz {
        set("content-encoding", "gzip");
    }
    resp
}

/// admin-panel.php:71-81.
fn html_response(status: StatusCode, text: String, nonce: &str, https: bool) -> Response {
    let mut resp = (status, text).into_response();
    let h = resp.headers_mut();
    let mut set = |k: &'static str, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set("content-type", "text/html; charset=utf-8");
    set(
        "content-security-policy",
        &format!("default-src 'none'; style-src 'nonce-{nonce}'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"),
    );
    set("x-frame-options", "DENY");
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "no-referrer");
    set("cache-control", "no-store");
    set("x-robots-tag", "noindex, nofollow");
    if https {
        set("strict-transport-security", "max-age=63072000");
    }
    resp
}
```

`json_response` is the old `render` body without its loop over `reply.headers`; that loop now lives in `render`. Compare it with the old code line by line: no JSON header may change.

- [ ] **Step 4: `Ctx::read_post` and `db_error_reply`**

In `src/http/pipeline.rs`, add this to `impl Ctx`, after `read_json`:

```rust
    /// PHP's $_POST, for the admin panel (http::vars::read_post). Takes the body.
    pub async fn read_post(&mut self) -> crate::http::vars::Vars {
        let body = self
            .body
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        crate::http::vars::read_post(body, &self.headers).await
    }
```

Change `fn db_error_reply` to `pub(crate) fn db_error_reply`.

- [ ] **Step 5: Run the tests**

Run: `cargo test`
Expected: PASS, with every existing JSON test unchanged.

- [ ] **Step 6: fmt, clippy, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings
git add src/http/response.rs src/http/pipeline.rs
git commit -m "HTML replies with the panel's headers; Ctx::read_post

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 5: The panel's page text and session cookie (pure parts)

**Files:**
- Create: `src/panel/mod.rs` (only `pub mod html; pub mod session;` in this task)
- Create: `src/panel/html.rs`, `src/panel/session.rs`
- Create: `src/panel/testdata/make.sh`, then the files it generates: `login.html`, `dashboard.html`, `dashboard-empty.html`
- Modify: `src/lib.rs` (add `pub mod panel;`)

**Interfaces:**
- Consumes:
  - `php::{urlencode, http_build_query, number_format, round_1, truthy, mb_substr}` (Task 1 and phase 1)
  - `admin::{Listed, Totals}` (Task 3)
- Produces in `panel::html`:
  - `h(&str) -> String`
  - `admin_page(title, body, nonce) -> String`
  - `login(panel: &str, error: Option<&str>) -> String`
  - `HTTPS_NEEDED: &str`, `TOO_MANY_TRIES: &str`, `INVITE_HOW: &str`, `RESET_HOW: &str`
  - `hidden(&[(&str, String)]) -> String`
  - `bytes_text(i64) -> String`
  - `when_text(Option<i64>, i64) -> String`
  - `life_text(i64) -> String`
  - `self_url(panel, q, page: i64) -> String`
  - `page_link(panel, q, page: i64) -> String` (already escaped)
  - `nonce() -> String`
  - `pub struct CodeBox { pub title: String, pub code: String, pub ttl: i64, pub how: &'static str }`
  - `pub struct Dashboard<'a> { panel, self_url, csrf, q: &'a str, flash: Option<&'a str>, code_box: Option<&'a CodeBox>, totals: &'a Totals, signup_open: bool, total, page, pages: i64, rows: &'a [Listed], now: i64 }`
  - `dashboard(&Dashboard) -> String`
- Produces in `panel::session`:
  - `IDLE_SECONDS = 1800`, `SESSION_SECONDS = 43200`
  - `pub struct Cookie { pub name: &'static str, pub path: String, pub secure: bool }` with `Cookie::new(https, base_path, panel)`, `.set(&str) -> String` and `.clear() -> String`
  - `pw_tag(&str) -> String`
  - `is_token(&str) -> bool`
  - `pub struct Row { pub token_hash, pub csrf, pub pw_tag: String, pub created_at, pub seen_at: i64, pub flash: Option<String> }`
  - async fns `find`, `touch`, `remove`, `create`, `set_flash`, `clear_flash` (below)

- [ ] **Step 1: Create the golden-page generator and run it**

Create `src/panel/testdata/make.sh` with exactly this content, and make it executable (`chmod +x`). It runs the PHP panel's own helpers (PHP lines 83-137) and page code (PHP lines 321-378) on fixed data, inside the parity runner image. The image is built by `scripts/parity.sh`; if `docker images submarine-parity-runner` lists nothing, run `scripts/parity.sh harness-test` once first.

```sh
#!/bin/sh
# Makes the admin panel's golden pages from the PHP panel's own code (src/admin-panel.php at
# 8fcd6f5): its helpers (lines 83-137) and its page code (lines 321-378), run on fixed data.
#   src/panel/testdata/make.sh [PHP repo]     (needs docker and the parity runner image)
set -eu
php_repo=${1:-/home/suddy/submarine-sync-server}
here=$(cd "$(dirname "$0")" && pwd)
panel=$php_repo/src/admin-panel.php
gen=$(mktemp)
page_code() {
  # The page code, writing the page to $out instead of sending it.
  sed -n 321,378p "$panel"
  echo 'file_put_contents($out, page_of($html));'
}
{
  echo '<?php'
  sed -n 83,137p "$panel" | sed 's/): never$/): void/; s/^    exit;$//'
  cat <<'PHP'
function page_of(string $html): string { ob_start(); admin_page('Submarine sync: admin', $html, 'bm9uY2Uw/+=='); return ob_get_clean(); }
$hidden = static fn (array $f): string => implode('', array_map(
    static fn ($k, $v) => '<input type="hidden" name="' . h((string) $k) . '" value="' . h((string) $v) . '">', array_keys($f), $f));
$panel = '/sub/manage';
$csrf = str_repeat('c', 64);
$now = 1000000000;

// login.html: the sign-in page with an error.
$out = '/out/login.html';
file_put_contents($out, page_of('<div class="card login"><h1>Submarine sync</h1><p class="muted">Admin panel</p>'
    . '<div class="flash err">' . h('Wrong password.') . '</div>'
    . '<form method="post" action="' . h($panel) . '"><input type="hidden" name="do" value="login">'
    . '<label for="pw">Admin password</label><input id="pw" type="password" name="password" autocomplete="current-password" autofocus required>'
    . '<button class="primary" type="submit">Sign in</button></form></div>'));

// dashboard.html: a flash, a code box, three accounts, page 2 of 3.
$out = '/out/dashboard.html';
$q = '0';
$page = 2;
$self = $panel . ($q !== '' || $page > 1 ? '?' . http_build_query(array_filter(['q' => $q, 'page' => $page > 1 ? $page : null])) : '');
$flash = "Deleted <b>x'y\"@z.test</b> & everything it held.";
$codeBox = ['Invitation for bob@stage.test', str_repeat('ab', 24), 604800, 'In Submarine: Cloud sync, set the sync server to this one, choose "Have a verify token? Continue verifying", paste the code, then choose a password.'];
$config = ['signup' => 'invite'];
$t = ['accounts' => ['active' => 1234, 'pending' => 5, 'banned' => 0], 'profiles' => 1, 'shares' => 1000, 'records' => 1234567, 'bytes' => 1536];
$total = 120;
$pages = 3;
$rows = [
  ['id' => 7, 'email' => "x'\"><img src=x onerror=alert(1)>@evil.test", 'status' => 'active', 'created' => '2026-12-01 10:11:12', 'last_login' => 999990000, 'last_seen' => 999999950, 'profiles' => 2, 'bytes' => 1000],
  ['id' => 6, 'email' => 'p@stage.test', 'status' => 'pending', 'created' => '2026-11-30 00:00:00', 'last_login' => null, 'last_seen' => null, 'profiles' => 0, 'bytes' => 0],
  ['id' => 5, 'email' => 'b@stage.test', 'status' => 'banned', 'created' => '2026-01-02 03:04:05', 'last_login' => 990000000, 'last_seen' => null, 'profiles' => 1, 'bytes' => 2097152],
];
PHP
  page_code
  cat <<'PHP'

// dashboard-empty.html: no accounts match, open sign-up, no flash, no code, one page.
$out = '/out/dashboard-empty.html';
$q = 'zz';
$page = 1;
$self = $panel . ($q !== '' || $page > 1 ? '?' . http_build_query(array_filter(['q' => $q, 'page' => $page > 1 ? $page : null])) : '');
$flash = null;
$codeBox = null;
$config = ['signup' => 'open'];
$t = ['accounts' => ['active' => 0, 'pending' => 0, 'banned' => 0], 'profiles' => 0, 'shares' => 0, 'records' => 0, 'bytes' => 0];
$total = 0;
$pages = 1;
$rows = [];
PHP
  page_code
} > "$gen"
docker run --rm -u "$(id -u):$(id -g)" -v "$gen:/gen.php:ro" -v "$here:/out" submarine-parity-runner:latest php /gen.php
rm -f "$gen"
```

Run: `src/panel/testdata/make.sh && sha256sum src/panel/testdata/login.html`
Expected: three files appear (about 3.2 KB, 8.5 KB and 4.5 KB). The login page's sha256 is `0d2d65c766a6b0623558b4c7ff81b230b4267035ab1db9d020633c5d5b407582`.

- [ ] **Step 2: Write the failing tests**

Create `src/panel/mod.rs` containing only:

```rust
//! The web admin panel (admin-panel.php).

pub mod html;
pub mod session;
```

Add `pub mod panel;` to `src/lib.rs` (alphabetical: after `pub mod mailer;`).

Create `src/panel/html.rs` with only its tests:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    const NONCE: &str = "bm9uY2Uw/+==";

    #[test]
    fn the_css_is_phps() {
        // sha256 of PHP admin-panel.php lines 91-110 joined by "\n", without the last newline.
        assert_eq!(
            hex::encode(Sha256::digest(CSS.as_bytes())),
            "5812af550b016dbea1cb788d5583d3f3fa56fa3d110b87a1bf69fcb7d71a05bf"
        );
    }

    #[test]
    fn the_sign_in_page_is_phps() {
        assert_eq!(
            admin_page("Submarine sync: admin", &login("/sub/manage", Some("Wrong password.")), NONCE),
            include_str!("testdata/login.html")
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn listed(id: i64, email: &str, status: &str, created: &str, last_login: Option<i64>, last_seen: Option<i64>, profiles: i64, bytes: i64) -> Listed {
        Listed { id, email: email.into(), status: status.into(), created: created.into(), last_login, last_seen, profiles, bytes }
    }

    #[test]
    fn the_dashboard_is_phps() {
        let rows = [
            listed(7, "x'\"><img src=x onerror=alert(1)>@evil.test", "active", "2026-12-01 10:11:12", Some(999990000), Some(999999950), 2, 1000),
            listed(6, "p@stage.test", "pending", "2026-11-30 00:00:00", None, None, 0, 0),
            listed(5, "b@stage.test", "banned", "2026-01-02 03:04:05", Some(990000000), None, 1, 2097152),
        ];
        let totals = Totals { active: 1234, pending: 5, banned: 0, profiles: 1, shares: 1000, records: 1234567, bytes: 1536 };
        let code = CodeBox { title: "Invitation for bob@stage.test".into(), code: "ab".repeat(24), ttl: 604800, how: INVITE_HOW };
        let csrf = "c".repeat(64);
        let self_url = self_url("/sub/manage", "0", 2);
        let d = Dashboard {
            panel: "/sub/manage",
            self_url: &self_url,
            csrf: &csrf,
            q: "0",
            flash: Some("Deleted <b>x'y\"@z.test</b> & everything it held."),
            code_box: Some(&code),
            totals: &totals,
            signup_open: false,
            total: 120,
            page: 2,
            pages: 3,
            rows: &rows,
            now: 1000000000,
        };
        assert_eq!(admin_page("Submarine sync: admin", &dashboard(&d), NONCE), include_str!("testdata/dashboard.html"));

        let totals = Totals { active: 0, pending: 0, banned: 0, profiles: 0, shares: 0, records: 0, bytes: 0 };
        let self_url = self_url_of("zz", 1);
        let d = Dashboard {
            panel: "/sub/manage",
            self_url: &self_url,
            csrf: &csrf,
            q: "zz",
            flash: None,
            code_box: None,
            totals: &totals,
            signup_open: true,
            total: 0,
            page: 1,
            pages: 1,
            rows: &[],
            now: 1000000000,
        };
        assert_eq!(admin_page("Submarine sync: admin", &dashboard(&d), NONCE), include_str!("testdata/dashboard-empty.html"));
    }

    fn self_url_of(q: &str, page: i64) -> String {
        self_url("/sub/manage", q, page)
    }

    #[test]
    fn helpers_like_php() {
        assert_eq!(h("a&b<c>\"d'e"), "a&amp;b&lt;c&gt;&quot;d&#039;e");
        let bytes: Vec<String> = [0, 1023, 1024, 1536, 2048, 1048575, 1048576, 5347737].into_iter().map(bytes_text).collect();
        assert_eq!(bytes, ["0 B", "1023 B", "1 KB", "1.5 KB", "2 KB", "1024 KB", "1 MB", "5.1 MB"]);
        let now = 1000000;
        assert_eq!(when_text(None, now), "<span class=\"muted\">-</span>");
        assert_eq!(when_text(Some(0), now), "<span class=\"muted\">-</span>");
        assert_eq!(when_text(Some(now - 119), now), "<span title=\"1970-01-12 13:44 UTC\">just now</span>");
        assert_eq!(when_text(Some(now - 7199), now), "<span title=\"1970-01-12 11:46 UTC\">119 min ago</span>");
        assert_eq!(when_text(Some(now - 172799), now), "<span title=\"1970-01-10 13:46 UTC\">47 h ago</span>");
        assert_eq!(when_text(Some(now - 172800), now), "<span title=\"1970-01-10 13:46 UTC\">1970-01-10</span>");
        assert_eq!(life_text(86400), "1 day");
        assert_eq!(life_text(604800), "7 days");
        assert_eq!(life_text(108000), "30 hours");
        assert_eq!(life_text(5400), "1 hours");
    }

    #[test]
    fn self_and_page_links_like_php() {
        assert_eq!(self_url("/manage", "", 1), "/manage");
        // array_filter drops '0', but the '?' was already decided on $q !== ''.
        assert_eq!(self_url("/manage", "0", 1), "/manage?");
        assert_eq!(self_url("/manage", "0", 2), "/manage?page=2");
        assert_eq!(self_url("/manage", "", 2), "/manage?page=2");
        assert_eq!(self_url("/manage", "a b*~", 3), "/manage?q=a+b%2A%7E&page=3");
        assert_eq!(page_link("/manage", "0", 1), "/manage?page=1");
        assert_eq!(page_link("/m", "a&b", 2), "/m?q=a%26b&amp;page=2");
    }

    #[test]
    fn the_https_page_names_the_rust_command() {
        assert!(HTTPS_NEEDED.contains("<h1>HTTPS needed</h1>"));
        assert!(HTTPS_NEEDED.contains("<code>submarine-sync-server admin</code>"));
        assert!(!HTTPS_NEEDED.contains("php"));
        assert_eq!(TOO_MANY_TRIES, "Too many failed tries. Wait a while, or use submarine-sync-server admin on the server.");
    }

    #[test]
    fn nonces_are_16_random_bytes_in_base64() {
        let (a, b) = (nonce(), nonce());
        assert_eq!(a.len(), 24);
        assert_ne!(a, b);
    }
}
```

Create `src/panel/session.rs` with only its tests:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_names_and_paths() {
        let c = Cookie::new(false, "", "/admin");
        assert_eq!((c.name, c.path.as_str(), c.secure), ("submarine_admin", "/admin", false));
        let c = Cookie::new(true, "", "/admin");
        assert_eq!((c.name, c.path.as_str(), c.secure), ("__Host-submarine_admin", "/", true));
        let c = Cookie::new(true, "/sub", "/sub/manage");
        assert_eq!((c.name, c.path.as_str()), ("__Secure-submarine_admin", "/sub/manage"));
        let c = Cookie::new(false, "/sub", "/sub/manage");
        assert_eq!((c.name, c.path.as_str()), ("submarine_admin", "/sub/manage"));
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
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --lib panel`
Expected: compile errors (`CSS`, `admin_page`, `Cookie` and the others are not found).

- [ ] **Step 4: Implement `panel::html`**

Put this above the tests in `src/panel/html.rs`. `CSS` is PHP `src/admin-panel.php:91-110` verbatim, one line per line, with no newline after the last line. The `the_css_is_phps` test checks it.

```rust
//! The panel's page text (admin-panel.php:83-137, 142-153, 225-229, 321-378), copied
//! byte for byte; the golden pages in testdata/ come from the PHP code itself (make.sh).

use crate::admin::{Listed, Totals};
use crate::php;

const CSS: &str = r#":root{--bg:#f6f7f9;--card:#fff;--ink:#1b1f24;--muted:#5b6672;--line:#dde2e8;--accent:#0b6bcb;--bad:#b42318;--ok:#067647;color-scheme:light}
@media (prefers-color-scheme:dark){:root{--bg:#0f1318;--card:#171c22;--ink:#e6eaef;--muted:#9aa5b1;--line:#2a323c;--accent:#5aa9f5;--bad:#f97066;--ok:#47cd89;color-scheme:dark}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:14px/1.45 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:24px 16px}
main{max-width:1100px;margin:0 auto}h1{font-size:20px;margin:0 0 4px}h2{font-size:15px;margin:0 0 10px}
.muted{color:var(--muted)}.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:16px;margin:0 0 16px}
.top{display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:16px}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:10px}
.stat b{display:block;font-size:20px}.stat span{color:var(--muted);font-size:12px}
form.inline{display:inline}input,button{font:inherit}
input[type=text],input[type=email],input[type=password],input[type=search]{padding:7px 9px;border:1px solid var(--line);border-radius:6px;background:var(--bg);color:var(--ink);min-width:0}
button{padding:7px 12px;border-radius:6px;border:1px solid var(--line);background:var(--card);color:var(--ink);cursor:pointer}
button.primary{background:var(--accent);border-color:var(--accent);color:#fff}button.danger{color:var(--bad)}
.row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}
.wrap{overflow-x:auto}table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:8px 6px;border-top:1px solid var(--line);vertical-align:top;white-space:nowrap}
th{font-weight:600;color:var(--muted);font-size:12px;border-top:0}td.actions{white-space:normal;min-width:260px}td.actions form{margin:0 4px 4px 0}
.flash{padding:10px 12px;border-radius:8px;margin:0 0 16px;border:1px solid var(--line);background:var(--card)}.flash.err{border-color:var(--bad);color:var(--bad)}
.code{font:600 15px ui-monospace,Menlo,Consolas,monospace;padding:12px;border:1px dashed var(--line);border-radius:8px;user-select:all;word-break:break-all;background:var(--bg)}
.login{max-width:360px;margin:8vh auto}.login input{width:100%;margin:6px 0 12px}
.pill{font-size:12px;padding:1px 7px;border-radius:999px;border:1px solid var(--line)}.pill.banned{color:var(--bad)}.pill.active{color:var(--ok)}
.pager{display:flex;gap:12px;margin-top:10px}"#;

/// The "HTTPS needed" card (admin-panel.php:144-147), naming the Rust command.
pub const HTTPS_NEEDED: &str = "<div class=\"card login\"><h1>HTTPS needed</h1><p>The admin panel only opens over HTTPS, so the password and the session can't be read on the way. Open it at its https:// address, or use the command line: <code>submarine-sync-server admin</code>. (For a browser on the server itself, plain http can be switched on with SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL.)</p></div>";

/// admin-panel.php:207, naming the Rust command.
pub const TOO_MANY_TRIES: &str =
    "Too many failed tries. Wait a while, or use submarine-sync-server admin on the server.";

pub const INVITE_HOW: &str = "In Submarine: Cloud sync, set the sync server to this one, choose \"Have a verify token? Continue verifying\", paste the code, then choose a password.";

pub const RESET_HOW: &str = "In Submarine: Cloud sync, Sign in, \"Forgot password?\", \"Already have a reset token? Continue\", paste the code and choose a new password. Every device of the account is signed out.";

/// htmlspecialchars($s, ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8').
pub fn h(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#039;"),
            _ => o.push(c),
        }
    }
    o
}

/// The page around a body (admin_page()).
pub fn admin_page(title: &str, body: &str, nonce: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex,nofollow\"><title>{}</title><style nonce=\"{}\">{CSS}</style></head><body><main>{body}</main></body></html>",
        h(title),
        h(nonce)
    )
}

/// base64_encode(random_bytes(16)).
pub fn nonce() -> String {
    use base64::Engine;
    let mut b = [0u8; 16];
    rand::fill(&mut b[..]);
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// The sign-in card (admin-panel.php:225-229).
pub fn login(panel: &str, error: Option<&str>) -> String {
    format!(
        "<div class=\"card login\"><h1>Submarine sync</h1><p class=\"muted\">Admin panel</p>{}<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"do\" value=\"login\"><label for=\"pw\">Admin password</label><input id=\"pw\" type=\"password\" name=\"password\" autocomplete=\"current-password\" autofocus required><button class=\"primary\" type=\"submit\">Sign in</button></form></div>",
        error
            .map(|e| format!("<div class=\"flash err\">{}</div>", h(e)))
            .unwrap_or_default(),
        h(panel)
    )
}

/// $hidden: one hidden input per field, in order.
pub fn hidden(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", h(k), h(v)))
        .collect()
}

/// bytes_text().
pub fn bytes_text(b: i64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1048576 {
        format!("{} KB", php::round_1(b as f64 / 1024.0))
    } else {
        format!("{} MB", php::round_1(b as f64 / 1048576.0))
    }
}

fn gmdate(ts: i64, fmt: &str) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format(fmt).to_string())
        .unwrap_or_default()
}

/// when_text(): how long ago, with the UTC time as its title.
pub fn when_text(ts: Option<i64>, now: i64) -> String {
    let ts = match ts {
        Some(t) if t != 0 => t,
        _ => return "<span class=\"muted\">-</span>".to_string(),
    };
    let s = now - ts;
    let t = if s < 120 {
        "just now".to_string()
    } else if s < 7200 {
        format!("{} min ago", s / 60)
    } else if s < 172800 {
        format!("{} h ago", s / 3600)
    } else {
        gmdate(ts, "%Y-%m-%d")
    };
    format!("<span title=\"{} UTC\">{}</span>", gmdate(ts, "%Y-%m-%d %H:%M"), h(&t))
}

/// How long a code works (admin-panel.php:333).
pub fn life_text(ttl: i64) -> String {
    if ttl % 86400 == 0 {
        format!("{} day{}", ttl / 86400, if ttl == 86400 { "" } else { "s" })
    } else {
        format!("{} hours", ttl / 3600)
    }
}

/// $self (admin-panel.php:243): the panel with this page's search and page number. Whether a
/// `?` follows is decided on `$q !== '' || $page > 1`; array_filter then drops a `'0'` search.
pub fn self_url(panel: &str, q: &str, page: i64) -> String {
    if q.is_empty() && page <= 1 {
        return panel.to_string();
    }
    let mut f: Vec<(&str, String)> = Vec::new();
    if php::truthy(q) {
        f.push(("q", q.to_string()));
    }
    if page > 1 {
        f.push(("page", page.to_string()));
    }
    format!("{panel}?{}", php::http_build_query(&f))
}

/// The pager's $link (admin-panel.php:373), escaped.
pub fn page_link(panel: &str, q: &str, page: i64) -> String {
    let mut f: Vec<(&str, String)> = Vec::new();
    if php::truthy(q) {
        f.push(("q", q.to_string()));
    }
    if page != 0 {
        f.push(("page", page.to_string()));
    }
    h(&format!("{panel}?{}", php::http_build_query(&f)))
}

/// An invitation or reset code, shown once.
pub struct CodeBox {
    pub title: String,
    pub code: String,
    pub ttl: i64,
    pub how: &'static str,
}

/// What the signed-in page shows (admin-panel.php:311-378).
pub struct Dashboard<'a> {
    pub panel: &'a str,
    pub self_url: &'a str,
    pub csrf: &'a str,
    pub q: &'a str,
    pub flash: Option<&'a str>,
    pub code_box: Option<&'a CodeBox>,
    pub totals: &'a Totals,
    pub signup_open: bool,
    pub total: i64,
    pub page: i64,
    pub pages: i64,
    pub rows: &'a [Listed],
    pub now: i64,
}

/// The signed-in page's body (admin-panel.php:321-378).
pub fn dashboard(d: &Dashboard) -> String {
    let form = |what: &str, extra: &[(&str, String)], label: &str, class: &str| -> String {
        let mut f = vec![("do", what.to_string()), ("csrf", d.csrf.to_string())];
        f.extend(extra.iter().cloned());
        format!(
            "<form class=\"inline\" method=\"post\" action=\"{}\">{}<button type=\"submit\"{}>{}</button></form>",
            h(d.self_url),
            hidden(&f),
            if class.is_empty() { String::new() } else { format!(" class=\"{class}\"") },
            h(label)
        )
    };

    let mut html = format!(
        "<div class=\"top\"><div><h1>Submarine sync</h1><div class=\"muted\">Admin panel. Accounts and sizes only; profiles stay encrypted.</div></div>{}</div>",
        form("logout", &[], "Sign out", "")
    );
    if let Some(f) = d.flash {
        html += &format!("<div class=\"flash\">{}</div>", h(f));
    }
    if let Some(c) = d.code_box {
        html += &format!(
            "<div class=\"card\"><h2>{}</h2><p class=\"muted\">Give this code to the person. It works once, for {}. It is shown only now.</p><div class=\"code\">{}</div><p>{}</p></div>",
            h(&c.title),
            h(&life_text(c.ttl)),
            h(&c.code),
            h(c.how)
        );
    }
    let t = d.totals;
    html += &format!(
        "<div class=\"card stats\"><div class=\"stat\"><b>{}</b><span>active accounts</span></div><div class=\"stat\"><b>{}</b><span>not finished</span></div><div class=\"stat\"><b>{}</b><span>suspended</span></div><div class=\"stat\"><b>{}</b><span>personal profiles</span></div><div class=\"stat\"><b>{}</b><span>shared profiles</span></div><div class=\"stat\"><b>{}</b><span>stored, {} records</span></div></div>",
        php::number_format(t.active),
        php::number_format(t.pending),
        php::number_format(t.banned),
        php::number_format(t.profiles),
        php::number_format(t.shares),
        h(&bytes_text(t.bytes)),
        php::number_format(t.records)
    );
    html += &format!(
        "<div class=\"card\"><h2>Invite someone</h2><form method=\"post\" action=\"{}\" class=\"row\">{}<input type=\"email\" name=\"email\" placeholder=\"email address\" required maxlength=\"191\"><button class=\"primary\" type=\"submit\">Make an invitation code</button></form><p class=\"muted\">Sign-up on this server: {}</p></div>",
        h(d.self_url),
        hidden(&[("do", "invite".to_string()), ("csrf", d.csrf.to_string())]),
        if d.signup_open { "open to anyone (code by mail)." } else { "by invitation only." }
    );
    html += &format!(
        "<div class=\"card\"><div class=\"top\"><h2>Accounts ({})</h2><form method=\"get\" action=\"{}\" class=\"row\"><input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"search email\"><button type=\"submit\">Search</button></form></div><div class=\"wrap\"><table><tr><th>Email</th><th>Status</th><th>Created</th><th>Last seen</th><th>Profiles</th><th>Storage</th><th>Actions</th></tr>",
        php::number_format(d.total),
        h(d.panel),
        h(d.q)
    );
    for u in d.rows {
        let status = match u.status.as_str() {
            "banned" => "suspended",
            "pending" => "not finished",
            _ => "active",
        };
        let seen = u.last_seen.unwrap_or(0).max(u.last_login.unwrap_or(0));
        let uid = [("uid", u.id.to_string())];
        let mut acts = String::new();
        if u.status == "active" {
            acts += &form("reset", &uid, "Reset code", "");
            acts += &form("signout", &uid, "Sign out everywhere", "");
        }
        acts += &(if u.status == "banned" {
            form("unsuspend", &uid, "Unsuspend", "")
        } else {
            form("suspend", &uid, "Suspend", "")
        });
        acts += &format!(
            "<form class=\"inline row\" method=\"post\" action=\"{}\">{}<input type=\"text\" name=\"confirm\" placeholder=\"type the email to delete\" autocomplete=\"off\" size=\"22\"><button class=\"danger\" type=\"submit\">Delete</button></form>",
            h(d.self_url),
            hidden(&[("do", "delete".to_string()), ("csrf", d.csrf.to_string()), ("uid", u.id.to_string())])
        );
        html += &format!(
            "<tr><td>{}</td><td><span class=\"pill {}\">{}</span></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"actions\">{}</td></tr>",
            h(&u.email),
            h(&u.status),
            h(status),
            h(&u.created.chars().take(10).collect::<String>()),
            when_text((seen != 0).then_some(seen), d.now),
            u.profiles,
            h(&bytes_text(u.bytes)),
            acts
        );
    }
    if d.rows.is_empty() {
        html += &format!(
            "<tr><td colspan=\"7\" class=\"muted\">No accounts{}</td></tr>",
            if d.q.is_empty() { " yet." } else { " match." }
        );
    }
    html += "</table></div>";
    if d.pages > 1 {
        html += "<div class=\"pager\">";
        if d.page > 1 {
            html += &format!("<a href=\"{}\">Newer</a>", page_link(d.panel, d.q, d.page - 1));
        }
        html += &format!("<span class=\"muted\">Page {} of {}</span>", d.page, d.pages);
        if d.page < d.pages {
            html += &format!("<a href=\"{}\">Older</a>", page_link(d.panel, d.q, d.page + 1));
        }
        html += "</div>";
    }
    html += "</div>";
    html
}
```

- [ ] **Step 5: Implement `panel::session`**

Put this above the tests in `src/panel/session.rs`. The SQL is PHP `src/admin-panel.php:177, 183, 185, 213, 239, 262, 313`, verbatim.

```rust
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
        let path = if https && at_root { "/".to_string() } else { panel.to_string() };
        Cookie { name, path, secure: https }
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
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --lib panel`
Expected: PASS. If a golden test fails, `assert_eq!` prints both strings. Fix the Rust side until it matches; never edit the generated `.html` files.

- [ ] **Step 7: fmt, clippy, commit**

`cargo fmt` may re-wrap long `format!` lines. That is fine: it doesn't change the string literals.

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
git add src/lib.rs src/panel
git commit -m "Admin panel page text and session cookie, checked against PHP's own output

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 6: The panel's flow, wired into the pipeline

**Files:**
- Modify: `src/panel/mod.rs` (the flow)
- Modify: `src/http/pipeline.rs:193-196` (the panel branch)
- Create: `tests/panel_test.rs`

**Interfaces:**
- Consumes:
  - Task 1: `vars::{parse_cookies, parse_urlencoded, Var, Vars}`, `php::ctype_digit`
  - Task 2: `util::docker_gateway`, `auth::password_verify`
  - Task 3: `admin::{Admin, AdminError}`
  - Task 4: `Reply::html`, `Ctx::read_post`, `pipeline::db_error_reply`
  - Task 5: `panel::html::*`, `panel::session::*`
- Produces:
  - `panel::handle(&mut Ctx) -> ApiResult` (async)
  - `panel::is_local(allow_http_local: bool, proxied: bool, remote: &str, gateway: Option<&str>, host_header: &str) -> bool`
  - `panel::host_name(&str) -> String`

Port PHP `src/admin-panel.php:43-379`, using the spec's section 2 as the map.

- [ ] **Step 1: Write the failing unit tests for the "local" rule**

Append to `src/panel/mod.rs`:

```rust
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
        assert!(!is_local(true, false, "127.0.0.1", None, "sync.example.test"));
        // In the Docker image, the host machine arrives from the container's gateway.
        assert!(is_local(true, false, "172.17.0.1", Some("172.17.0.1"), "localhost"));
        assert!(!is_local(true, false, "172.17.0.1", None, "localhost"));
        assert!(!is_local(true, false, "", Some(""), "localhost"));
        assert!(!is_local(true, false, "203.0.113.9", Some("172.17.0.1"), "localhost"));
    }
}
```

- [ ] **Step 2: Write the failing integration tests**

Create `tests/panel_test.rs`:

```rust
mod common;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Request};
use std::{net::SocketAddr, sync::Arc};
use submarine_sync_server::{auth, config, http::pipeline};
use tower::ServiceExt;

const PW: &str = "admin pass phrase 1";

/// The router as a browser on this machine (127.0.0.1) sees it.
async fn panel_app(with_hash: bool, extra: &[(&str, &str)]) -> Option<(axum::Router, sqlx::MySqlPool)> {
    let pool = common::test_pool().await?;
    let mut env: config::Env = [("SUBMARINE_TOKEN_PEPPER".to_string(), "ab".repeat(20))]
        .into_iter()
        .collect();
    if with_hash {
        env.insert("SUBMARINE_ADMIN_PASSWORD_HASH".into(), auth::password_hash(PW).await);
    }
    for (k, v) in extra {
        env.insert(k.to_string(), v.to_string());
    }
    let c = config::typed(&config::load_value(&env, None).unwrap());
    let state = Arc::new(pipeline::AppState {
        config: Arc::new(c),
        pool: pool.clone(),
        tasks: Default::default(),
    });
    let router = pipeline::router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5555))));
    Some((router, pool))
}

struct Got {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Got {
    fn h(&self, name: &str) -> &str {
        self.headers.get(name).map(|v| v.to_str().unwrap()).unwrap_or("")
    }
}

async fn send(app: &axum::Router, req: Request<Body>) -> Got {
    let r = app.clone().oneshot(req).await.unwrap();
    let status = r.status().as_u16();
    let headers = r.headers().clone();
    let bytes = axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap();
    Got { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
}

fn get(path: &str, cookie: &str, extra: &[(&str, &str)]) -> Request<Body> {
    let mut b = Request::get(path).header("host", "localhost");
    if !cookie.is_empty() {
        b = b.header("cookie", cookie);
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    b.body(Body::empty()).unwrap()
}

fn post(path: &str, cookie: &str, form: &str) -> Request<Body> {
    let mut b = Request::post(path)
        .header("host", "localhost")
        .header("content-type", "application/x-www-form-urlencoded");
    if !cookie.is_empty() {
        b = b.header("cookie", cookie);
    }
    b.body(Body::from(form.to_string())).unwrap()
}

#[tokio::test]
async fn off_without_a_hash_and_only_over_https_or_from_here() {
    let Some((app, _)) = panel_app(false, &[]).await else { return };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 404);
    assert!(r.body.contains("no_route"));

    let Some((app, _)) = panel_app(true, &[]).await else { return };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 403);
    assert!(r.body.contains("HTTPS needed"));
    assert!(r.body.contains("<code>submarine-sync-server admin</code>"));
    assert_eq!(r.h("content-type"), "text/html; charset=utf-8");
    assert_eq!(r.h("x-robots-tag"), "noindex, nofollow");
    assert_eq!(r.h("strict-transport-security"), "");

    let Some((app, _)) = panel_app(true, &[("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "1")]).await else { return };
    let r = send(&app, get("/admin", "", &[])).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Admin password"));
    // The style's nonce is the CSP's.
    let csp = r.h("content-security-policy").to_string();
    let nonce = csp.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap();
    assert!(r.body.contains(&format!("<style nonce=\"{nonce}\">")));
    assert!(!csp.contains("script-src") && !csp.contains("unsafe-inline"));
    for (k, v) in [("x-forwarded-for", "203.0.113.9"), ("forwarded", "for=203.0.113.9"), ("via", "1.1 proxy")] {
        assert_eq!(send(&app, get("/admin", "", &[(k, v)])).await.status, 403, "{k}");
    }
    let r = send(&app, Request::get("/admin").header("host", "sync.example.test").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, 403);
    assert_eq!(send(&app, get("/admin/", "", &[])).await.status, 200);
    assert_eq!(send(&app, get("/adminx", "", &[])).await.status, 404);
    let r = send(&app, Request::put("/admin").header("host", "localhost").body(Body::empty()).unwrap()).await;
    assert_eq!((r.status, r.h("allow")), (405, "GET, POST"));
    assert!(r.body.contains("<p>Method not allowed.</p>"));
}

#[tokio::test]
async fn sign_in_act_and_sign_out() {
    let Some((app, pool)) = panel_app(true, &[("SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL", "1")]).await else { return };
    sqlx::query("DELETE FROM rate_limits WHERE bucket LIKE 'admin:login:%'")
        .execute(&pool)
        .await
        .unwrap();

    let r = send(&app, post("/admin", "", "do=login&password=wrong")).await;
    assert_eq!(r.status, 401);
    assert!(r.body.contains("Wrong password."));

    let r = send(&app, post("/admin", "", &format!("do=login&password={}", PW.replace(' ', "+")))).await;
    assert_eq!((r.status, r.h("location")), (303, "/admin"));
    let set = r.h("set-cookie").to_string();
    assert!(set.starts_with("submarine_admin=") && set.ends_with("; path=/admin; HttpOnly; SameSite=Strict"), "{set}");
    let jar = set.split(';').next().unwrap().to_string();

    let r = send(&app, get("/admin", &jar, &[])).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("Invite someone") && r.body.contains("Accounts ("));
    let csrf = r.body.split("name=\"csrf\" value=\"").nth(1).unwrap()[..64].to_string();

    // Without the CSRF token nothing happens, and the next page says why.
    let r = send(&app, post("/admin", &jar, "do=invite&email=x%40stage.test")).await;
    assert_eq!(r.status, 303);
    assert!(send(&app, get("/admin", &jar, &[])).await.body.contains("That form was out of date. Try again."));

    // An invitation: its code is on the page at once.
    let email = format!("{}@stage.test", common::uniq("panel"));
    let r = send(&app, post("/admin", &jar, &format!("do=invite&csrf={csrf}&email={}", email.replace('@', "%40")))).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains(&format!("<h2>Invitation for {email}</h2>")));

    // A multipart form works too; an unknown account is said so.
    let body = format!(
        "--XX\r\nContent-Disposition: form-data; name=\"do\"\r\n\r\nunsuspend\r\n--XX\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n--XX\r\nContent-Disposition: form-data; name=\"uid\"\r\n\r\n0\r\n--XX--\r\n"
    );
    let req = Request::post("/admin")
        .header("host", "localhost")
        .header("cookie", &jar)
        .header("content-type", "multipart/form-data; boundary=XX")
        .body(Body::from(body))
        .unwrap();
    assert_eq!(send(&app, req).await.status, 303);
    assert!(send(&app, get("/admin", &jar, &[])).await.body.contains("There is no such account."));

    // Sign out: the cookie is cleared and the sign-in page is back.
    let r = send(&app, post("/admin", &jar, &format!("do=logout&csrf={csrf}"))).await;
    assert_eq!((r.status, r.h("location")), (303, "/admin"));
    assert_eq!(
        r.h("set-cookie"),
        "submarine_admin=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/admin; HttpOnly; SameSite=Strict"
    );
    assert!(send(&app, get("/admin", &jar, &[])).await.body.contains("Admin password"));
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test --lib panel && cargo test --test panel_test`
Expected: the unit tests fail to compile (`is_local` and `host_name` are not found). Once those exist, the integration tests fail, because `/admin` still answers 404 `no_route`.

- [ ] **Step 4: Implement the flow**

Replace the head of `src/panel/mod.rs` (keep its `mod tests`) with:

```rust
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
        Some(i) if i + 1 < h.len() && h[i + 1..].bytes().all(|b| b.is_ascii_digit()) => h[..i].to_string(),
        _ => h,
    }
}

/// Plain http is allowed only when the operator switched it on, and only for a browser on
/// this machine. Both must say so: the browser was given a loopback name (http://localhost...,
/// also through an SSH tunnel), and the connection comes from this machine (loopback; in the
/// Docker image, from the host, whose connections to the published port arrive from the
/// container's gateway). The name alone can be made up by anyone who reaches the port; the
/// address alone is also what a reverse proxy on this machine has.
pub fn is_local(allow_http_local: bool, proxied: bool, remote: &str, gateway: Option<&str>, host_header: &str) -> bool {
    let from_here = remote == "127.0.0.1" || remote == "::1" || (!remote.is_empty() && gateway == Some(remote));
    allow_http_local
        && !proxied
        && from_here
        && matches!(host_name(host_header).as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

/// What every answer of the panel carries: the CSP nonce, and whether HSTS goes out.
struct Out {
    nonce: String,
    https: bool,
}

impl Out {
    fn page(&self, status: u16, title: &str, body: &str) -> Reply {
        Reply::html(status, html::admin_page(title, body, &self.nonce), &self.nonce, self.https)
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
    let out = Out { nonce: html::nonce(), https };

    // HTTPS, or a browser on this machine.
    if !https && !local {
        return Ok(out.page(403, "Admin panel", html::HTTPS_NEEDED));
    }
    if !matches!(ctx.method.as_str(), "GET" | "HEAD" | "POST") {
        return Ok(out
            .page(405, "Admin panel", "<p>Method not allowed.</p>")
            .header("allow", "GET, POST"));
    }
    let post = if ctx.method == Method::POST { ctx.read_post().await } else { Vars::default() };

    // The session.
    let cookie = Cookie::new(https, &cfg.base_path, &panel);
    let pw_tag = session::pw_tag(&cfg.admin.password_hash);
    let raw = vars::parse_cookies(&ctx.header("cookie").unwrap_or_default())
        .str(cookie.name)
        .to_string();
    let mut found = None;
    if session::is_token(&raw)
        && let Some(row) = session::find(&pool, &util::hash_token(&raw, &cfg.security.token_pepper)).await?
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
            session::set_flash(&pool, &sess.token_hash, "That form was out of date. Try again.").await?;
            return Ok(out.redirect(&self_url));
        }
        let uid_text = post.str("uid");
        let uid = if php::ctype_digit(uid_text) { php::int_from_str(uid_text) } else { 0 };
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
    let rows = admin.list(&q, PAGE_SIZE, (page - 1) * PAGE_SIZE).await.map_err(uncaught)?;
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
                ctx.audit(None, None, "admin_login", false, Some("rate_limited")).await?;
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
            ctx.audit(None, None, "admin_login", false, Some("bad_password")).await?;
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
            Ok(Done::Flash(format!("Suspended {email} and signed it out everywhere.")))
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
            Ok(Done::Flash(format!("Signed out of {n} device{}.", if n == 1 { "" } else { "s" })))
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
            Ok(Done::Flash(format!("Deleted {} and everything it held.", u.email)))
        }
        _ => Err(AdminError::Invalid("Unknown action.".to_string())),
    }
}
```

If clippy reports `too_many_arguments` on `sign_in`, add `#[allow(clippy::too_many_arguments)]` above it, as `audit::log` does. Do not restructure the function.

- [ ] **Step 5: Wire the panel into the pipeline**

In `src/http/pipeline.rs`, replace the two comment lines at 193-194 ("Phase 2: the admin panel ...") with:

```rust
    // The admin panel, when it is switched on (api.php:197-202): matched on the route
    // before the optional /api is taken off.
    let admin = &ctx.cfg().admin;
    let to_panel = !admin.password_hash.is_empty() && ctx.route.trim_end_matches('/') == admin.path;
    if to_panel {
        return crate::panel::handle(ctx).await;
    }
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --lib panel && cargo test --test panel_test && cargo test`
Expected: PASS.

- [ ] **Step 7: Run the panel's parity suite (it is not in the default list yet)**

Run: `scripts/parity.sh admin-test`
Expected: ends with `ALL SUITES PASS`. The `dockerGateway` check at line 56 passes too, but it tests PHP's own function in the test process, not the server; Task 7 removes it. If a check fails, read `target/parity/server.log` and the failing check's lines in `tests/parity/admin-test.php`, fix the Rust code, and rerun.

- [ ] **Step 8: fmt, clippy, commit**

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings
git add src/panel/mod.rs src/http/pipeline.rs tests/panel_test.rs
git commit -m "The web admin panel: sign-in, session, actions and pages

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

---

### Task 7: Parity suite, documents, acceptance

**Files:**
- Modify: `tests/parity/admin-test.php` (lines 2 and 56)
- Modify: `tests/parity/run.sh` (default list)
- Modify: `tests/parity/README.md`
- Modify: `CLAUDE.md`
- Modify: `docs/superpowers/phase1-followups.md`

- [ ] **Step 1: The kind-4 change to `admin-test.php`**

In `tests/parity/admin-test.php`:
- Replace line 2, `// Phase 2: the web admin panel. Not in run.sh's default list until then.`, with `// The web admin panel. In run.sh's default list since phase 2.`
- Delete line 56: `check('the gateway rule is only for the Docker image', \Submarine\Lib\Util::dockerGateway(), null);`. Its case is now the Rust test `util::tests::the_gateway_rule_is_only_for_the_docker_image` (Task 2).

Change nothing else in the file.

- [ ] **Step 2: Add `admin-test` to the default list**

In `tests/parity/run.sh`, the default list becomes:

```sh
suites=${*:-harness-test api-test auth-test delta-test gzip-test mail-test admin-cli-test admin-test smoke-test}
```

- [ ] **Step 3: Update `tests/parity/README.md`**

- The "Acceptance (phase 1)" paragraph: after it, add `Phase 2 adds \`admin-test\` (the web admin panel) to the default list; acceptance is the same, with nine suites.`
- The default-list sentence becomes: ``The default list is `harness-test api-test auth-test delta-test gzip-test mail-test admin-cli-test admin-test smoke-test`.`` Delete the next sentence (``\`admin-test\` (the web admin panel) is phase 2 and is not in the list.``).
- Section "3. `admin-test.php` split", last bullet: replace "and a first comment line saying it is phase 2 and not in `run.sh`'s default list." with "and a first comment line saying it is in `run.sh`'s default list since phase 2."
- Section "4. In-process PHP checks moved to Rust": add the bullet ``- `admin-test.php`: the `Util::dockerGateway()` check (PHP line 56, "the gateway rule is only for the Docker image"), now `util::tests::the_gateway_rule_is_only_for_the_docker_image`; the other gateway cases are `util::gateway_from_route`'s tests.``

- [ ] **Step 4: Update `CLAUDE.md`**

- In "## Commands", the `scripts/parity.sh` bullet: replace "(`admin-test` is phase 2, so it is not in it)" with "(nine suites, `admin-test` included)". Add a bullet after it: ``- `src/panel/testdata/make.sh` regenerates the admin panel's golden pages from the PHP panel's own code (needs the parity runner image). They are the oracle for the panel's HTML: never edit them by hand.``
- Under "## Decided deviations from the PHP server", add a fourth bullet after the `mail.transport` one:
  ```markdown
  - **Command names in text.** Where PHP's text names a PHP command, the Rust text names the Rust one: `php bin/admin.php` → `submarine-sync-server admin`, `php bin/migrate.php` → `submarine-sync-server migrate`, `config.php` → `config.toml`. This covers CLI output, config problems and the admin panel's HTML (the "HTTPS needed" page and the sign-in rate-limit message).
  ```
- In "## Request pipeline", item 4, after "the admin UI in `src/admin-panel.php` (HTML, a cookie session, CSRF, `admin_sessions` table)", add: ``; in Rust `src/panel/`, which reads its forms as PHP fills `$_POST` (urlencoded and multipart, `post_max_size` 6 MB, `max_input_vars` 1000: `src/http/vars.rs`)``.
- In "## Wire-level invariants", the **Passwords** bullet: append ``The admin password hash may also be `$argon2i$`/`$argon2id$` (PHP's `password_verify` takes them); `auth::password_verify` checks those with the `argon2` crate.``

- [ ] **Step 5: Update `docs/superpowers/phase1-followups.md`**

- Delete the section "## Before phase 2 (admin panel)" and its two bullets: both are done.
- Add two rows at the end of the "Known small differences from PHP" table:
  ```markdown
  | Admin panel DB error | A `Set-Cookie` the panel had set before the error is not sent. | `setcookie()` already happened, so the 500/503 JSON carries it. |
  | Admin panel multipart forms | Odd bodies (a part without a name, a broken boundary, non-UTF-8 names) parse the way `multer` reads them. | PHP's rfc1867 parser. |
  ```

- [ ] **Step 6: Full acceptance run**

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
eval "$(scripts/dev-db.sh)" && cargo test
scripts/parity.sh
scripts/parity.sh
grep -E '[0-9a-f]{48}' target/parity/server.log
```

Expected:
- fmt and clippy are clean, and `cargo test` passes;
- both `scripts/parity.sh` runs end with `ALL SUITES PASS`, with `admin-test` among the nine suites;
- the `grep` prints nothing.

If a timing check fails (for example "refused tries are answered at once"), rerun it once on an idle machine before changing any code. If it fails again, treat it as a bug.

- [ ] **Step 7: Commit**

```bash
git add tests/parity/admin-test.php tests/parity/run.sh tests/parity/README.md CLAUDE.md docs/superpowers/phase1-followups.md
git commit -m "admin-test joins the parity suites; phase 2 docs

Co-Authored-By: Claude Code <noreply@anthropic.com>"
```

# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this repo is

A Rust rewrite of the Submarine sync server that matches it 1:1. The user writes in Traditional Chinese; answer in kind.

- **Spec / reference implementation:** `/home/suddy/submarine-sync-server` (PHP 8.1+, MariaDB). Its behavior is the spec. When the spec is unclear, read the PHP, not its README. Its comments explain *why* each rule exists (timing, races, lock order). Read them before you simplify anything.
- **Client:** `/home/suddy/Submarine` (Tauri app). The server side of the protocol is used from `src-tauri/src/cloud.rs` (endpoints, gzip negotiation, delta cursor), `src-tauri/src/cloud_config.rs` (server URL normalization, `/health` check) and `src-tauri/src/hlc.rs` (the `updated_at` stamp format). The app must work against this server **with no changes**.
- "1:1" means the same HTTP routes, request/response JSON, status codes, error codes and messages, headers, DB schema (the same MariaDB database must work with either server), config variables, CLI commands (`admin`, `cron`, `migrate`) and admin panel. Two of these surfaces are easy to overlook: the mail subjects and bodies in `src/lib/Mailer.php` (checked by `mail-test.php`), and the admin panel's HTML text, cookies and CSP in `src/admin-panel.php` (`admin-test.php` asserts on strings such as `Admin password`, `Wrong password.`, `Too many failed tries`, `HTTPS needed`, and on the `name="csrf"` field).

Unless a path says otherwise, every `src/…`, `bin/…`, `tests/…` and `schema.sql` path below is in the PHP repo.

Stack: axum + tokio + sqlx (MySQL), one binary with the subcommands `serve | migrate | cron | admin`. The work is split into three phases: 1. the core server and CLI, 2. the web admin panel, 3. deployment (Docker, `install.sh`, the `submarine-sync` command). The design for each phase is in `docs/superpowers/specs/`; read the current phase's spec before you change its structure.

## Commands

- `cargo build`, `cargo test`, `cargo test --lib <module>` (for example `cargo test --lib util`).
- `eval "$(scripts/dev-db.sh)"` starts (or reuses) a MariaDB container and exports `SUBMARINE_TEST_DB_URL`. Run it before `cargo test`, or the DB integration tests skip themselves.
- `scripts/parity.sh [suite ...]` builds the release binary and runs the PHP suites against it in Docker. With no arguments it runs the default suite list (nine suites, `admin-test` included) and ends with `ALL SUITES PASS`. The server log is in `target/parity/server.log`.
- `src/panel/testdata/make.sh` (in this repo) regenerates the admin panel's golden pages from the PHP panel's own code (needs the parity runner image). They are the oracle for the panel's HTML: never edit them by hand.
- `SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh`, `… tests/docker/ops-test.sh`, `… tests/kubernetes/e2e.sh`: the Docker image and compose stack, the `submarine-sync` command, and the Kubernetes manifests on kind (see `tests/docker/README.md`). Each builds what it needs and ends with `ALL PASS`.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` must both be clean.

## Running the reference suites (parity oracle)

`php` and `mariadb` are not installed on this machine; `docker` is. The PHP repo's end-to-end suites (`tests/*-test.php`, see its `tests/README.md`) talk to a server over HTTP **and to its database directly**. So the Rust server must run against the same MariaDB the suites use. They empty the database, and they refuse to run without `SUBMARINE_TEST_DISPOSABLE=1`.

The suites now run through `scripts/parity.sh` (see `tests/parity/README.md`). The script builds the runner image and a throwaway MariaDB, and runs the suites in `tests/parity/` (copies of the PHP ones, plus the harness) against the release binary. `scripts/parity.sh api-test delta-test` runs just those. The suites start and restart the server themselves.

Each check prints `PASS`/`FAIL`, and each suite ends with `ALL PASS` or a count of failures. `json-shape-test.php` and `config-test.php` need no server and are Rust unit tests now. The PHP repo's `tests/docker/e2e.sh` is the original of this repo's own `tests/docker/e2e.sh`, `ops-test.sh` and `tests/kubernetes/e2e.sh`, which build and test the Docker stack, the `submarine-sync` command and the Kubernetes manifests (see `tests/docker/README.md`).

## Request pipeline (see `src/api.php`, top to bottom)

1. Bootstrap (`src/lib/Bootstrap.php`): load the config. In PHP, an invalid config makes every request answer **500 `misconfigured`**; the Rust version refuses to start instead (see "Decided deviations"). If the DB is unreachable, the answer is **503 `db_unavailable`**. On connect, drop `ANSI_QUOTES`/`ANSI` from the session `sql_mode`, because the SQL uses `"double-quoted"` string literals.
2. Client IP (`Util::clientIp`): use `REMOTE_ADDR` unless the peer is a trusted proxy (an IP, a CIDR, or a host name, and a host name is resolved only for private or loopback peers). For `X-Forwarded-For`, walk the list from the right. Rate-limit keys use the address itself for IPv4 and the **/64** for IPv6 (`Util::rateKeyIp`).
3. The global per-IP rate limit runs **before routing**: 429 `rate_limited` plus `Retry-After`. It is logged once per window, not once per request.
4. Routing: strip `base_path` (anything outside it → 404 `no_route`). The admin panel is matched on the route **before** the optional `/api` prefix is stripped, and only when `admin.password_hash` is set. Then strip a leading `/api`, then dispatch. Auth routes are in `api.php`, `/sync` in `src/sync.php`, `/keys/*` and `/shares/*` in `src/sharing.php`, the admin UI in `src/admin-panel.php` (HTML, a cookie session, CSRF, `admin_sessions` table); in Rust `src/panel/`, which reads its forms as PHP fills `$_POST` (urlencoded and multipart, `post_max_size` 6 MB, `max_input_vars` 1000: `src/http/vars.rs`).
5. Authenticated endpoints (`Auth::requireAuth`): the token comes from `X-Auth-Token` first, then `Authorization: Bearer`. It must be 32–128 chars. The DB stores only `HMAC-SHA256(token, pepper)` in hex. After auth, the sync and sharing endpoints (`/sync*`, `/keys/*`, `/shares/*`) also apply a per-user rate limit (`rate_user_global`). The `/auth/*` routes do not.

## Wire-level invariants that are easy to break

- **Response shape:** errors are `{"error": code, "message": text, ...extra}`. Every JSON answer carries the fixed header set in `Util::jsonHeaders` (no-store, nosniff, CSP, HSTS, `X-Frame-Options`, `Referrer-Policy`). JSON is encoded with unescaped unicode and slashes. An empty PHP array encodes as `[]`, never `{}`.
- **Body reading (`Util::readJson`):** the per-endpoint size cap applies (413 `body_too_large`, also checked **after** gunzip). A non-empty body must be `application/json` (415). The JSON shape guard (`jsonShapeOk`) rejects bodies ≥16 KB that have >1000 keys in one object or nesting deeper than 64. A non-string field reads as `''` (`Util::str`), never as an error.
- **Gzip is only for `POST /sync` and `POST /shares/sync`.** Those endpoints accept a gzipped request body, send an `Accept-Encoding: gzip` response header plus `Vary`, and gzip answers ≥1024 bytes when the client's `Accept-Encoding` allows it (q>0). On every other endpoint a `Content-Encoding` other than identity gets 415, and no answer is compressed.
- **Account-existence privacy:** `signup`, `request-reset` and `request-login` give the same body at the same moment (`Util::holdUntil(account_mail_floor_ms)`, measured from **request start**). They send the response first, then send the mail (`sendJsonThenContinue` with `ignore_user_abort`). In Rust, the mail work must keep running if the client disconnects, so spawn it detached instead of awaiting it in the handler. A failed login is held until `login_fail_floor_ms`. When there is no real hash, the bcrypt check runs against a dummy hash at the same cost (`Auth::DUMMY_HASHES`).
- **Passwords:** bcrypt at PHP 8.4's default cost of 12. The password must be 8–72 bytes and contain no NUL. Hashes written by Rust must stay readable by PHP tooling. PHP's `password_get_info` only recognizes `$2y$`, so emit `$2y$`, not `$2b$` (the `bcrypt` crate defaults to `$2b$`). The admin password hash may also be `$argon2i$`/`$argon2id$` (PHP's `password_verify` takes them); `auth::password_verify` checks those with the `argon2` crate.
- **One-time codes:** the flows are verify/invite → claim → set-password, plus reset and login codes. A code is consumed by an `UPDATE … used_at` inside the transaction that acts on it, and only the request whose UPDATE affected 1 row proceeds. Before a new reset or login code is issued, all but the newest 2 are pruned. Mail has a server-wide hourly cap, and sign-up codes may use half of it.
- **Sync records:** LWW on `updated_at` as a **byte-string comparison** (`ascii_bin` collation). A stamp must match `^\d{15}:\d{5}:[0-9A-Za-z]{1,26}$` and be no more than 1 day ahead of the clock. An invalid record is skipped silently, not refused. Limits per request: 5000 records, a 4 MB body, a 2 MB hex blob per record. A deletion is stored without its blob.
- **Quotas** (507 `quota_exceeded`): checked after the push and before the commit, then rolled back. A push that doesn't grow usage is always accepted, so a full account can delete its way back under quota.

## Delta sync and locking (`src/lib/SyncDelta.php`, `src/sync.php`, `src/sharing.php`, `src/lib/Account.php`)

- Each partition (`sync_revs` per user+profile, `shared_revs` per share) has a `rev` counter and a random `epoch`. `SyncDelta::ensure` creates the counter row **before** the transaction (creating it inside could deadlock). `open` locks it `FOR UPDATE` for the whole exchange. A write that changed nothing gives its revision back.
- The client sends `since_rev` and `epoch`. If the epoch is stale or the rev is beyond the counter, the answer is the full set plus `full: true`. A delta answer leaves out the rows this exchange wrote and includes the server's copy of records the client sent stale.
- **Lock order must not change:** the `users` row (`FOR UPDATE`) → `sync_revs` → `shared_revs` (sorted by share_id) → share rows. Every path that takes several locks follows it. Reordering deadlocks under the concurrent tests.
- **Affected-row counts are part of the logic.** `noted()` uses `rowCount()` to tell whether an upsert changed anything. Signup uses `INSERT … ON DUPLICATE KEY UPDATE id = id` and checks `rowCount() === 1`. PDO/MySQL reports *changed* rows (no `CLIENT_FOUND_ROWS`). sqlx turns `CLIENT_FOUND_ROWS` **on by default**, so connections must use `MySqlConnectOptions::found_rows(false)`.
- **Rate limiter (`src/lib/RateLimit.php`):** fixed windows in the `rate_limits` table. `hit()` reads its count through `LAST_INSERT_ID(expr)`, which is per connection, so the upsert and the `SELECT LAST_INSERT_ID()` must run on the **same pooled connection**. Bucket names longer than 120 chars are truncated and get a hash suffix.

## Schema, migrations, CLI

- `schema.sql` (MariaDB 10.6+/MySQL 8) is idempotent, and `bin/migrate.php` adds the ALTERs for old versions. Reuse both verbatim. The SQL is MariaDB-specific (`ON DUPLICATE KEY UPDATE … VALUES()`, `INSERT IGNORE`, `GET_LOCK`, `FORCE INDEX`, `LAST_INSERT_ID(expr)`).
- Timestamps are `BIGINT` unix seconds, except `users.created_at`, which is `DATETIME`. It is written with `NOW()` and compared with `FROM_UNIXTIME(?)` (in cron). Keep that arithmetic in SQL so the DB session timezone stays consistent.
- `bin/admin.php`: invite, reset-code, list, suspend, unsuspend, signout, delete, hash-password, check. `bin/cron.php [--loop]`: hourly cleanup under `GET_LOCK('submarine_cron')`. `bin/migrate.php [--wait=N]`. Account deletion goes through `Account::delete` everywhere.
- Config (`src/lib/Config.php`) has three layers: defaults, then a config file (in PHP, `config.php`; for the Rust version see "Decided deviations" below), then `SUBMARINE_*` env. `Config::problems` defines the validation messages. The README's settings table and `docker-compose.yml` must stay in sync with it, and `tests/deploy_test.rs` checks that they do here (`tests/config-test.php` did in PHP).
- Deployment (phase 3): `Dockerfile`, `docker-compose.yml`, `install.sh`, `submarine-sync`, `setup.sh` and `.env.example` are the PHP repo's files with only the edits in the phase 3 spec. Diff them against PHP when you change them. The image is `ghcr.io/lxtsuddy/submarine-sync-server-rs`; releases are in `docs/RELEASING.md`. `deploy/kubernetes` and `deploy/systemd/submarine-sync-server*` are this repo's own.

## Decided deviations from the PHP server

These are the only intended differences. Everything else stays 1:1.

- **Config is loaded once, at startup.** Changing it means restarting the server; nothing reloads at runtime. The layers stay the same (defaults → config file → `SUBMARINE_*` env) and so do the env names, the `Config::problems` checks and their messages. The file can't be `config.php`, because Rust can't run PHP. It is **TOML**, with the same nested keys as `Config::defaults()` (for example `[db]`, `[security]`, `[mail]`, `[limits]`). `SUBMARINE_CONFIG_FILE` gives its path; the default is `config.toml` in the server's folder. As in `Config::load`, a file that sets `quota.bytes`/`quota.records` but not `share_bytes`/`share_records` uses the same values for shares too. Ship a `config.example.toml` that matches `config.example.php`.
- **Bad config means the server refuses to start.** It prints each problem and exits non-zero, and it never answers 500 `misconfigured`. The same goes for the CLI commands. (A database that goes down while the server runs still gets 503 `db_unavailable` per request.)
- **There is no `mail.transport = mail`.** The only values are `off` and `smtp`. `mail` is a config problem, so the server won't start with it. The README and `.env` text that mention it go too.
- **A `listen` setting** (`SUBMARINE_LISTEN`, default `0.0.0.0:8080`): Apache listened for PHP. In the Docker image the entrypoint sets `[::]:8080` when the container has IPv6 at all, as Apache's `Listen 8080` took both.
- **Command names in text.** Where PHP's text names a PHP command, the Rust text names the Rust one: `php bin/admin.php` → `submarine-sync-server admin`, `php bin/migrate.php` → `submarine-sync-server migrate`, `config.php` → `config.toml`. This covers CLI output, config problems and the admin panel's HTML (the "HTTPS needed" page and the sign-in rate-limit message).
- **`serve` writes the access log itself**, on stdout, in Apache's format `%a %t "%m %U %H" %>s %B %Dus` (the path without the query string, the TCP peer as `%a`). PHP's came from Apache (`docker/apache.conf`).

**How the test suites change to match.** The PHP repo is the reference and stays untouched: the suites are copied into this repo and changed there.
- `setConfig()` / `restoreConfig()` (in `tests/lib.php`) currently swap `config.php` atomically, and the next request reads the new file. Instead they write the new config file, **restart the Rust server**, and wait for `/health`. `tests/lib.php` itself currently reads `config.php` through PHP's `Config::load` to find the DB; it takes the DB settings from the environment instead.
- Checks that expect 500 `misconfigured` (for example `api-test.php:141`, `signup=open` without mail) become checks that the server **fails to start** and prints the matching problem.
- `config-test.php` tests PHP's loader directly, so it becomes Rust tests of the config loader. It checks the same env table, the same normalization (lowercasing, stripping CR/LF from `from_name`, trimming trailing `/`) and the same problem messages.
- Drop the checks and settings that use the `mail` transport. The `smtp` cases in `mail-test.php` stay.

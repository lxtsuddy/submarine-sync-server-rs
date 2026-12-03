# Phase 1 follow-ups

These items were left open when phase 1 finished. The final review triaged every one as "can wait". It covers
review findings made during the work, the controller's rulings, and the final whole-branch review.

## Known small differences from PHP

| Area | Rust behaviour | PHP behaviour |
|---|---|---|
| `php::to_string` (config reach only) | Floats print in Rust's shortest form. | `precision=14`, `1.0E+25` style. |
| `int_from_str("1e999")` | Gives 0. | Gives `i64::MAX`. |
| JSON number `1e999` | serde rejects it, so the body reads as `{}`. | Decodes to INF and continues. |
| `php::field` | Treats `"+1"`/`"01"` as list indexes. | Treats them as string keys. |
| `$_GET` names | Only the `token` / `token[...]` rule is modelled. | Also turns `.` and space into `_` and strips leading spaces. |
| Accept-Encoding `q=` | Parsed strictly. | `(float)` takes the numeric prefix (`0.5abc` → 0.5). |
| Config path that is a directory | An error. | Skipped (`is_file`). |
| Empty TOML table | Merges as a no-op. | `array_is_list([])` would replace the section. |
| SMTP `Date` | Always `+0000`. | Server time zone. |
| SMTP `tls` mode | Connect and handshake get 10 s each. | One 10 s connect. |
| Connect and handshake error text | sqlx/rustls wording. | PDO/OpenSSL wording. |
| `migrate` connect failure | Prints sqlx's "pool timed out" after 5 s. | Prints the real cause. |
| `migrate` schema failure | Exit 1. | Exit 255. |
| cron `GET_LOCK` query error | Returns 1 and keeps looping. | Uncaught exception, exit 255. |
| 500 log line | `[submarine] {e}`. | `Class: msg @ file:line`. |
| Handler panic | Drops the connection. The audit found none reachable from client input. | 500 `internal`. |
| `/shares/create` retry | A failed ROLLBACK after 40001/1020 is ignored and the retry proceeds. | Surfaces the error. |
| Admin panel DB error | A `Set-Cookie` the panel had set before the error is not sent. | `setcookie()` already happened, so the 500/503 JSON carries it. |
| Admin panel multipart forms | Odd bodies (a part without a name, a broken boundary, non-UTF-8 names) parse the way `multer` reads them. | PHP's rfc1867 parser. |
| Admin panel form values (urlencoded/multipart) | Bytes that aren't UTF-8 are replaced (lossy), e.g. a non-UTF-8 password byte or search text. | Keeps the raw bytes. |
| Admin panel POST `Content-Type` | The media type is cut at `;` and trimmed. | Cut at the first `;`, `,` or space, untrimmed. |
| Request line and header size | hyper's limits (about 400 KB of head). | Apache's LimitRequestLine / LimitRequestFieldSize 8190: 414 / 400. |
| Access log %U path normalisation | %-decoded only. | Apache's r->uri also merges // and resolves ./.. segments. |
| Connection whose request head times out | Closed, no log line. | Apache answers 408 and logs it. |
| Kept-alive idle connection | Closed after 60 s (the head timeout). | `KeepAliveTimeout 5`, `MaxKeepAliveRequests 100`. |
| Access log `%U` of a broken %-escape | Kept as it is. | Apache answers 400 before it gets that far. |
| Request body over 6 MB | Each route applies its own cap (e.g. /sync 4 MB, after auth: an unauthenticated one gets 401). | Apache's LimitRequestBody answered 413 before PHP ran. |
| Body that stops coming | The idle clock starts at the handler's first read; the stalled read surfaces as 413 body_too_large, then the connection closes. | Apache's Timeout per read; PHP saw a truncated body. |

## Code tidy-ups

- `Reply::header` takes `&'static str` and panics on a non-lowercase name. All current callers are lowercase.
- `Ctx.body` is a `Mutex<Option<Body>>` only to make `Ctx: Sync`.
- `check_password!` (sharing) hides an early return.
- `login_with_link` reads a positional tuple, and `unwrap_or(0)` fallbacks remain.
- The after-job closures in the auth routes clone more than they need to.
- Row helpers turn decode errors into 0, `""` or None silently.
- `Caller` lacks `Debug` and `Clone`.
- `admin::{Found, Code, Listed, Totals}` don't derive `Debug`.
- `panel::uncaught` has two identical arms (`Invalid`, `Internal`) that could be one.

## Tests

- DB integration tests skip when `SUBMARINE_TEST_DB_URL` is unset. Make them fail under CI.
- No tests yet for:
  - STARTTLS happy path, the buffered-bytes refusal, TLS mode, the `expect` error texts and the `send_*` bodies (`mail-test` covers part of this);
  - the 40001/1020 `/shares/create` retry and its 503 `busy`;
  - the upgrade ALTER paths in `migrate`.
- Possibly flaky tests:
  - `rate_limit_test` uses a 60 s window that can straddle a minute boundary.
  - The anonymous-cap test picks a random octet, which can collide.
- The json-shape flood test lacks PHP's "refused within 0.2 s" timing assertion.
- No test checks that `help`, `--help` and `-h` exit 0.

## Parity harness

- `server_start` can be fooled by a stale listener. Recheck that the process is running after `fsockopen`.
- `scripts/parity.sh`: the EXIT trap doesn't run on Ctrl-C under dash.
- `expectStartFailure` matches stdout and stderr together.
- `toml_of` edge cases are not triggered by any suite today: key slashes, null, an empty assoc array, a list of maps, non-UTF-8.
- `done()` and `restoreConfig()` always restart the server.
- `SUBMARINE_TEST_BIN` is fixed to `target/release`.
- The compose project name is fixed.
- `run.sh` checks the smoke server is alive through `/proc/<pid>`. `kill -0` is more portable.

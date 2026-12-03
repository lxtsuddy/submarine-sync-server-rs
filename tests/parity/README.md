# Parity harness

The PHP server's own end-to-end suites, run against this Rust server. They come from
`/home/suddy/submarine-sync-server` at commit `8fcd6f5` and change only in the four ways listed below.

## Run them

```sh
scripts/parity.sh                    # every suite in run.sh's default list
scripts/parity.sh harness-test       # one or more by name
scripts/parity.sh api-test delta-test
```

The script builds the release binary on the host, builds the runner image (`Dockerfile`: `php:8.4-cli-trixie`
with `pdo_mysql` and `openssl`), starts a throwaway MariaDB (`compose.yml`, project `submarine-parity`, data on
tmpfs), and runs `run.sh` in the runner. The containers, network and volumes are removed when it exits. It exits
non-zero if any suite fails, and `run.sh` ends with `ALL SUITES PASS` or `FAILED: <suites>`.

The server's log (stdout and stderr of every `serve` the suites start) is kept in `target/parity/server.log`;
`run.sh` empties it at the start of each run. The file is written from the container, so it belongs to root.

Acceptance (phase 1): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` (with the dev DB)
are clean, and `scripts/parity.sh` ends with `ALL SUITES PASS` twice in a row, with no token-like string in
`server.log` (`grep -oE '[0-9a-f]{48,}' target/parity/server.log | grep -vxE 'a+'` prints nothing; the access log records paths, and `api-test` sends a 3000-'a' path on purpose, while random tokens are never all 'a'). The `smoke-test` step first rewrites the
TOML file with `write-toml.php` and stops waiting for the port if the server process has died.

Phase 2 adds `admin-test` (the web admin panel) to the default list; acceptance is the same, with nine suites.

The default list is `harness-test api-test auth-test delta-test gzip-test mail-test admin-cli-test admin-test smoke-test`.

## Settings: two files

The test process keeps the settings as a PHP array file (`/tmp/parity/test-config.php` in the container), as the
PHP suites always have: `setConfig()` merges into it and `restoreConfig()` puts it back. `php-lib/` is a copy of the
PHP `src/lib/*.php`; it exists only so the test process can compute the merged settings (`$cfg`) and open its own
database connection (`$pdo`) the way the PHP suites do. The Rust server never sees it.

From that file `lib.php` (through `toml.php`) writes `<file>.toml` for the server, adding `listen` from
`SUBMARINE_TEST_URL`. The server reads its settings only when it starts, so `lib.php` starts the server itself
(`server_start()`, when `lib.php` is loaded) and restarts it on every `setConfig()`/`restoreConfig()`, and stops it at
exit. `bin_run()` runs other subcommands (`migrate`, `cron`, `admin ...`) with the same TOML file. `write-toml.php`
writes the TOML once in `run.sh`, before `migrate` and the smoke test, which don't load `lib.php`.

Environment the suites need (set by `compose.yml` and `run.sh`): `SUBMARINE_CONFIG_FILE` (the PHP array file),
`SUBMARINE_TEST_BIN` (the binary), `SUBMARINE_TEST_DISPOSABLE=1`, `SUBMARINE_TEST_URL`, `SUBMARINE_TEST_SERVER_LOG`.
The server's environment is only `PATH` and `SUBMARINE_CONFIG_FILE` (the TOML file).

## Files

Copied unchanged: `delta-test.php`, `gzip-test.php`, `mail-test.php`, `smoke-test.php`, `fake-smtp.php`, `php-lib/*.php`.
Not copied: `json-shape-test.php` and `config-test.php` (ported to Rust in Tasks 3, 4 and 6).
New: `toml.php`, `write-toml.php`, `harness-test.php` (the harness itself), `admin-cli-test.php`, `run.sh`,
`Dockerfile`, `compose.yml`, `../../scripts/parity.sh`.

### `lib.php` (harness plumbing, not a change to any check)

- `ROOT` is `tests/parity`; it loads `php-lib/Bootstrap.php` and `toml.php`.
- New constants `BIN` (from `SUBMARINE_TEST_BIN`, required), `TOML_FILE`, `SERVER_LOG`.
- `writeConfig()` became `write_config_file()`; the new `writeConfig()` writes the file and restarts the server.
- New: `server_env()`, `server_start()`, `server_stop()`, `bin_run()`, `expectStartFailure()`.
- `cli()` runs `submarine-sync-server admin ...` through `bin_run()`.
- The shutdown function that puts the settings file back calls `write_config_file()`; a second one stops the server.
- `server_start()` is called at the end of the file.
- The header comment ("a server you started for testing") is left as copied.

## The four kinds of change to the suites

### 1. Startup failure instead of 500 `misconfigured`

The Rust server refuses to start on bad settings, where PHP answered every request with 500 `misconfigured`.

- `api-test.php` "open sign-up" (PHP lines 139-141): the `setConfig(['signup' => 'open'])`, the request and its check
  became one `expectStartFailure(['signup' => 'open'])` and a check for exit 1 and `SUBMARINE_SIGNUP=open needs mail`.
- `api-test.php` "bad settings stop the server..." (PHP lines 421-431): the section is now "bad settings stop the server
  from starting": three `expectStartFailure()` calls (short pepper, bad admin hash, admin path under the API), each
  checking exit 1 and the setting's name in the output, then "back to normal". The "the answer does not say which
  setting" check is gone: there is no answer.

### 2. No `mail` transport

`grep -n "'transport' => 'mail'" tests/parity/*.php` finds nothing, so no suite needed changing for this.

### 3. `admin-test.php` split

- New `admin-cli-test.php`: an invitation for `bob@stage.test` from the command line (the `list` check needs an
  account), the `$invited` helper, then PHP `admin-test.php` lines 168-180 (eight `admin invite` at once; the
  `proc_open` runs `BIN admin invite` with `server_env()`), then lines 255-327 ("the command line" through `done()`),
  with the two `hash-password` runs (279-292) done through `bin_run()` (output is stdout and stderr together), and each
  `bin/cron.php` / `bin/migrate.php` `exec` replaced by `bin_run(['cron'])` / `bin_run(['migrate'])`.
- `admin-test.php`: lines 168-180 and 255-326 removed (now in `admin-cli-test.php`), and a first comment line saying
  it is in `run.sh`'s default list since phase 2.

### 4. In-process PHP checks moved to Rust

These called `Submarine\Lib` functions in the test process, so they tested PHP, not the server. Their cases are Rust
unit tests now (phase 1 plan Tasks 3, 4, 6; Task 10 for the dummy hash). The `admin-test` `dockerGateway` case was ported in phase 2 (plan Task 2).

- `api-test.php`: the `validEmail` loop (PHP lines 219-225, with its comment; the HTTP check after it stays); the
  whole "client IP: REMOTE_ADDR unless a trusted proxy says otherwise" section (434-466: the `$ipCase` closure, its
  checks and the `isHttps` checks; nothing HTTP-level was left, so the `section()` line went too; the separate
  "client IP on the wire" section stays); the "stamp rule" section (503-517).
- `auth-test.php`: the `Auth::dummyHash()` cost check (83-84) and the `Util::rateKeyIp` loop (228-237). The cron run
  (579) is `bin_run(['cron'])`.
- `admin-test.php`: the `Util::dockerGateway()` check (PHP line 56, "the gateway rule is only for the Docker image"), now `util::tests::the_gateway_rule_is_only_for_the_docker_image`; the other gateway cases are `util::gateway_from_route`'s tests.

## Adjustments against the plan's line numbers

- `api-test.php` "bad settings" section: the plan said lines 421-432; the section ends at 431 (432 is the blank line
  before the next `// ====` divider). Lines 421-431 were replaced and the blank line kept.
- `api-test.php` client IP section: 434-466 plus the blank line after it (467) were removed, so no double blank line
  is left.
- `api-test.php` stamp rule section: 503-517 plus the blank line before it (502) were removed, so `done();` follows
  the previous section with one blank line, as before.
- `admin-test.php`: deleting 255-326 leaves the `// ====` divider line (254) directly before `done();`, as the plan's
  line range implies.

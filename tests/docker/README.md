# Docker suites

Run from the repository's folder, on a machine with Docker, curl and openssl. Both suites start
and remove their own stacks; neither touches `.env` or the project you run for real.

    SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh        # the image, compose, Caddy
    SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh   # setup.sh and the submarine-sync command

Each prints `PASS`/`FAIL` lines and ends with `ALL PASS` or `N FAILED` (the exit code is the number of
failures). `SUBMARINE_E2E_KEEP=1` keeps the stack for a look afterwards.

## e2e.sh against the PHP repo's

`e2e.sh` is PHP `tests/docker/e2e.sh` (commit `8fcd6f5`) with these changes, in the four kinds of
`tests/parity/README.md`:

- **PHP runs in a container.** The host has no PHP. `smoke-test.php` (the copy in `tests/parity/`)
  runs in `submarine-e2e-runner` (`runner.Dockerfile`: the parity runner plus Docker's command line),
  on the host's network, with Docker's socket, and with this folder and the temporary folder at the
  same paths, so `SUBMARINE_TEST_ADMIN_CMD` is the same `docker compose … exec` command as before.
  `e2e.sh` builds both images itself.
- **PHP commands become Rust ones:**
  - the admin password hash comes from `submarine-sync-server admin hash-password`, with the
    password on its standard input twice, instead of `php -r password_hash(…)`;
  - `php bin/admin.php` becomes `submarine-sync-server admin`.
- **In-process PHP checks** (kind 4):
  - "every setting reaches the app" ran PHP's `Config::load` inside the container. It now checks
    that the container's environment has the values (compose's part); the environment-to-settings
    mapping is `tests/deploy_test.rs` and the config unit tests.
  - The `Util::dockerGateway()` comparison is gone: it is the unit test
    `util::tests::the_gateway_rule_is_only_for_the_docker_image` (phase 2). The two behaviour checks
    around it stay: the host gets the sign-in page, and another container gets 403.
- **Apache's settings become the server's own:**
  - "Server header says only Apache" became "no Server header";
  - the 7 MB body is refused by the server's own cap for `/sync`, not by Apache's `LimitRequestBody`;
  - new: TRACE doesn't echo the request (Apache's `TraceEnable Off`);
  - new: the access log is in Apache's format.
- The 6 MB check signs in first (an invited account made through `admin invite`): the cap on `/sync`
  is the server's own and, as in PHP, it applies after authentication, so an unsigned 7 MB request
  gets 401 (Apache's `LimitRequestBody` used to answer 413 before the app saw it).
- The Caddy capability check strips the `CAP_` prefix that newer Docker adds to `CapAdd`/`CapDrop`.
- The read-only check touches `/usr/local/bin/x` (the program's folder) instead of `/var/www/submarine/x`.
- The image is built here as `submarine-sync-server:e2e`; nothing is pulled from ghcr.io.

The PHP-only paths in "what is served" (`/.htaccess`, `/index.php`, …) stay: the Rust server answers
404 for them, as it should.

## ops-test.sh

New; the PHP repo has no automated test of `submarine-sync`. It works on a git copy of this folder with
two release tags and a local bare repository as origin, and runs the command in `ops.Dockerfile`'s
container as you. In order:

1. `setup.sh`;
2. `set`;
3. `start`, `status` and `invite`;
4. `admin-password --generate`, then signing in to the panel with the printed password;
5. `backup`, `backups` and `restore --yes`, checking that the accounts are those of the backup;
6. `set` and `restart`;
7. `update --yes v0.0.2`, with an image name whose registry can't be reached, so the image is built
   here; this checks the version and the backup from before the update;
8. `uninstall --purge`.

`install.sh` (root, packages, firewall, DNS) is not tested here.

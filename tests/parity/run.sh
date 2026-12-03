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

suites=${*:-harness-test api-test auth-test delta-test gzip-test mail-test admin-cli-test admin-test smoke-test}
failed=""
for s in $suites; do
  echo "==== $s"
  if [ "$s" = smoke-test ]; then
    php tests/parity/write-toml.php
    SUBMARINE_CONFIG_FILE=$TOML "$SUBMARINE_TEST_BIN" serve >>/out/server.log 2>&1 &
    pid=$!
    php -r 'for ($i = 0; $i < 150 && !@fsockopen("127.0.0.1", 18120); $i++) { if (!file_exists("/proc/" . $argv[1])) break; usleep(100000); }' "$pid"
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

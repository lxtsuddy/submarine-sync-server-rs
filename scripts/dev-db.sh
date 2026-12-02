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

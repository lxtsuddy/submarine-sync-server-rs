#!/bin/sh
# Run the PHP repo's end-to-end suites against this server, in Docker.
#   scripts/parity.sh                 the default suites (nine suites, admin-test included)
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

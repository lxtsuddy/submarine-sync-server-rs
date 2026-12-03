#!/bin/sh
# End-to-end check of the Docker setup, from the repository's folder, on a
# machine with Docker, openssl and curl (the PHP test scripts run in a
# container):
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/e2e.sh
#
# It runs its own compose project ("submarine-e2e") with its own settings file
# (made in a temporary folder, random secrets, a test admin password), its own
# image tag (submarine-sync-server:e2e, built here) and its own ports
# (127.0.0.1:18080, and 18443 for Caddy with its own test CA). It never reads
# or changes .env, and it never touches the project you run for real. At the
# end it removes its containers and volumes (keep them with SUBMARINE_E2E_KEEP=1).
# tests/docker/README.md lists how it differs from the PHP repo's.
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This starts and removes a test stack (project submarine-e2e). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
secret() { openssl rand -hex "$1" 2>/dev/null || head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }

WORK=$(mktemp -d)
ENVF="$WORK/e2e.env"
ADMIN_PW="e2e admin $(secret 8)"
cat > "$ENVF" <<EOF
SUBMARINE_IMAGE=submarine-sync-server:e2e
SUBMARINE_DB_PASSWORD=$(secret 16)
MARIADB_ROOT_PASSWORD=$(secret 16)
SUBMARINE_TOKEN_PEPPER=$(secret 32)
SUBMARINE_HTTP_PORT=18080
SUBMARINE_TRUSTED_PROXIES=caddy
SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1
SUBMARINE_TOKEN_TTL_DAYS=30
SUBMARINE_QUOTA_RECORDS=12345
SUBMARINE_QUOTA_PROFILES=77
SUBMARINE_QUOTA_SHARES=7
SUBMARINE_MAIL_PER_HOUR=66
SUBMARINE_SMTP_VERIFY_PEER=false
SUBMARINE_KEYS_NEED_PASSWORD=false
EOF
chmod 600 "$ENVF"
dc="docker compose -p submarine-e2e --env-file $ENVF -f docker-compose.yml"
dch="$dc -f tests/docker/https-test.yml --profile https"
cleanup() {
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        $dch down -v --remove-orphans >/dev/null 2>&1
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT
healthy() {
    for i in $(seq 1 60); do
        [ "$(docker inspect -f '{{.State.Health.Status}}' "$($dc ps -q app)" 2>/dev/null)" = healthy ] && return 0
        sleep 3
    done
    return 1
}

# The PHP smoke test runs in a container (there is no PHP here): the parity
# runner with Docker's command line, on the host's network, with this folder
# and $WORK at the same paths, so $dc works the same inside it.
docker build -q -t submarine-parity-runner tests/parity >/dev/null || exit 1
docker build -q -t submarine-e2e-runner -f tests/docker/runner.Dockerfile tests/docker >/dev/null || exit 1
smoke() {  # $1: the server's address; $2: 1 to accept Caddy's test CA
    docker run --rm --network host -v /var/run/docker.sock:/var/run/docker.sock \
        -v "$PWD:$PWD" -v "$WORK:$WORK" -w "$PWD" \
        -e SUBMARINE_TEST_URL="$1" -e SUBMARINE_TEST_INSECURE="${2:-}" \
        -e SUBMARINE_TEST_ADMIN_CMD="$dc exec -T app submarine-sync-server admin" \
        submarine-e2e-runner php tests/parity/smoke-test.php
}

echo "---- build and start (project submarine-e2e)"
$dc build -q app || exit 1
$dc up -d || exit 1
healthy
HASH=$(printf '%s\n%s\n' "$ADMIN_PW" "$ADMIN_PW" | $dc run --rm -T --no-deps app submarine-sync-server admin hash-password \
    | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
echo "SUBMARINE_ADMIN_PASSWORD_HASH='$HASH'" >> "$ENVF"
$dc up -d
healthy
is "app healthy" "$(docker inspect -f '{{.State.Health.Status}}' "$($dc ps -q app)")" healthy

echo "---- every setting reaches the app"
ENVS=$($dc exec -T app env | tr -d '\r')
for kv in SUBMARINE_TOKEN_TTL_DAYS=30 SUBMARINE_QUOTA_RECORDS=12345 SUBMARINE_QUOTA_PROFILES=77 \
    SUBMARINE_QUOTA_SHARES=7 SUBMARINE_MAIL_PER_HOUR=66 SUBMARINE_SMTP_VERIFY_PEER=false \
    SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 SUBMARINE_KEYS_NEED_PASSWORD=false SUBMARINE_TRUSTED_PROXIES=caddy; do
  is "$kv in the app's environment" "$(printf '%s\n' "$ENVS" | grep -cx "$kv")" 1
done
is "the admin password hash in the app's environment" "$(printf '%s\n' "$ENVS" | grep -c '^SUBMARINE_ADMIN_PASSWORD_HASH=.2y.12.')" 1

echo "---- smoke test over http://127.0.0.1:18080"
smoke http://127.0.0.1:18080 || fails=$((fails + 1))

echo "---- what is served"
for p in /.htaccess /.user.ini /index.php /src/api.php /bin/admin.php /config.example.php /schema.sql /../config.php; do
  c=$(code "http://127.0.0.1:18080$p")
  case "$c" in 403|404) pass "$p not served ($c)";; *) fail "$p answered $c";; esac
done
is "an unknown path is the API's JSON 404" "$(curl -s http://127.0.0.1:18080/nothing | head -c 20)" '{"error":"no_route",'
is "no Server header" "$(curl -s -D - -o /dev/null http://127.0.0.1:18080/health | grep -ci '^server:')" 0
is "no X-Powered-By" "$(curl -s -D - -o /dev/null http://127.0.0.1:18080/health | grep -ci '^x-powered-by')" 0
is "TRACE does not echo the request" "$(curl -s -X TRACE -H 'X-E2e-Marker: e2e-trace-7f3a' http://127.0.0.1:18080/health | grep -c 'e2e-trace-7f3a')" 0
# The cap on /sync's body is the server's own and, as in PHP, it applies after sign-in (an
# unsigned request is answered 401 first), so this needs a token: an invited account.
CAPMAIL="e2e-cap-$(secret 4)@example.com"
CAPCODE=$($dc exec -T app submarine-sync-server admin invite "$CAPMAIL" | grep -oE '^ {4}[0-9a-f]{48}' | tr -d ' ' | head -1)
CAPCLAIM=$(curl -s "http://127.0.0.1:18080/auth/verify?token=$CAPCODE" | sed -n 's/.*"claim_token":"\([^"]*\)".*/\1/p')
CAPTOK=$(curl -s -H 'Content-Type: application/json' -d "{\"claim_token\":\"$CAPCLAIM\",\"password\":\"e2e password 1A\"}" http://127.0.0.1:18080/auth/set-password | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')
[ -n "$CAPTOK" ] || fail "could not sign in for the 413 check"
is "a sync body over 6 MB is refused" "$(head -c 7000000 /dev/zero | curl -s -o /dev/null -w '%{http_code}' -X POST -H "X-Auth-Token: $CAPTOK" -H 'Content-Type: application/json' --data-binary @- http://127.0.0.1:18080/sync)" 413

echo "---- the admin panel over plain http (SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 here)"
is "at http://127.0.0.1:18080/admin (this machine): the sign-in page" "$(curl -s http://127.0.0.1:18080/admin | grep -c 'Admin password')" 1
is "with another host name: refused" "$(code -H 'Host: sync.example.test' http://127.0.0.1:18080/admin)" 403
is "through a proxy (X-Forwarded-For), even to localhost: refused" "$(code -H 'X-Forwarded-For: 203.0.113.9' http://127.0.0.1:18080/admin)" 403
# (The PHP suite also compared Util::dockerGateway() with the gateway here; that is a Rust
# unit test now. The sign-in page above shows the rule works for the host.)
is "another container saying Host: localhost is not this machine" \
  "$($dc exec -T db bash -c 'exec 3<>/dev/tcp/app/8080 && printf "GET /admin HTTP/1.0\r\nHost: localhost\r\n\r\n" >&3 && head -n 1 <&3' 2>/dev/null | tr -d '\r' | cut -d' ' -f2)" 403

echo "---- the container"
for s in app db cron; do
  is "$s keeps at most 3 log files of 10 MB" "$(docker inspect -f '{{.HostConfig.LogConfig.Type}} {{index .HostConfig.LogConfig.Config "max-size"}} {{index .HostConfig.LogConfig.Config "max-file"}}' "$($dc ps -q $s)")" "json-file 10m 3"
done
is "runs as www-data" "$($dc exec -T app id -un | tr -d '\r')" www-data
is "read-only file system" "$($dc exec -T app sh -c 'touch /usr/local/bin/x 2>/dev/null && echo writable || echo read-only' | tr -d '\r')" read-only
is "the database has no published port" "$(docker inspect -f '{{json .HostConfig.PortBindings}}' "$($dc ps -q db)")" "{}"
is "the app port is on 127.0.0.1 only" "$(docker port "$($dc ps -q app)" 8080 | head -1 | cut -d: -f1)" 127.0.0.1
is "the access log leaves out query strings" "$($dc logs --no-color app 2>/dev/null | grep -c 'token=')" 0
is "the access log has the verify request" "$([ "$($dc logs --no-color app 2>/dev/null | grep -c '/auth/verify ')" -gt 0 ] && echo yes)" yes
is "the access log is in Apache's format" "$([ "$($dc logs --no-color --no-log-prefix app 2>/dev/null | grep -cE '^[0-9a-f.:]+ \[[0-9]{2}/[A-Z][a-z]{2}/[0-9]{4}:[0-9]{2}:[0-9]{2}:[0-9]{2} \+0000\] "GET /health HTTP/1\.1" 200 [0-9]+ [0-9]+us$')" -gt 0 ] && echo yes)" yes
is "cron ran" "$([ "$($dc logs --no-color cron 2>/dev/null | grep -c 'expired sign-ins')" -gt 0 ] && echo yes)" yes

echo "---- through Caddy (https profile, test CA)"
$dch up -d caddy
for i in $(seq 1 30); do
  [ "$(code -k https://localhost:18443/health)" = 200 ] && break
  sleep 2
done
is "https://localhost:18443/health" "$(code -k https://localhost:18443/health)" 200
is "Caddy runs with no capabilities but NET_BIND_SERVICE" "$(docker inspect -f '{{json .HostConfig.CapDrop}} {{json .HostConfig.CapAdd}}' "$($dch ps -q caddy)" | sed 's/"CAP_/"/g')" '["ALL"] ["NET_BIND_SERVICE"]'
smoke https://localhost:18443 1 || fails=$((fails + 1))
CADDY_IP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$($dch ps -q caddy)")
curl -sk -o /dev/null https://localhost:18443/health
ROWS=$($dc exec -T db sh -c 'mariadb -uroot -p"$MARIADB_ROOT_PASSWORD" -N -e "SELECT bucket FROM submarine.rate_limits WHERE bucket LIKE \"global:ip:%\""' | tr -d '\r')
case "$ROWS" in *"global:ip:$CADDY_IP"*) fail "rate limits count Caddy's address ($CADDY_IP), not the client's";; *) pass "rate limits count the client's address, not Caddy's ($CADDY_IP)";; esac
R='--resolve sync.example.test:18443:127.0.0.1'
is "the panel over HTTPS with a real host name" "$(curl -sk $R https://sync.example.test:18443/admin | grep -c 'Admin password')" 1
J="$WORK/cookies"
curl -sk $R -c "$J" -o /dev/null --data-urlencode "do=login" --data-urlencode "password=$ADMIN_PW" https://sync.example.test:18443/admin
is "signed in: a __Host- cookie, Secure" "$(grep -c '__Host-submarine_admin' "$J") $(awk '$6=="__Host-submarine_admin"{print $4}' "$J")" "1 TRUE"
is "the dashboard" "$(curl -sk $R -b "$J" https://sync.example.test:18443/admin | grep -c 'Invite someone')" 1
is "admin check lists the client addresses it saw" "$($dc exec -T app submarine-sync-server admin check | grep -c '^Client addresses in the last hour')" 1

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails

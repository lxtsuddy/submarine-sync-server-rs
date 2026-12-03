#!/bin/sh
# setup.sh and the submarine-sync command against a real Docker stack, from
# the repository's folder, on a machine with Docker, git and curl:
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/docker/ops-test.sh
#
# It works on a copy of this folder's tracked files in a temporary folder.
# The copy is made a git repository with two release tags (v0.0.1, v0.0.2),
# and its origin is a bare repository next to it. It has its own compose
# project (submarine-ops), image name and port (127.0.0.1:18081), so it never
# touches .env or the project you run for real. The commands run in a
# container (tests/docker/ops.Dockerfile) as you, with Docker's socket. The
# image name points at a registry nobody can reach, so "update" has to fall
# back to building the image. At the end it removes its containers, volumes,
# image name and folder (keep them with SUBMARINE_E2E_KEEP=1).
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This starts and removes a test stack (project submarine-ops). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }

IMG=localhost:1/submarine-ops:test
WORK=$(mktemp -d) || exit 1
D=$WORK/srv
cleanup() {
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        # By compose's label, not "compose down": that needs the project's
        # .env, which a failure before setup.sh (or after it, in $D) may not have.
        L=label=com.docker.compose.project=submarine-ops
        docker ps -aq --filter "$L" | xargs -r docker rm -f >/dev/null 2>&1
        docker volume ls -q --filter "$L" | xargs -r docker volume rm >/dev/null 2>&1
        docker network ls -q --filter "$L" | xargs -r docker network rm >/dev/null 2>&1
        docker rmi -f "$IMG" >/dev/null 2>&1
        rm -rf "$WORK"
    fi
}
trap cleanup EXIT

echo "---- a copy with two releases"
mkdir -p "$D"
git ls-files -z | tar --null -T - -cf - 2>/dev/null | tar -xf - -C "$D"
g() { git -C "$D" -c user.name=ops-test -c user.email=ops-test@example.invalid "$@"; }
g init -q -b master && g add -A && g commit -qm "ops-test v0.0.1" && g tag v0.0.1 || exit 1
git clone -q --bare "$D" "$WORK/origin.git" || exit 1
g remote add origin "$WORK/origin.git"
printf '\n<!-- ops-test -->\n' >> "$D/README.md"
g add -A && g commit -qm "ops-test v0.0.2" && g tag v0.0.2 && g push -q origin master v0.0.2 || exit 1
g checkout -q --detach v0.0.1

docker build -q -t submarine-ops-runner -f tests/docker/ops.Dockerfile tests/docker >/dev/null || exit 1
docker build -q -t "$IMG" . >/dev/null || exit 1
GID=$(stat -c %g /var/run/docker.sock)
ss() {  # submarine-sync (or another command) in the copy, in the container, as this user
    docker run --rm -i --network host --user "$(id -u):$GID" -e HOME=/tmp \
        -e COMPOSE_PROJECT_NAME=submarine-ops \
        -v /var/run/docker.sock:/var/run/docker.sock -v "$WORK:$WORK" -w "$D" \
        submarine-ops-runner "$@"
}

echo "---- setup.sh"
ss sh ./setup.sh >/dev/null
is "setup.sh made .env with the three secrets" "$(grep -cE '^(SUBMARINE_DB_PASSWORD|MARIADB_ROOT_PASSWORD|SUBMARINE_TOKEN_PEPPER)=[0-9a-f]{48,64}$' "$D/.env")" 3
is ".env is private" "$(stat -c %a "$D/.env")" 600
ss ./submarine-sync set "SUBMARINE_IMAGE=$IMG" SUBMARINE_HTTP_PORT=18081 "SUBMARINE_BACKUP_DIR=$WORK/backups" SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL=1 >/dev/null
is "set wrote the port" "$(grep -cx 'SUBMARINE_HTTP_PORT=18081' "$D/.env")" 1

echo "---- start, status, invite"
ss ./submarine-sync start > "$WORK/start.out" 2>&1
is "start" "$?" 0
is "status: the server answers" "$(ss ./submarine-sync status | grep -c '^Server:   answers on 127.0.0.1:18081')" 1
is "invite" "$(ss ./submarine-sync invite a@example.test | grep -c '^Invitation for a@example.test.')" 1

echo "---- admin-password"
OUT=$(ss ./submarine-sync admin-password --generate 2>&1)
is "admin-password --generate" "$?" 0
PW=$(printf '%s\n' "$OUT" | sed -n 's/^ *Password: //p')
PANEL=$(printf '%s\n' "$OUT" | sed -n 's#^ *Address: *http://127\.0\.0\.1:18081##p')
is "the hash in .env is bcrypt with cost 12" "$(grep -c "^SUBMARINE_ADMIN_PASSWORD_HASH='.2y.12." "$D/.env")" 1
is "the panel moved off /admin" "$(printf '%s' "$PANEL" | grep -cE '^/admin-[0-9a-f]{12}$')" 1
is "the panel signs in with that password" "$(curl -s -o /dev/null -D - --data-urlencode do=login --data-urlencode "password=$PW" "http://127.0.0.1:18081$PANEL" | tr -d '\r' | grep -ci '^set-cookie: submarine_admin=')" 1

echo "---- backup and restore"
ss ./submarine-sync backup >/dev/null
is "backup" "$?" 0
B=$(ls -1t "$WORK/backups"/submarine-sync-*.tar.gz 2>/dev/null | sed -n 1p)
is "backups lists it" "$(ss ./submarine-sync backups | grep -c "$B")" 1
is "the backup holds db.sql, env and info" "$(tar -tzf "$B" | sort | tr '\n' ' ')" "db.sql env info "
ss ./submarine-sync invite b@example.test >/dev/null
ss ./submarine-sync restore --yes "$B" >/dev/null 2>&1
is "restore" "$?" 0
L=$(ss ./submarine-sync list)
is "after the restore: the account from before the backup" "$(printf '%s\n' "$L" | grep -c 'a@example.test')" 1
is "after the restore: none from after it" "$(printf '%s\n' "$L" | grep -c 'b@example.test')" 0

echo "---- set and restart"
ss ./submarine-sync set SUBMARINE_QUOTA_MB=7 >/dev/null
ss ./submarine-sync restart >/dev/null 2>&1
is "restart" "$?" 0
is "the app has the new setting" "$(docker compose -p submarine-ops --project-directory "$D" exec -T app env | tr -d '\r' | grep -cx SUBMARINE_QUOTA_MB=7)" 1

echo "---- update: the image can't be downloaded, so it is built here"
docker rmi -f "$IMG" >/dev/null
OUT=$(ss ./submarine-sync update --yes v0.0.2 2>&1)
is "update to v0.0.2" "$?" 0
is "it said it builds here" "$(printf '%s\n' "$OUT" | grep -c "building it here instead")" 1
is "version" "$(ss ./submarine-sync version)" v0.0.2
is "a backup from before the update" "$(ls "$WORK/backups" | grep -c 'before-update')" 1
is "the server answers after the update" "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18081/health)" 200

echo "---- uninstall --purge"
ss ./submarine-sync uninstall --purge --yes --no-backup >/dev/null 2>&1
is "uninstall --purge" "$?" 0
is "no containers left" "$(docker ps -aq --filter label=com.docker.compose.project=submarine-ops | wc -l | tr -d ' ')" 0
is "no volumes left" "$(docker volume ls -q --filter label=com.docker.compose.project=submarine-ops | wc -l | tr -d ' ')" 0
is "the folder is gone" "$([ -e "$D" ] && echo there || echo gone)" gone

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails

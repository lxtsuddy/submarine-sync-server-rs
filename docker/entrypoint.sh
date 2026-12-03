#!/bin/sh
# Submarine sync server — container start. The web server first makes or
# updates the database tables (waiting for the database to come up); any
# other command (the cron loop, submarine-sync-server admin) runs as it is.
set -e
if [ "$1" = "submarine-sync-server" ] && [ "$2" = "serve" ]; then
    # IPv6 and IPv4 both, as Apache's "Listen 8080" in the PHP image, where
    # the container has IPv6 at all (SUBMARINE_IPV6=true gives it an address).
    if [ -z "${SUBMARINE_LISTEN:-}" ] && [ -e /proc/net/if_inet6 ]; then
        export SUBMARINE_LISTEN='[::]:8080'
    fi
    submarine-sync-server migrate --wait=90
fi
exec "$@"

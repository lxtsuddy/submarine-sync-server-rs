#!/bin/sh
# End-to-end check of deploy/kubernetes on a throwaway kind cluster, from the
# repository's folder, on a machine with Docker, curl and openssl:
#
#   SUBMARINE_TEST_DISPOSABLE=1 sh tests/kubernetes/e2e.sh
#
# It downloads kind and kubectl (the versions below, checked against their
# SHA-256) into target/k8s-tools, builds the image as submarine-sync-server:e2e,
# makes the cluster submarine-k8s-e2e, applies tests/kubernetes/overlay
# (overlays/with-mariadb, the image built here, the panel's local http on)
# with a Secret of random values, and runs the checks. At the end it deletes
# the cluster (keep it with SUBMARINE_E2E_KEEP=1).
set -u
if [ "${SUBMARINE_TEST_DISPOSABLE:-}" != "1" ]; then
    echo "This makes and deletes a kind cluster (submarine-k8s-e2e). Set SUBMARINE_TEST_DISPOSABLE=1 to go on." >&2
    exit 2
fi
cd "$(dirname "$0")/../.."
KIND_VERSION=v0.33.0
KIND_SHA256_AMD64=aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d
KIND_SHA256_ARM64=20022bee6cfcd5086cb7234d218e3454e6090022f2a8f55d1fa7fcf42c3867a2
KUBECTL_VERSION=v1.37.3
KUBECTL_SHA256_AMD64=9a1b55af2795b25dd288dbef62387db9b5530087ab918d28c6ad067f2e3cb07c
KUBECTL_SHA256_ARM64=da160b41491cc5c5e575d78bb665810fb900f70fad666d834094b24ec56d304f

fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1: $2"; else fail "$1: got '$2', expected '$3'"; fi; }
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
secret() { openssl rand -hex "$1" 2>/dev/null || head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }

T=$PWD/target/k8s-tools
mkdir -p "$T"
case "$(uname -m)" in
    x86_64|amd64) a=amd64; kind_sha=$KIND_SHA256_AMD64; kubectl_sha=$KUBECTL_SHA256_AMD64 ;;
    aarch64|arm64) a=arm64; kind_sha=$KIND_SHA256_ARM64; kubectl_sha=$KUBECTL_SHA256_ARM64 ;;
    *) echo "No kind for $(uname -m)" >&2; exit 2 ;;
esac
fetch() {  # $1: name, $2: URL, $3: SHA-256
    if [ ! -x "$T/$1" ] || [ "$(sha256sum "$T/$1" | cut -d' ' -f1)" != "$3" ]; then
        curl -fsSLo "$T/$1.part" "$2" || exit 1
        [ "$(sha256sum "$T/$1.part" | cut -d' ' -f1)" = "$3" ] || { echo "$1: the SHA-256 doesn't match" >&2; exit 1; }
        chmod 755 "$T/$1.part" && mv "$T/$1.part" "$T/$1"
    fi
}
fetch kind "https://github.com/kubernetes-sigs/kind/releases/download/$KIND_VERSION/kind-linux-$a" "$kind_sha"
fetch kubectl "https://dl.k8s.io/release/$KUBECTL_VERSION/bin/linux/$a/kubectl" "$kubectl_sha"

CLUSTER=submarine-k8s-e2e
KCFG=$T/kubeconfig
k() { "$T/kubectl" --kubeconfig "$KCFG" -n submarine-sync "$@"; }
WORK=$(mktemp -d)
PF=
cleanup() {
    [ -n "$PF" ] && kill "$PF" 2>/dev/null
    if [ "${SUBMARINE_E2E_KEEP:-}" != "1" ]; then
        "$T/kind" delete cluster --name "$CLUSTER" >/dev/null 2>&1
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

echo "---- image and cluster"
docker build -q -t submarine-sync-server:e2e . >/dev/null || exit 1
docker build -q -t submarine-parity-runner tests/parity >/dev/null || exit 1
"$T/kind" create cluster --name "$CLUSTER" --kubeconfig "$KCFG" --wait 180s || exit 1
"$T/kind" load docker-image submarine-sync-server:e2e --name "$CLUSTER" || exit 1

echo "---- apply"
ADMIN_PW="k8s admin $(secret 8)"
HASH=$(printf '%s\n%s\n' "$ADMIN_PW" "$ADMIN_PW" | docker run --rm -i submarine-sync-server:e2e submarine-sync-server admin hash-password \
    | sed -n "s/^SUBMARINE_ADMIN_PASSWORD_HASH='\(.*\)'\$/\1/p")
k create namespace submarine-sync >/dev/null || exit 1
k create secret generic submarine-sync-secrets \
    --from-literal=SUBMARINE_DB_PASSWORD="$(secret 16)" \
    --from-literal=MARIADB_ROOT_PASSWORD="$(secret 16)" \
    --from-literal=SUBMARINE_TOKEN_PEPPER="$(secret 32)" \
    --from-literal=SUBMARINE_SMTP_PASSWORD= \
    --from-literal=SUBMARINE_ADMIN_PASSWORD_HASH="$HASH" >/dev/null || exit 1
k apply -k tests/kubernetes/overlay >/dev/null || exit 1
k rollout status statefulset/mariadb --timeout=300s >/dev/null
k rollout status deployment/submarine-sync-server --timeout=300s >/dev/null
is "the server is ready" "$?" 0
is "migrate (the init container) succeeded" \
  "$(k get pod -l app.kubernetes.io/name=submarine-sync-server -o jsonpath='{.items[0].status.initContainerStatuses[0].state.terminated.exitCode}')" 0

echo "---- through kubectl port-forward"
"$T/kubectl" --kubeconfig "$KCFG" -n submarine-sync port-forward svc/submarine-sync-server 18082:8080 > "$WORK/pf.log" 2>&1 &
PF=$!
for i in $(seq 1 30); do [ "$(code http://127.0.0.1:18082/health)" = 200 ] && break; sleep 1; done
is "/health" "$(code http://127.0.0.1:18082/health)" 200
docker run --rm --network host -v "$PWD:$PWD:ro" -v "$T:/k8s:ro" -w "$PWD" \
    -e SUBMARINE_TEST_URL=http://127.0.0.1:18082 \
    -e SUBMARINE_TEST_ADMIN_CMD="/k8s/kubectl --kubeconfig /k8s/kubeconfig -n submarine-sync exec -i deploy/submarine-sync-server -c app -- submarine-sync-server admin" \
    submarine-parity-runner php tests/parity/smoke-test.php || fails=$((fails + 1))

echo "---- the clean-up job"
k create job --from=cronjob/submarine-sync-server-cron cron-e2e >/dev/null
k wait --for=condition=complete job/cron-e2e --timeout=180s >/dev/null
is "it completed" "$?" 0
is "it cleaned up" "$(k logs job/cron-e2e | grep -c 'expired sign-ins')" 1

echo "---- the container"
is "runs as uid 33" "$(k exec deploy/submarine-sync-server -c app -- id -u | tr -d '\r')" 33
is "read-only file system" "$(k exec deploy/submarine-sync-server -c app -- sh -c 'touch /usr/local/bin/x 2>/dev/null && echo writable || echo read-only' | tr -d '\r')" read-only
is "SUBMARINE_IN_DOCKER is empty (no Docker gateway rule)" "$(k exec deploy/submarine-sync-server -c app -- printenv SUBMARINE_IN_DOCKER | tr -d '\r')" ""

echo "---- the admin panel"
is "through port-forward (127.0.0.1 in the pod): the sign-in page" "$(curl -s http://127.0.0.1:18082/admin | grep -c 'Admin password')" 1
# The pod runs to its end and its log is read once: "kubectl run -i" can print
# the output twice (once attached, once from the log).
k run curl-e2e --quiet --restart=Never --image=submarine-sync-server:e2e --command -- \
    curl -s -o /dev/null -w '%{http_code}' -H 'Host: localhost' http://submarine-sync-server:8080/admin >/dev/null
k wait --for=jsonpath='{.status.phase}'=Succeeded pod/curl-e2e --timeout=120s >/dev/null
is "another pod saying Host: localhost is not this machine" "$(k logs pod/curl-e2e | tr -d '\r')" 403
k delete pod curl-e2e --wait=false >/dev/null 2>&1

echo
[ $fails -eq 0 ] && echo "ALL PASS" || echo "$fails FAILED"
exit $fails

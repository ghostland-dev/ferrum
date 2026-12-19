#!/usr/bin/env bash
# End-to-end test of automatic certificates against Pebble, the ACME test server
# from Let's Encrypt, with its DNS server resolving ferrum.test to 127.0.0.1.
#
#   cargo build --release && ./scripts/acme-test.sh
#
# Needs docker (host networking, so Linux), curl and openssl. Uses ports 5001, 8053, 14000, 15000.
set -u
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/ferrum}
BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
TMP=$(mktemp -d)
PASS=0; FAIL=0; PIDS=(); CONTAINERS=()
ok()  { echo "  ✓ $1"; PASS=$((PASS+1)); }
bad() { echo "  ✗ $1"; FAIL=$((FAIL+1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
  for c in "${CONTAINERS[@]}"; do docker rm -f "$c" >/dev/null 2>&1; done
  wait 2>/dev/null; rm -rf "$TMP"
}
trap cleanup EXIT

DOMAIN=ferrum.test
KEY=acme-test-key-000001
PEBBLE=ghcr.io/letsencrypt/pebble:latest
DNS=ghcr.io/letsencrypt/pebble-challtestsrv:latest

CONTAINERS+=(ferrum-acme-dns ferrum-acme-pebble)
docker run -d --rm --name ferrum-acme-dns --network host $DNS \
  -defaultIPv4 127.0.0.1 -defaultIPv6 "" -http01 "" -https01 "" -tlsalpn01 "" -doh "" >/dev/null
docker run -d --rm --name ferrum-acme-pebble --network host -w / \
  -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 $PEBBLE \
  -config /test/config/pebble-config.json -dnsserver 127.0.0.1:8053 >/dev/null
docker cp ferrum-acme-pebble:/test/certs/pebble.minica.pem "$TMP/pebble-api-ca.pem"
for _ in $(seq 50); do curl -s --cacert "$TMP/pebble-api-ca.pem" https://localhost:14000/dir >/dev/null && break; sleep 0.2; done

start() {
  env -i PATH="$PATH" BIND=127.0.0.1:5001 API_KEYS=$KEY ALLOW_ANONYMOUS=false \
    ACME_DOMAINS=$DOMAIN ACME_CONTACT=ops@example.com ACME_CACHE_DIR="$TMP/acme" \
    ACME_DIRECTORY=https://localhost:14000/dir ACME_CA_FILE="$TMP/pebble-api-ca.pem" \
    "$BIN" >> "$TMP/ferrum.log" 2>&1 & F=$!; PIDS+=($F)
}
wait_log() { for _ in $(seq 150); do grep -q "$1" "$TMP/ferrum.log" && return 0; sleep 0.2; done; return 1; }

echo "Automatic certificates (ACME, TLS-ALPN-01)"
check "--check-config accepts the ACME settings" 'env -i PATH="$PATH" BIND=0.0.0.0:443 API_KEYS=$KEY ACME_DOMAINS=$DOMAIN ACME_CONTACT=ops@example.com ACME_CA_FILE="$TMP/pebble-api-ca.pem" "$BIN" --check-config | grep -q "certificates      automatic for ferrum.test"'
start
check "certificate issued by the ACME server" 'wait_log "certificate issued for $DOMAIN"' || { cat "$TMP/ferrum.log"; }
curl -s --cacert "$TMP/pebble-api-ca.pem" https://localhost:15000/roots/0 > "$TMP/root.pem"
check "HTTPS answers with a certificate that chains to the ACME root" '[ "$(curl -s -o /dev/null -w "%{http_code}" --cacert "$TMP/root.pem" --resolve $DOMAIN:5001:127.0.0.1 https://$DOMAIN:5001/healthz)" = 200 ]'
check "certificate is for the domain" 'echo | openssl s_client -connect 127.0.0.1:5001 -servername $DOMAIN 2>/dev/null | openssl x509 -noout -ext subjectAltName | grep -q "DNS:$DOMAIN"'
check "HTTP/2 negotiated" '[ "$(curl -s --http2 -o /dev/null -w "%{http_version}" --cacert "$TMP/root.pem" --resolve $DOMAIN:5001:127.0.0.1 https://$DOMAIN:5001/healthz)" = 2 ]'
check "--healthcheck works with automatic certificates" 'BIND=127.0.0.1:5001 ACME_DOMAINS=$DOMAIN "$BIN" --healthcheck'
check "account and certificate stored in the cache" '[ -n "$(ls -A "$TMP/acme" 2>/dev/null)" ]'
kill $F; wait $F 2>/dev/null
start
check "after a restart, the certificate comes from the cache" 'wait_log "certificate for $DOMAIN loaded from the cache"'
check "and is served right away" '[ "$(curl -s -o /dev/null -w "%{http_code}" --cacert "$TMP/root.pem" --resolve $DOMAIN:5001:127.0.0.1 https://$DOMAIN:5001/healthz)" = 200 ]'

echo; echo "Result: $PASS passed, $FAIL failed"
[ $FAIL -eq 0 ]

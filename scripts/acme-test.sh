#!/usr/bin/env bash
# End-to-end test of automatic certificates against Pebble, the ACME test server
# from Let's Encrypt, with its DNS server resolving every name to 127.0.0.1.
#
#   cargo build --release && ./scripts/acme-test.sh
#
# Covers TLS-ALPN-01, DNS-01 with a hook and a wildcard, DNS-01 through the Cloudflare
# API (a fake one), and two instances sharing one certificate through Redis (when
# redis-server is installed).
#
# Needs docker (host networking, so Linux), curl, openssl and python3.
# Uses ports 5001, 8053, 8055, 14000, 15000, 18441-18446, 19350 and 16390.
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

kill $F; wait $F 2>/dev/null

# Certificate presented on a port for a name, as a SHA-256 fingerprint.
fingerprint() { echo | openssl s_client -connect 127.0.0.1:$1 -servername $2 2>/dev/null | openssl x509 -noout -fingerprint -sha256 2>/dev/null; }
sans() { echo | openssl s_client -connect 127.0.0.1:$1 -servername $2 2>/dev/null | openssl x509 -noout -ext subjectAltName 2>/dev/null; }
https_ok() { [ "$(curl -s -o /dev/null -w "%{http_code}" --cacert "$TMP/root.pem" --resolve $2:$1:127.0.0.1 https://$2:$1/healthz)" = 200 ]; }

# A hook that publishes TXT records through the management API of pebble-challtestsrv.
cat > "$TMP/hook.sh" <<'EOF'
#!/bin/sh
echo "$1 $2" >> "$HOOK_LOG"
case "$1" in
  set)   curl -sf -X POST -d "{\"host\":\"$2.\",\"value\":\"$3\"}" http://127.0.0.1:8055/set-txt ;;
  unset) curl -sf -X POST -d "{\"host\":\"$2.\"}" http://127.0.0.1:8055/clear-txt ;;
esac
EOF
chmod +x "$TMP/hook.sh"

dns01() { # port, log, extra env...
  local port=$1 log=$2; shift 2
  env -i PATH="$PATH" BIND=127.0.0.1:$port API_KEYS=$KEY ACME_CHALLENGE=dns-01 ACME_DNS_WAIT_SECS=0 \
    ACME_CONTACT=ops@example.com ACME_DIRECTORY=https://localhost:14000/dir ACME_CA_FILE="$TMP/pebble-api-ca.pem" \
    "$@" "$BIN" >> "$log" 2>&1 & PIDS+=($!)
}
wait_in() { for _ in $(seq 200); do grep -q "$2" "$1" && return 0; sleep 0.2; done; return 1; }

echo
echo "DNS-01 with ACME_DNS_HOOK, wildcard certificate"
check "--check-config refuses a wildcard without dns-01" '! env -i PATH="$PATH" API_KEYS=$KEY ACME_DOMAINS="*.wild.test" "$BIN" --check-config >/dev/null 2>&1'
dns01 18441 "$TMP/hook.log" ACME_DOMAINS="*.wild.test,wild.test" ACME_DNS_PROVIDER=exec ACME_DNS_HOOK="$TMP/hook.sh" \
  HOOK_LOG="$TMP/hook-calls" ACME_CACHE_DIR="$TMP/acme-hook"
check "wildcard certificate issued through DNS-01" 'wait_in "$TMP/hook.log" "certificate issued for \*.wild.test, wild.test"' || cat "$TMP/hook.log"
check "certificate covers *.wild.test and wild.test" 'sans 18441 api.wild.test | grep -q "DNS:\*.wild.test" && sans 18441 api.wild.test | grep -q "DNS:wild.test"'
check "any subdomain is served over HTTPS" 'https_ok 18441 api.wild.test && https_ok 18441 other.wild.test'
check "one TXT record per name, removed afterwards" '[ "$(grep -c "^set _acme-challenge.wild.test" "$TMP/hook-calls")" = 2 ] && [ "$(grep -c "^unset" "$TMP/hook-calls")" = 2 ]'
check "--healthcheck works with a wildcard" 'BIND=127.0.0.1:18441 ACME_DOMAINS="*.wild.test" ACME_CHALLENGE=dns-01 ACME_DNS_PROVIDER=exec ACME_DNS_HOOK="$TMP/hook.sh" "$BIN" --healthcheck'
check "certificate and account stored with private permissions" '[ "$(stat -c %a "$TMP"/acme-hook/dns01-cert-*.pem)" = 600 ]'

echo
echo "DNS-01 through the Cloudflare API"
python3 scripts/fake_cloudflare.py 19350 cf.test cf-token-123 "$TMP/cf-calls" & PIDS+=($!)
sleep 0.5
dns01 18442 "$TMP/cf.log" ACME_DOMAINS=api.cf.test ACME_DNS_PROVIDER=cloudflare CLOUDFLARE_API_TOKEN=cf-token-123 \
  CLOUDFLARE_API_URL=http://127.0.0.1:19350/client/v4 ACME_CACHE_DIR="$TMP/acme-cf"
check "certificate issued through the Cloudflare API" 'wait_in "$TMP/cf.log" "certificate issued for api.cf.test"' || cat "$TMP/cf.log"
check "zone found by walking up the name" 'grep -q "zone? api.cf.test" "$TMP/cf-calls" && grep -q "zone? cf.test" "$TMP/cf-calls"'
check "record created, then deleted" 'grep -q "^set _acme-challenge.api.cf.test" "$TMP/cf-calls" && grep -q "^unset _acme-challenge.api.cf.test" "$TMP/cf-calls"'
check "served over HTTPS" 'https_ok 18442 api.cf.test'
dns01 18443 "$TMP/cf-bad.log" ACME_DOMAINS=bad.cf.test ACME_DNS_PROVIDER=cloudflare CLOUDFLARE_API_TOKEN=wrong \
  CLOUDFLARE_API_URL=http://127.0.0.1:19350/client/v4 ACME_CACHE_DIR="$TMP/acme-cf-bad"
check "a wrong token is reported, not retried in a loop" 'wait_in "$TMP/cf-bad.log" "Invalid access token" && wait_in "$TMP/cf-bad.log" "next attempt in 60s"'

if command -v redis-server >/dev/null; then
  echo
  echo "Cluster: two instances, one certificate, shared through Redis"
  redis-server --port 16390 --save "" --appendonly no >/dev/null & PIDS+=($!)
  sleep 0.5
  for port in 18444 18445; do
    dns01 $port "$TMP/cluster-$port.log" ACME_DOMAINS=cluster.test ACME_DNS_PROVIDER=exec ACME_DNS_HOOK="$TMP/hook.sh" \
      HOOK_LOG="$TMP/cluster-calls" ACME_STORE=redis REDIS_URL=redis://127.0.0.1:16390
  done
  check "one instance issues the certificate" 'wait_in "$TMP/cluster-18444.log" "certificate issued\|loaded from Redis" && wait_in "$TMP/cluster-18445.log" "certificate issued\|loaded from Redis"'
  check "only one order for the whole cluster" '[ "$(cat "$TMP"/cluster-1844[45].log | grep -c "certificate issued for cluster.test")" = 1 ] && [ "$(grep -c "^set" "$TMP/cluster-calls")" = 1 ]'
  check "both instances serve the same certificate" '[ -n "$(fingerprint 18444 cluster.test)" ] && [ "$(fingerprint 18444 cluster.test)" = "$(fingerprint 18445 cluster.test)" ]'
  dns01 18446 "$TMP/cluster-18446.log" ACME_DOMAINS=cluster.test ACME_DNS_PROVIDER=exec ACME_DNS_HOOK="$TMP/hook.sh" \
    HOOK_LOG="$TMP/cluster-calls" ACME_STORE=redis REDIS_URL=redis://127.0.0.1:16390
  check "a new instance loads it from Redis without a new order" 'wait_in "$TMP/cluster-18446.log" "loaded from Redis" && [ "$(grep -c "^set" "$TMP/cluster-calls")" = 1 ] && [ "$(fingerprint 18446 cluster.test)" = "$(fingerprint 18444 cluster.test)" ]'
  check "no lock left behind" '[ -z "$(redis-cli -p 16390 --scan --pattern "ferrum:acme:lock:*")" ]'
fi

echo; echo "Result: $PASS passed, $FAIL failed"
[ $FAIL -eq 0 ]

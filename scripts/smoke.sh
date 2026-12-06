#!/usr/bin/env bash
# End-to-end test: auth, streaming, load balancing, failover,
# metrics, rate limiting, security headers, healthcheck.
# Usage : cargo build --release && ./scripts/smoke.sh
set -u
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/ferrum}
URL=http://127.0.0.1:18080
PASS=0; FAIL=0
ok()  { echo "  ✓ $1"; PASS=$((PASS+1)); }
bad() { echo "  ✗ $1"; FAIL=$((FAIL+1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }

python3 scripts/fake_backend.py 19101 A & A=$!
python3 scripts/fake_backend.py 19102 B & B=$!
API_KEYS=k1,k2 UPSTREAM_URLS=http://127.0.0.1:19101,http://127.0.0.1:19102 \
  BIND=127.0.0.1:18080 RATE_LIMIT_RPS=20 RUST_LOG=error "$BIN" & F=$!
trap 'kill $A $B $F 2>/dev/null' EXIT
sleep 1

code() { curl -s -o /dev/null -w "%{http_code}" --max-time 5 "$@"; }
post() { curl -s --max-time 5 -H "Authorization: Bearer $1" -X POST "$URL/v1/chat" -d '{}'; }

echo "Basics"
check "GET /healthz = 200" '[ "$(code $URL/healthz)" = 200 ]'
check "GET /readyz = 200" '[ "$(code $URL/readyz)" = 200 ]'
check "home page + logo" '[ "$(code $URL/)" = 200 ] && [ "$(code $URL/_ferrum/logo.svg)" = 200 ]'
check "dashboard = 200" '[ "$(code $URL/_ferrum)" = 200 ]'
check "security headers" 'curl -sI $URL/ | grep -qi "x-frame-options: DENY"'
check "x-request-id present" 'curl -sI $URL/ | grep -qi "x-request-id"'
check "--healthcheck" 'BIND=127.0.0.1:18080 "$BIN" --healthcheck'

echo "Authentication"
check "no key → 401" '[ "$(code -X POST $URL/v1/chat -d {})" = 401 ]'
check "wrong key → 401" '[ "$(code -H "Authorization: Bearer nope" -X POST $URL/v1/chat -d {})" = 401 ]'
check "key k2 → 200" '[ "$(code -H "Authorization: Bearer k2" -X POST $URL/v1/chat -d {})" = 200 ]'
check "/metrics protected" '[ "$(code $URL/metrics)" = 401 ]'

echo "Load balancing"
OUT=""; for i in 1 2 3 4 5 6; do OUT="$OUT$(post k1)"; done
check "round-robin: A and B both served" 'echo "$OUT" | grep -q "data: A" && echo "$OUT" | grep -q "data: B"'

echo "Streaming"
STAMPS=$(curl -sN --max-time 5 -H "Authorization: Bearer k1" -X POST $URL/v1/chat -d '{}' | while read -r l; do [ -n "$l" ] && date +%s%N; done)
FIRST=$(echo "$STAMPS" | head -1); LAST=$(echo "$STAMPS" | tail -1)
check "tokens arrive incrementally (spread > 50 ms)" '[ $(( (LAST-FIRST)/1000000 )) -gt 50 ]'

echo "Failover (backend A stopped)"
kill $A; sleep 0.3
FAILS=0; BOTH=""
for i in 1 2 3 4 5 6; do
  R=$(post k1); BOTH="$BOTH$R"
  echo "$R" | grep -q "data: B" || FAILS=$((FAILS+1))
done
check "6/6 requests served by B while A is down" '[ $FAILS -eq 0 ]'
STATS=$(curl -s -H "Authorization: Bearer k1" $URL/_ferrum/stats)
check "stats: failovers > 0" 'echo "$STATS" | grep -Eq "\"failovers\":[1-9]"'
check "stats: A marked unavailable" 'echo "$STATS" | grep -q "\"up\":false"'
check "/metrics Prometheus" 'curl -s -H "Authorization: Bearer k1" $URL/metrics | grep -q "^ferrum_failovers_total [1-9]"'

echo "Rate limiting"
sleep 1.2
RES=$(for i in $(seq 60); do code -H "Authorization: Bearer k1" $URL/v1/x; echo; done | sort | uniq -c)
check "burst of 60 requests → some 429s" 'echo "$RES" | grep -q 429'

echo; echo "Result: $PASS passed, $FAIL failed"
[ $FAIL -eq 0 ]

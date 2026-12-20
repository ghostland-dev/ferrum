#!/usr/bin/env bash
# End-to-end tests against the release binary and real processes.
#
#   cargo build --release && ./scripts/smoke.sh
#
# Needs bash, curl, python3 and openssl. The Redis section runs when redis-server is installed
# (set REQUIRE_REDIS=1 to make it mandatory, as CI does).
set -u
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/ferrum}
BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
TMP=$(mktemp -d)
PASS=0; FAIL=0; PIDS=()
ok()  { echo "  ✓ $1"; PASS=$((PASS+1)); }
bad() { echo "  ✗ $1"; FAIL=$((FAIL+1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; wait 2>/dev/null; rm -rf "$TMP"; }
trap cleanup EXIT

code() { curl -s -o /dev/null -w "%{http_code}" --max-time 5 "$@"; }
wait_up() { for _ in $(seq 50); do curl -sk -o /dev/null "$1/healthz" && return 0; sleep 0.1; done; return 1; }

USER_KEY=smoke-user-key-0001
ADMIN_KEY=smoke-admin-key-0001
ALICE_KEY=smoke-alice-key-0001
BOB_KEY=smoke-bob-key-000001
CAROL_KEY=smoke-carol-key-0001
BOB_HASH=$("$BIN" hash-key "$BOB_KEY")

python3 scripts/fake_backend.py 19101 A & A=$!; PIDS+=($A)
python3 scripts/fake_backend.py 19102 B & PIDS+=($!)

cat > "$TMP/keys" <<EOF
# name   key                options
alice    $ALICE_KEY         rpm=3
bob      $BOB_HASH
EOF

URL=http://127.0.0.1:18080
env -i PATH="$PATH" BIND=127.0.0.1:18080 \
  API_KEYS=$USER_KEY ADMIN_KEYS=$ADMIN_KEY API_KEYS_FILE="$TMP/keys" RELOAD_INTERVAL_SECS=1 \
  UPSTREAM_URLS=http://127.0.0.1:19101,http://127.0.0.1:19102 HEALTH_CHECK_INTERVAL_SECS=1 \
  RATE_LIMIT_RPS=40 CACHE_TTL_SECS=60 CORS_ALLOWED_ORIGINS=https://app.example.com \
  LOG_FORMAT=json DRAIN_SECS=2 "$BIN" > "$TMP/main.log" 2>&1 & F=$!; PIDS+=($F)
wait_up $URL || { echo "Ferrum did not start:"; cat "$TMP/main.log"; exit 1; }

post() { curl -s --max-time 5 -H "Authorization: Bearer $1" -X POST "$URL/v1/chat" -d '{}'; }

echo "Command line"
check "--version" '"$BIN" --version | grep -q "^ferrum "'
check "hash-key prints sha256:<64 hex>" '[[ "$BOB_HASH" =~ ^sha256:[0-9a-f]{64}$ ]]'
check "hash-key refuses short keys" '! "$BIN" hash-key short 2>/dev/null'
check "--check-config accepts a valid setup" 'env -i PATH="$PATH" API_KEYS=$USER_KEY "$BIN" --check-config | grep -q "configuration OK"'
check "--check-config reports every error" '[ "$(env -i PATH="$PATH" BIND=x RATE_LIMIT_RPS=y UPSTREAM_URLS=ftp://z "$BIN" --check-config 2>&1 | grep -c "^error:")" -ge 3 ]'
check "--check-config rejects one key used twice" 'env -i PATH="$PATH" API_KEYS=$USER_KEY ADMIN_KEYS=$USER_KEY "$BIN" --check-config 2>&1 | grep -q "configured twice"'
check "--healthcheck" 'BIND=127.0.0.1:18080 "$BIN" --healthcheck'

echo "Basics"
check "GET /healthz = 200" '[ "$(code $URL/healthz)" = 200 ]'
check "GET /readyz = 200 once a backend is healthy" 'for _ in $(seq 30); do [ "$(code $URL/readyz)" = 200 ] && break; sleep 0.1; done; [ "$(code $URL/readyz)" = 200 ]'
check "home page and logo" '[ "$(code $URL/)" = 200 ] && [ "$(code $URL/_ferrum/logo.svg)" = 200 ]'
check "dashboard = 200" '[ "$(code $URL/_ferrum)" = 200 ]'
check "security headers" 'curl -sI $URL/ | grep -qi "x-frame-options: DENY" && curl -sI $URL/ | grep -qi "content-security-policy"'
check "x-request-id on every response" 'curl -sI $URL/ | grep -qi "x-request-id"'

echo "Authentication and roles"
check "no key → 401" '[ "$(code -X POST $URL/v1/chat -d {})" = 401 ]'
check "wrong key → 401" '[ "$(code -H "Authorization: Bearer nope-nope-nope-nope" -X POST $URL/v1/chat -d {})" = 401 ]'
check "environment key → 200" '[ "$(code -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
check "x-api-key header → 200" '[ "$(code -H "x-api-key: $USER_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
check "hashed key from file → 200" '[ "$(code -H "Authorization: Bearer $BOB_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
check "admin key on /v1 → 403" '[ "$(code -H "Authorization: Bearer $ADMIN_KEY" -X POST $URL/v1/chat -d {})" = 403 ]'
check "user key on /metrics → 403" '[ "$(code -H "Authorization: Bearer $USER_KEY" $URL/metrics)" = 403 ]'
check "admin key on /metrics → 200" '[ "$(code -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics)" = 200 ]'

echo "Load balancing and streaming"
OUT=""; for i in 1 2 3 4 5 6; do OUT="$OUT$(post $USER_KEY)"; done
check "round-robin: A and B both served" 'echo "$OUT" | grep -q "data: A" && echo "$OUT" | grep -q "data: B"'
STAMPS=$(curl -sN --max-time 5 -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/chat -d '{}' | while read -r l; do [ -n "$l" ] && date +%s%N; done)
FIRST=$(echo "$STAMPS" | head -1); LAST=$(echo "$STAMPS" | tail -1)
check "tokens arrive incrementally (spread > 50 ms)" '[ $(( (LAST-FIRST)/1000000 )) -gt 50 ]'
ECHO=$(curl -s -D "$TMP/h" -H "Authorization: Bearer $USER_KEY" $URL/v1/echo)
RID=$(grep -i "^x-request-id:" "$TMP/h" | cut -d" " -f2 | tr -d "\r")
check "request id forwarded to the backend" '[ -n "$RID" ] && echo "$ECHO" | grep -q "\"request_id\": \"$RID\""'

echo "Response cache"
H1=$(curl -s -D - -o "$TMP/c1" -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/json -d '{"q":1}' | grep -i x-ferrum-cache | tr -d "\r")
H2=$(curl -s -D - -o "$TMP/c2" -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/json -d '{"q":1}' | grep -i x-ferrum-cache | tr -d "\r")
check "first request is a miss, second a hit" '[[ "$H1" == *miss* && "$H2" == *hit* ]]'
check "hit returns the same body" 'cmp -s "$TMP/c1" "$TMP/c2"'
H3=$(curl -s -D - -o /dev/null -H "Authorization: Bearer $BOB_KEY" -X POST $URL/v1/json -d '{"q":1}' | grep -i x-ferrum-cache | tr -d "\r")
check "another key does not see that entry" '[[ "$H3" == *miss* ]]'
check "streams are never cached" '! curl -sI -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/chat -d {} | grep -qi "x-ferrum-cache: hit"'

echo "Per-key quota"
Q=""; for i in 1 2 3 4; do Q="$Q $(code -H "Authorization: Bearer $ALICE_KEY" -X POST $URL/v1/chat -d {})"; done
check "alice (rpm=3): 3 × 200 then 429" '[ "$Q" = " 200 200 200 429" ]'
check "429 says which limit was hit" 'curl -sI -H "Authorization: Bearer $ALICE_KEY" -X POST $URL/v1/chat | grep -qi "x-ratelimit-scope: key"'

echo "Live key reload"
echo "carol    $CAROL_KEY" >> "$TMP/keys"; sleep 2.2
check "new key accepted without restart" '[ "$(code -H "Authorization: Bearer $CAROL_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
grep -v carol "$TMP/keys" > "$TMP/k2" && cat "$TMP/k2" > "$TMP/keys"; kill -HUP $F; sleep 0.5
check "removed key rejected after SIGHUP" '[ "$(code -H "Authorization: Bearer $CAROL_KEY" -X POST $URL/v1/chat -d {})" = 401 ]'
echo "broken line" >> "$TMP/keys"; kill -HUP $F; sleep 0.5
check "invalid file is refused, previous keys stay" '[ "$(code -H "Authorization: Bearer $BOB_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
cat "$TMP/k2" > "$TMP/keys"

echo "CORS"
PRE=$(curl -s -D - -o /dev/null -X OPTIONS $URL/v1/chat -H "Origin: https://app.example.com" -H "Access-Control-Request-Method: POST" -H "Access-Control-Request-Headers: authorization")
check "preflight answered without a key" 'echo "$PRE" | grep -qi "access-control-allow-origin: https://app.example.com"'
check "unknown origin not allowed" '! curl -s -D - -o /dev/null -X OPTIONS $URL/v1/chat -H "Origin: https://evil.example" -H "Access-Control-Request-Method: POST" | grep -qi "access-control-allow-origin"'

echo "Metrics"
M=$(curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics)
check "latency histogram" 'echo "$M" | grep -q "^ferrum_request_duration_seconds_bucket{le=\"+Inf\"}"'
check "per-backend time to first byte" 'echo "$M" | grep -q "^ferrum_backend_ttfb_seconds_count{backend=\"http://127.0.0.1:19101\"}"'
check "per-key counters" 'echo "$M" | grep -q "^ferrum_key_rate_limited_total{key=\"alice\"} [1-9]"'
check "cache counters" 'echo "$M" | grep -q "^ferrum_cache_hits_total [1-9]"'
check "reload counters" 'echo "$M" | grep -q "^ferrum_config_reloads_total [1-9]" && echo "$M" | grep -q "^ferrum_config_reload_errors_total [1-9]"'

echo "Failover and health checks (backend A stopped)"
kill $A; sleep 0.3
FAILS=0; for i in 1 2 3 4 5 6; do post $USER_KEY | grep -q "data: B" || FAILS=$((FAILS+1)); done
check "6/6 requests served by B while A is down" '[ $FAILS -eq 0 ]'
STATS=$(curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/_ferrum/stats)
check "stats: A marked unavailable" 'echo "$STATS" | grep -q "\"url\":\"http://127.0.0.1:19101\",\"up\":false"'
python3 scripts/fake_backend.py 19101 A & PIDS+=($!); sleep 2.5
check "health check brings A back without traffic" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics | grep -q "^ferrum_backend_up{backend=\"http://127.0.0.1:19101\"} 1"'

echo "Rate limiting per IP"
sleep 1.1
RES=$(seq 120 | xargs -P 30 -I{} curl -s -o /dev/null -w "%{http_code}\n" --max-time 5 -H "Authorization: Bearer $USER_KEY" $URL/v1/x | sort | uniq -c)
check "burst of 120 requests → some 429" 'echo "$RES" | grep -q 429'

echo "Token usage"
mval() { curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics | awk -v k="$1" '$1==k {print $2}'; }
sleep 1.1 # let the per-IP window of the burst above end
P0=$(mval 'ferrum_key_prompt_tokens_total{key="bob"}'); C0=$(mval 'ferrum_key_completion_tokens_total{key="bob"}')
post $BOB_KEY > /dev/null; sleep 0.3
P1=$(mval 'ferrum_key_prompt_tokens_total{key="bob"}'); C1=$(mval 'ferrum_key_completion_tokens_total{key="bob"}')
check "stream usage counted for the key (+11 prompt, +3 completion)" '[ $((P1-P0)) -eq 11 ] && [ $((C1-C0)) -eq 3 ]'
curl -s -H "Authorization: Bearer $BOB_KEY" -X POST $URL/v1/json -d '{"q":"usage"}' > /dev/null; sleep 0.3
check "JSON usage counted (+7 prompt, +5 completion)" '[ $(( $(mval '"'"'ferrum_key_prompt_tokens_total{key="bob"}'"'"') - P1 )) -eq 7 ] && [ $(( $(mval '"'"'ferrum_key_completion_tokens_total{key="bob"}'"'"') - C1 )) -eq 5 ]'
check "tokens per backend and per route" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics | grep -q "^ferrum_backend_prompt_tokens_total{backend=\"http://127.0.0.1:1910[12]\"} [1-9]" && curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/metrics | grep -q "^ferrum_route_completion_tokens_total{route=\"default\"} [1-9]"'
check "stats report tokens per key" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $URL/_ferrum/stats | grep -q "\"name\":\"bob\",\"requests\":[0-9]*,\"rate_limited\":0,\"budget_exceeded\":0,\"prompt_tokens\":[1-9]"'

echo "Logs"
check "access log is JSON with request id and key name" 'grep "\"request_id\"" "$TMP/main.log" | grep -q "\"key\":\"bob\""'
check "keys never appear in logs" '! grep -q -e "$USER_KEY" -e "$ALICE_KEY" -e "$BOB_KEY" "$TMP/main.log"'

echo "Graceful drain"
kill -TERM $F; sleep 0.5
check "/readyz = 503 while draining" '[ "$(code $URL/readyz)" = 503 ]'
check "traffic still served during the drain" '[ "$(code -H "Authorization: Bearer $USER_KEY" -X POST $URL/v1/chat -d {})" = 200 ]'
sleep 2.5
check "process exits after the drain" '! kill -0 $F 2>/dev/null'

echo "HTTPS"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=localhost" -keyout "$TMP/key.pem" -out "$TMP/cert.pem" 2>/dev/null
env -i PATH="$PATH" BIND=127.0.0.1:18443 TLS_CERT_FILE="$TMP/cert.pem" TLS_KEY_FILE="$TMP/key.pem" \
  API_KEYS=$USER_KEY UPSTREAM_URLS=http://127.0.0.1:19102 "$BIN" > "$TMP/tls.log" 2>&1 & PIDS+=($!)
wait_up https://127.0.0.1:18443
check "HTTPS answers" '[ "$(curl -sk -o /dev/null -w "%{http_code}" https://127.0.0.1:18443/healthz)" = 200 ]'
check "HTTP/2 negotiated" '[ "$(curl -sk --http2 -o /dev/null -w "%{http_version}" https://127.0.0.1:18443/healthz)" = 2 ]'
check "proxy works over HTTPS" 'curl -sk -H "Authorization: Bearer $USER_KEY" -X POST https://127.0.0.1:18443/v1/chat -d {} | grep -q "data: B"'
check "--healthcheck over HTTPS" 'BIND=127.0.0.1:18443 TLS_CERT_FILE="$TMP/cert.pem" TLS_KEY_FILE="$TMP/key.pem" "$BIN" --healthcheck'

echo "Backend list reload"
echo "http://127.0.0.1:19101" > "$TMP/upstreams"
env -i PATH="$PATH" BIND=127.0.0.1:18083 API_KEYS=$USER_KEY UPSTREAM_URLS_FILE="$TMP/upstreams" RELOAD_INTERVAL_SECS=1 \
  "$BIN" > "$TMP/up.log" 2>&1 & PIDS+=($!)
wait_up http://127.0.0.1:18083
check "served by the listed backend (A)" 'curl -s -H "Authorization: Bearer $USER_KEY" -X POST http://127.0.0.1:18083/v1/chat -d {} | grep -q "data: A"'
echo "http://127.0.0.1:19102" > "$TMP/upstreams"; sleep 2.2
check "after editing the file, served by B" 'curl -s -H "Authorization: Bearer $USER_KEY" -X POST http://127.0.0.1:18083/v1/chat -d {} | grep -q "data: B"'

echo "Routing by model name and OpenTelemetry"
python3 scripts/fake_collector.py 19400 "$TMP/otlp" & PIDS+=($!)
echo "big* http://127.0.0.1:19102" > "$TMP/routes"
env -i PATH="$PATH" BIND=127.0.0.1:18084 API_KEYS=$USER_KEY UPSTREAM_URLS=http://127.0.0.1:19101 \
  MODEL_ROUTES_FILE="$TMP/routes" RELOAD_INTERVAL_SECS=1 TRUST_PROXY=true LOG_FORMAT=json \
  OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:19400 OTEL_BSP_SCHEDULE_DELAY=200 OTEL_SERVICE_NAME=ferrum-smoke \
  "$BIN" > "$TMP/route.log" 2>&1 & PIDS+=($!)
R=http://127.0.0.1:18084
wait_up $R
model() { curl -s -H "Authorization: Bearer $USER_KEY" -X POST $R/v1/chat -d "{\"model\":\"$1\",\"messages\":[]}"; }
check "model big-7b goes to the big* route (B)" 'model big-7b | grep -q "data: B"'
check "other models use UPSTREAM_URLS (A)" 'model small-1b | grep -q "data: A"'
check "requests without a model use UPSTREAM_URLS (A)" 'curl -s -H "Authorization: Bearer $USER_KEY" -X POST $R/v1/chat -d "{}" | grep -q "data: A"'
check "requests counted per route" 'curl -s -H "Authorization: Bearer $USER_KEY" $R/metrics | grep -q "^ferrum_route_requests_total{route=\"big\*\"} 1"'
check "model name in the access log" 'grep -q "\"model\":\"big-7b\"" "$TMP/route.log"'
echo "big* http://127.0.0.1:19101" > "$TMP/routes"; sleep 2.2
check "routes file reloaded live: big-7b now goes to A" 'model big-7b | grep -q "data: A"'
T=4bf92f3577b34da6a3ce929d0e0e4736
ECHO=$(curl -s -H "Authorization: Bearer $USER_KEY" -H "traceparent: 00-$T-00f067aa0ba902b7-01" $R/v1/echo)
check "trace continued from a trusted proxy and sent to the backend" 'echo "$ECHO" | grep -q "\"traceparent\": \"00-$T-" && ! echo "$ECHO" | grep -q "00f067aa0ba902b7"'
check "backend gets a new trace when none comes in" 'curl -s -H "Authorization: Bearer $USER_KEY" $R/v1/echo | grep -q "\"traceparent\": \"00-[0-9a-f]\{32\}-[0-9a-f]\{16\}-01\""'
check "trace id in the access log" 'grep -q "\"trace_id\":\"$T\"" "$TMP/route.log"'
sleep 1.5
check "spans exported to the collector over OTLP" '[ -s "$TMP/otlp" ] && grep -q "$T" "$TMP/otlp"'
SERVICE_HEX=$(printf ferrum-smoke | od -An -tx1 | tr -d ' \n')
check "service name exported" 'grep -q "$SERVICE_HEX" "$TMP/otlp"'
env -i PATH="$PATH" BIND=127.0.0.1:18085 API_KEYS=$USER_KEY UPSTREAM_URLS=http://127.0.0.1:19101 \
  MODEL_ROUTES="big* http://127.0.0.1:19102" MODEL_ROUTES_STRICT=true "$BIN" > "$TMP/strict.log" 2>&1 & PIDS+=($!)
wait_up http://127.0.0.1:18085
check "strict routes: unknown model → 404 model_not_found" '[ "$(code -H "Authorization: Bearer $USER_KEY" -X POST http://127.0.0.1:18085/v1/chat -d "{\"model\":\"gpt-x\"}")" = 404 ] && curl -s -H "Authorization: Bearer $USER_KEY" -X POST http://127.0.0.1:18085/v1/chat -d "{\"model\":\"gpt-x\"}" | grep -q model_not_found'
check "strict routes: known model still served" 'curl -s -H "Authorization: Bearer $USER_KEY" -X POST http://127.0.0.1:18085/v1/chat -d "{\"model\":\"big-1\"}" | grep -q "data: B"'

echo "Token budgets"
CAP_KEY=smoke-capped-key-0001; FREE_KEY=smoke-free-key-00001
printf 'capped %s tokens=20/day\nfree %s tokens=none\nother smoke-other-key-0001\nops %s role=admin\n' $CAP_KEY $FREE_KEY $ADMIN_KEY > "$TMP/budget-keys"
env -i PATH="$PATH" BIND=127.0.0.1:18086 API_KEYS_FILE="$TMP/budget-keys" KEY_TOKEN_BUDGET=1k/day \
  UPSTREAM_URLS=http://127.0.0.1:19101 "$BIN" > "$TMP/budget.log" 2>&1 & PIDS+=($!)
BU=http://127.0.0.1:18086
wait_up $BU
chat() { curl -s -o /dev/null -D - --max-time 5 -H "Authorization: Bearer $2" -X POST "$1/v1/chat" -d '{}'; }
H1=$(chat $BU $CAP_KEY); sleep 0.2; H2=$(chat $BU $CAP_KEY); sleep 0.2; H3=$(chat $BU $CAP_KEY)
check "budget headers on every answer" 'echo "$H1" | grep -qi "^x-ratelimit-limit-tokens: 20" && echo "$H1" | grep -qi "^x-ratelimit-reset-tokens: [0-9]*s"'
check "remaining tokens go down (20 then 6)" 'echo "$H1" | grep -qi "^x-ratelimit-remaining-tokens: 20" && echo "$H2" | grep -qi "^x-ratelimit-remaining-tokens: 6"'
check "budget used up: 429, scope tokens, Retry-After until the window ends" 'echo "$H3" | grep -q "^HTTP/1.1 429" && echo "$H3" | grep -qi "^x-ratelimit-scope: tokens" && echo "$H3" | grep -qi "^retry-after: [0-9]"'
check "OpenAI-style error code token_budget_exceeded" 'curl -s -H "Authorization: Bearer $CAP_KEY" -X POST $BU/v1/chat -d "{}" | grep -q "\"code\":\"token_budget_exceeded\""'
check "tokens=none: no budget for that key" '[ "$(code -H "Authorization: Bearer $FREE_KEY" -X POST $BU/v1/chat -d "{}")" = 200 ] && ! chat $BU $FREE_KEY | grep -qi x-ratelimit-limit-tokens'
check "KEY_TOKEN_BUDGET applies to keys without tokens=" 'chat $BU smoke-other-key-0001 | grep -qi "^x-ratelimit-limit-tokens: 1000"'
check "refusals counted per key" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $BU/metrics | grep -q "^ferrum_key_token_budget_exceeded_total{key=\"capped\"} 2"'
check "/_ferrum/usage shows the budget window" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $BU/_ferrum/usage | grep -q "\"name\":\"capped\",\"prompt_tokens\":22,\"completion_tokens\":6,\"spend\":0,\"budget\":{\"tokens\":20,\"period\":\"day\",\"used\":28,\"remaining\":0"'
check "/_ferrum/usage needs an admin key" '[ "$(code -H "Authorization: Bearer $FREE_KEY" $BU/_ferrum/usage)" = 403 ]'

echo "Translation to Anthropic and Gemini"
python3 scripts/fake_backend.py 19103 P & PIDS+=($!)
for _ in $(seq 50); do curl -s -o /dev/null http://127.0.0.1:19103/ && break; sleep 0.1; done
SPEND_KEY=smoke-spender-key-001
printf 'spender %s spend=0.02/day\nreader %s\nops %s role=admin\n' $SPEND_KEY $USER_KEY $ADMIN_KEY > "$TMP/spend-keys"
env -i PATH="$PATH" BIND=127.0.0.1:18087 API_KEYS_FILE="$TMP/spend-keys" \
  UPSTREAM_URLS=http://127.0.0.1:19101 \
  MODEL_ROUTES="claude-* anthropic+http://127.0.0.1:19103; gemini-* gemini+http://127.0.0.1:19103; nokey-* anthropic+http://127.0.0.1:19103" \
  ANTHROPIC_API_KEY=sk-ant-test GEMINI_API_KEY=g-test \
  MODEL_PRICES="claude-* 3 15; gemini-* 1 2; pricey 1000 1000" PRICE_CURRENCY=EUR \
  "$BIN" > "$TMP/translate.log" 2>&1 & PIDS+=($!)
TU=http://127.0.0.1:18087
wait_up $TU
cc() { curl -s --max-time 5 -H "Authorization: Bearer $USER_KEY" -H "content-type: application/json" "$TU/v1/chat/completions" -d "$1"; }
MSG='"messages":[{"role":"system","content":"be brief"},{"role":"user","content":"hi"}]'
A1=$(cc "{\"model\":\"claude-test\",$MSG}")
check "Anthropic: OpenAI answer from /v1/messages" 'echo "$A1" | grep -q "\"object\":\"chat.completion\"" && echo "$A1" | grep -q "\"finish_reason\":\"stop\""'
check "Anthropic: system prompt, max_tokens and API key sent the Anthropic way" 'echo "$A1" | grep -q "claude system=be brief max_tokens=4096 turns=1"'
check "Anthropic: usage in OpenAI fields" 'echo "$A1" | grep -q "\"usage\":{\"completion_tokens\":5,\"prompt_tokens\":10,\"total_tokens\":15}"'
A2=$(curl -sN --max-time 5 -H "Authorization: Bearer $USER_KEY" "$TU/v1/chat/completions" -d "{\"model\":\"claude-test\",\"stream\":true,\"stream_options\":{\"include_usage\":true},$MSG}")
check "Anthropic stream: OpenAI chunks, usage chunk, [DONE]" 'echo "$A2" | grep -q "chat.completion.chunk" && echo "$A2" | grep -q "\"content\":\" streamed\"" && echo "$A2" | grep -q "\"total_tokens\":15" && echo "$A2" | tail -2 | grep -q "data: \[DONE\]"'
check "Anthropic stream: served as text/event-stream" 'curl -s -o /dev/null -D - --max-time 5 -H "Authorization: Bearer $USER_KEY" "$TU/v1/chat/completions" -d "{\"model\":\"claude-test\",\"stream\":true,$MSG}" | grep -qi "^content-type: text/event-stream"'
G1=$(cc "{\"model\":\"gemini-test\",$MSG}")
check "Gemini: OpenAI answer from generateContent" 'echo "$G1" | grep -q "gemini model=gemini-test system=be brief turns=1" && echo "$G1" | grep -q "\"total_tokens\":10"'
G2=$(curl -sN --max-time 5 -H "Authorization: Bearer $USER_KEY" "$TU/v1/chat/completions" -d "{\"model\":\"gemini-test\",\"stream\":true,$MSG}")
check "Gemini stream: OpenAI chunks and [DONE]" 'echo "$G2" | grep -q "\"content\":\"gemini\"" && echo "$G2" | grep -q "\"finish_reason\":\"stop\"" && echo "$G2" | grep -q "data: \[DONE\]"'
check "backend error: same status, OpenAI error shape" '[ "$(code -H "Authorization: Bearer $USER_KEY" $TU/v1/chat/completions -d "{\"model\":\"claude-error\",$MSG}")" = 400 ] && cc "{\"model\":\"claude-error\",$MSG}" | grep -q "\"error\":{\"code\":\"invalid_request_error\",\"message\":\"claude-error is not a model\""'
check "untranslatable request → 400 before any backend" '[ "$(code -H "Authorization: Bearer $USER_KEY" $TU/v1/chat/completions -d "{\"model\":\"claude-test\",\"messages\":[]}")" = 400 ]'
check "other endpoints on a translated route → 404 unsupported_endpoint" '[ "$(code -H "Authorization: Bearer $USER_KEY" $TU/v1/embeddings -d "{\"model\":\"claude-test\"}")" = 404 ] && curl -s -H "Authorization: Bearer $USER_KEY" $TU/v1/embeddings -d "{\"model\":\"claude-test\"}" | grep -q unsupported_endpoint'
check "the client's key is never sent: the provider key is" '! grep -q "invalid x-api-key" <<< "$A1"'
check "translated tokens counted per route" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/metrics | grep -q "^ferrum_route_prompt_tokens_total{route=\"claude-\*\"} 30"'

echo "Spend tracking"
# 3 Anthropic answers × (10 × 3 + 5 × 15) per million = 0.000315; 2 Gemini × (4 × 1 + 6 × 2) = 0.000032
check "spend per route, in the price currency" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/metrics | grep -q "^ferrum_route_spend_total{route=\"claude-\*\",currency=\"EUR\"} 0.000315" && curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/metrics | grep -q "^ferrum_route_spend_total{route=\"gemini-\*\",currency=\"EUR\"} 0.000032"'
check "spend per key" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/metrics | grep -q "^ferrum_key_spend_total{key=\"reader\",currency=\"EUR\"} 0.000347"'
cc '{"model":"unknown-model"}' > /dev/null; curl -s -H "Authorization: Bearer $USER_KEY" -X POST $TU/v1/json -d '{"model":"unknown-model"}' > /dev/null; sleep 0.2
check "models without a price are counted as unpriced" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/metrics | grep -q "^ferrum_unpriced_responses_total [1-9]"'
sp() { curl -s -o /dev/null -D - --max-time 5 -H "Authorization: Bearer $SPEND_KEY" -X POST $TU/v1/json -d '{"model":"pricey"}'; }
# 12 tokens at 1000 per million = 0.012 per answer, budget 0.02 per day
S1=$(sp); sleep 0.2; S2=$(sp); sleep 0.2; S3=$(curl -s -D - --max-time 5 -H "Authorization: Bearer $SPEND_KEY" -X POST $TU/v1/json -d '{"model":"pricey"}')
check "spend budget: answers until it is used up, then 429 scope spend" 'echo "$S1" | grep -q "^HTTP/1.1 200" && echo "$S2" | grep -q "^HTTP/1.1 200" && echo "$S3" | grep -q "^HTTP/1.1 429" && echo "$S3" | grep -qi "^x-ratelimit-scope: spend"'
check "spend budget error says what was spent" 'echo "$S3" | grep -q "\"code\":\"spend_budget_exceeded\"" && echo "$S3" | grep -q "0.024 EUR spent, 0.02 EUR allowed per day"'
check "/_ferrum/usage shows spend and the spend window" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/_ferrum/usage | grep -q "\"currency\":\"EUR\"" && curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/_ferrum/usage | grep -q "\"name\":\"spender\",\"prompt_tokens\":14,\"completion_tokens\":10,\"spend\":0.024,\"budget\":null,\"spend_budget\":{\"amount\":0.02,\"period\":\"day\",\"used\":0.024,\"remaining\":0"'
check "/_ferrum/stats reports spend and backend providers" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/_ferrum/stats | grep -q "\"currency\":\"EUR\"" && curl -s -H "Authorization: Bearer $ADMIN_KEY" $TU/_ferrum/stats | grep -q "\"provider\":\"anthropic\""'
check "--check-config warns about a provider backend without its key" 'env -i PATH="$PATH" API_KEYS=$USER_KEY UPSTREAM_URLS=anthropic+https://api.anthropic.com "$BIN" --check-config 2>&1 | grep -q "^warning: ANTHROPIC_API_KEY and UPSTREAM_API_KEY are both unset"'
check "--check-config warns about a spend budget without prices" 'env -i PATH="$PATH" API_KEYS=$USER_KEY KEY_SPEND_BUDGET=5/day "$BIN" --check-config 2>&1 | grep -q "^warning: a spend budget is set but MODEL_PRICES is empty"'

if command -v redis-server >/dev/null; then
  echo "Cluster: limits shared through Redis"
  redis-server --port 16379 --save "" --appendonly no --daemonize no > "$TMP/redis.log" 2>&1 & R=$!; PIDS+=($R)
  sleep 0.5
  for p in 18091 18092; do
    env -i PATH="$PATH" BIND=127.0.0.1:$p API_KEYS=$USER_KEY UPSTREAM_URLS=http://127.0.0.1:19102 \
      RATE_LIMIT_RPS=5 REDIS_URL=redis://127.0.0.1:16379 "$BIN" > "$TMP/r$p.log" 2>&1 & PIDS+=($!)
  done
  wait_up http://127.0.0.1:18091; wait_up http://127.0.0.1:18092; sleep 1
  # Start right after a second boundary so the burst stays in one window.
  while [ "$(date +%N | cut -c1)" != 0 ]; do sleep 0.02; done
  OKS=$(for i in $(seq 10); do for p in 18091 18092; do code -H "Authorization: Bearer $USER_KEY" http://127.0.0.1:$p/v1/x; echo; done; done | grep -c 200)
  check "2 instances × 10 requests at 5 req/s shared → at most 5 accepted (got $OKS)" '[ "$OKS" -le 5 ] && [ "$OKS" -ge 1 ]'
  check "stats report shared limits" 'curl -s -H "Authorization: Bearer $USER_KEY" http://127.0.0.1:18091/_ferrum/stats | grep -q "\"shared_limits\":true"'
  for p in 18093 18094; do
    env -i PATH="$PATH" BIND=127.0.0.1:$p API_KEYS_FILE="$TMP/budget-keys" UPSTREAM_URLS=http://127.0.0.1:19102 \
      REDIS_URL=redis://127.0.0.1:16379 REDIS_PREFIX=budget: "$BIN" > "$TMP/rb$p.log" 2>&1 & PIDS+=($!)
  done
  wait_up http://127.0.0.1:18093; wait_up http://127.0.0.1:18094; sleep 1
  chat http://127.0.0.1:18093 $CAP_KEY > /dev/null; sleep 0.4
  check "token budget shared: the second instance sees the first one's tokens" 'chat http://127.0.0.1:18094 $CAP_KEY | grep -qi "^x-ratelimit-remaining-tokens: 6"'
  sleep 0.4
  check "budget used up on one instance is used up on the other" 'chat http://127.0.0.1:18093 $CAP_KEY | grep -q "^HTTP/1.1 429"'
  check "/_ferrum/usage adds up the whole cluster" 'curl -s -H "Authorization: Bearer $ADMIN_KEY" http://127.0.0.1:18093/_ferrum/usage | grep -q "\"scope\":\"cluster\",\"currency\":\"USD\",\"keys\":\[{\"name\":\"capped\",\"prompt_tokens\":22,\"completion_tokens\":6"'
  check "usage kept in Redis under the prefix" '[ "$(redis-cli -p 16379 hget budget:usage:capped prompt)" = 22 ]'
  for p in 18095 18096; do
    env -i PATH="$PATH" BIND=127.0.0.1:$p API_KEYS_FILE="$TMP/spend-keys" UPSTREAM_URLS=http://127.0.0.1:19102 \
      MODEL_PRICES="pricey 1000 1000" REDIS_URL=redis://127.0.0.1:16379 REDIS_PREFIX=spend: "$BIN" > "$TMP/rs$p.log" 2>&1 & PIDS+=($!)
  done
  wait_up http://127.0.0.1:18095; wait_up http://127.0.0.1:18096; sleep 1
  spx() { curl -s -o /dev/null -D - --max-time 5 -H "Authorization: Bearer $SPEND_KEY" -X POST "$1/v1/json" -d '{"model":"pricey"}'; }
  spx http://127.0.0.1:18095 > /dev/null; sleep 0.4; spx http://127.0.0.1:18096 > /dev/null; sleep 0.4
  check "spend budget shared: used up across two instances" 'spx http://127.0.0.1:18095 | grep -q "^HTTP/1.1 429"'
  check "spend kept in Redis, in nanos" '[ "$(redis-cli -p 16379 hget spend:usage:spender spend)" = 24000000 ]'
  kill $R; sleep 1.1
  check "Redis down: requests still served (fail open)" '[ "$(code -H "Authorization: Bearer $USER_KEY" http://127.0.0.1:18091/v1/x)" = 200 ]'
  check "Redis errors counted" 'curl -s -H "Authorization: Bearer $USER_KEY" http://127.0.0.1:18091/metrics | grep -q "^ferrum_redis_errors_total [1-9]"'
elif [ "${REQUIRE_REDIS:-0}" = 1 ]; then
  bad "redis-server not installed but REQUIRE_REDIS=1"
else
  echo "Cluster: skipped (redis-server not installed)"
fi

echo; echo "Result: $PASS passed, $FAIL failed"
[ $FAIL -eq 0 ]

#!/usr/bin/env bash
# End-to-end test of OpenTelemetry export against the real OpenTelemetry Collector:
# traces and metrics over gRPC, metrics over HTTP, all written to files by the collector.
#
#   cargo build --release && ./scripts/otel-test.sh
#
# Needs docker (host networking, so Linux), curl and python3. Uses ports 14317, 14318,
# 18601, 18602 and 19601.
set -u
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/ferrum}
BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
TMP=$(mktemp -d)
PASS=0; FAIL=0; PIDS=()
ok()  { echo "  ✓ $1"; PASS=$((PASS+1)); }
bad() { echo "  ✗ $1"; FAIL=$((FAIL+1)); }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
  docker rm -f ferrum-otel-collector >/dev/null 2>&1
  wait 2>/dev/null; rm -rf "$TMP"
}
trap cleanup EXIT

KEY=otel-test-key-000001
mkdir -p "$TMP/out" && chmod 777 "$TMP/out"
cat > "$TMP/collector.yaml" <<'EOF'
receivers:
  otlp:
    protocols:
      grpc: { endpoint: 127.0.0.1:14317 }
      http: { endpoint: 127.0.0.1:14318 }
exporters:
  file/traces: { path: /out/traces.json }
  file/metrics: { path: /out/metrics.json }
service:
  pipelines:
    traces: { receivers: [otlp], exporters: [file/traces] }
    metrics: { receivers: [otlp], exporters: [file/metrics] }
EOF
docker run -d --rm --name ferrum-otel-collector --network host \
  -v "$TMP/collector.yaml:/etc/otelcol-contrib/config.yaml:ro" -v "$TMP/out:/out" \
  otel/opentelemetry-collector-contrib:latest >/dev/null
for _ in $(seq 100); do docker logs ferrum-otel-collector 2>&1 | grep -q "Everything is ready" && break; sleep 0.2; done

python3 scripts/fake_backend.py 19601 A >/dev/null 2>&1 & PIDS+=($!)
sleep 0.4

# Prints facts about what the collector received, one per line.
summary() {
  python3 - "$TMP/out" <<'EOF'
import json, os, sys
d = sys.argv[1]
def lines(name):
    p = os.path.join(d, name)
    return [json.loads(l) for l in open(p)] if os.path.exists(p) else []
for doc in lines("traces.json"):
    for rs in doc["resourceSpans"]:
        svc = [a["value"]["stringValue"] for a in rs["resource"]["attributes"] if a["key"] == "service.name"]
        for ss in rs["scopeSpans"]:
            for s in ss["spans"]:
                print(f"span {svc[0]} {s['name']}")
for doc in lines("metrics.json"):
    for rm in doc["resourceMetrics"]:
        svc = [a["value"]["stringValue"] for a in rm["resource"]["attributes"] if a["key"] == "service.name"]
        for sm in rm["scopeMetrics"]:
            for m in sm["metrics"]:
                print(f"metric {svc[0]} {m['name']}")
                if m["name"] == "ferrum.key.tokens":
                    for dp in m["sum"]["dataPoints"]:
                        at = {a["key"]: list(a["value"].values())[0] for a in dp["attributes"]}
                        print(f"tokens {svc[0]} {at['ferrum.key']} {at['gen_ai.token.type']} {dp['asInt']}")
                if m["name"] == "http.server.request.duration":
                    for dp in m["histogram"]["dataPoints"]:
                        at = {a["key"]: list(a["value"].values())[0] for a in dp["attributes"]}
                        print(f"duration {svc[0]} {at['http.route']} {dp['count']}")
EOF
}

echo "OpenTelemetry over gRPC: traces and metrics"
env -i PATH="$PATH" BIND=127.0.0.1:18601 API_KEYS=$KEY UPSTREAM_URLS=http://127.0.0.1:19601 \
  OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:14317 OTEL_EXPORTER_OTLP_PROTOCOL=grpc \
  OTEL_METRICS_EXPORTER=otlp OTEL_METRIC_EXPORT_INTERVAL=1000 OTEL_BSP_SCHEDULE_DELAY=200 \
  OTEL_SERVICE_NAME=ferrum-grpc "$BIN" > "$TMP/grpc.log" 2>&1 & G=$!; PIDS+=($G)
for _ in $(seq 50); do curl -s -o /dev/null http://127.0.0.1:18601/healthz && break; sleep 0.1; done
check "--check-config shows gRPC for traces and metrics" 'env -i PATH="$PATH" API_KEYS=$KEY OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:14317 OTEL_EXPORTER_OTLP_PROTOCOL=grpc OTEL_METRICS_EXPORTER=otlp "$BIN" --check-config | grep -q "OTLP metrics      to http://127.0.0.1:14317 over grpc"'
for _ in 1 2 3; do curl -s -o /dev/null -H "Authorization: Bearer $KEY" -X POST http://127.0.0.1:18601/v1/chat -d '{"model":"m"}'; done
sleep 2.5
S=$(summary)
check "server and client spans received over gRPC" 'echo "$S" | grep -q "^span ferrum-grpc POST /v1/\*" && echo "$S" | grep -q "^span ferrum-grpc POST default"'
check "metrics received over gRPC" 'echo "$S" | grep -q "^metric ferrum-grpc ferrum.requests" && echo "$S" | grep -q "^metric ferrum-grpc ferrum.backend.up"'
check "token counters per key (3 × 11 input, 3 × 3 output)" 'echo "$S" | grep -q "^tokens ferrum-grpc key-1 input 33" && echo "$S" | grep -q "^tokens ferrum-grpc key-1 output 9"'
check "http.server.request.duration histogram with a bounded route label" 'echo "$S" | grep -q "^duration ferrum-grpc /v1/\* 3"'
check "no export error logged" '! grep -qi "export.*fail\|ExportError" "$TMP/grpc.log"'
kill $G; wait $G 2>/dev/null

echo
echo "OpenTelemetry metrics over HTTP, traces off"
env -i PATH="$PATH" BIND=127.0.0.1:18602 API_KEYS=$KEY UPSTREAM_URLS=http://127.0.0.1:19601 \
  OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:14318 OTEL_TRACES_EXPORTER=none \
  OTEL_METRICS_EXPORTER=otlp OTEL_METRIC_EXPORT_INTERVAL=1000 \
  OTEL_SERVICE_NAME=ferrum-http "$BIN" > "$TMP/http.log" 2>&1 & H=$!; PIDS+=($H)
for _ in $(seq 50); do curl -s -o /dev/null http://127.0.0.1:18602/healthz && break; sleep 0.1; done
curl -s -o /dev/null -H "Authorization: Bearer $KEY" -X POST http://127.0.0.1:18602/v1/chat -d '{}'
sleep 2.5
S=$(summary)
check "metrics received over HTTP" 'echo "$S" | grep -q "^metric ferrum-http ferrum.key.tokens"'
check "OTEL_TRACES_EXPORTER=none sends no span" '! echo "$S" | grep -q "^span ferrum-http"'
kill $H; wait $H 2>/dev/null
check "last metrics flushed on shutdown" 'summary | grep -q "^tokens ferrum-http key-1 input 11"'

echo; echo "Result: $PASS passed, $FAIL failed"
[ $FAIL -eq 0 ]

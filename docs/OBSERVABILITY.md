# Observability

Ferrum gives you four views of what it is doing: Prometheus metrics, a JSON stats endpoint, the built-in dashboard and
structured logs. Every request carries an id that ties them together.

## Prometheus

```yaml
scrape_configs:
  - job_name: ferrum
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/ferrum-admin-key   # a key from ADMIN_KEYS
    static_configs:
      - targets: ["ferrum-1:8080", "ferrum-2:8080"]
```

Use an admin key: user keys can't read `/metrics` once `ADMIN_KEYS` is set, and admin keys can't call the AI API, so
a leaked monitoring credential gives no access to the models. The Helm chart can create a `ServiceMonitor` for the
Prometheus Operator (`serviceMonitor.enabled=true`).

### Metrics

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `ferrum_build_info` | gauge | `version`, `instance` | Always 1. Use it to see which version runs where. |
| `ferrum_uptime_seconds` | gauge | | Seconds since start. |
| `ferrum_draining` | gauge | | 1 while the instance is shutting down. |
| `ferrum_requests_total` | counter | | Every HTTP request received. |
| `ferrum_in_flight_requests` | gauge | | Requests being processed, until response headers. |
| `ferrum_active_streams` | gauge | | Proxied responses still streaming to clients. |
| `ferrum_request_duration_seconds` | histogram | | Time until response headers, all routes. |
| `ferrum_proxied_total` | counter | | Requests sent to the AI gateway. |
| `ferrum_upstream_errors_total` | counter | | Backend connection failures. |
| `ferrum_failovers_total` | counter | | Requests retried on another backend. |
| `ferrum_rate_limited_total` | counter | | `429` answers, per-IP and per-key. |
| `ferrum_unauthorized_total` | counter | | `401` answers. |
| `ferrum_cache_hits_total`, `ferrum_cache_misses_total` | counter | | Response cache efficiency. |
| `ferrum_cache_entries` | gauge | | Entries in the cache. |
| `ferrum_shared_limits` | gauge | | 1 when limits are shared through Redis right now. |
| `ferrum_redis_errors_total` | counter | | Redis operations that failed or timed out. |
| `ferrum_health_check_failures_total` | counter | | Failed active health checks. |
| `ferrum_config_reloads_total` | counter | | Successful reloads of keys, backends or certificate. |
| `ferrum_config_reload_errors_total` | counter | | Reloads refused because a file was invalid. |
| `ferrum_backend_up` | gauge | `backend` | 1 if the backend is available. |
| `ferrum_backend_active_requests` | gauge | `backend` | Requests using the backend, streams included. This is what `least_conn` balances. |
| `ferrum_backend_requests_total` | counter | `backend` | Requests sent to the backend. |
| `ferrum_backend_errors_total` | counter | `backend` | Connection errors, 502/503/504 and broken streams. |
| `ferrum_backend_ttfb_seconds` | histogram | `backend` | Time until the backend's response headers (time to first token for most servers). |
| `ferrum_backend_response_seconds` | histogram | `backend` | Time until the last byte (full generation time). |
| `ferrum_key_requests_total` | counter | `key` | Authenticated `/v1` requests per key name. |
| `ferrum_key_rate_limited_total` | counter | `key` | Requests refused by that key's quota. |

Histogram buckets go from 5 ms to 300 s, which covers both static files and long generations.

### Useful queries

```promql
# Requests per second, whole cluster
sum(rate(ferrum_requests_total[1m]))

# p95 time to first token per backend
histogram_quantile(0.95, sum by (le, backend) (rate(ferrum_backend_ttfb_seconds_bucket[5m])))

# Error ratio per backend
sum by (backend) (rate(ferrum_backend_errors_total[5m]))
  / sum by (backend) (rate(ferrum_backend_requests_total[5m]))

# Top 10 keys by traffic
topk(10, sum by (key) (rate(ferrum_key_requests_total[5m])))

# Cache hit ratio
sum(rate(ferrum_cache_hits_total[5m]))
  / (sum(rate(ferrum_cache_hits_total[5m])) + sum(rate(ferrum_cache_misses_total[5m])))
```

### Suggested alerts

Ready-made rules are in [`deploy/prometheus/alerts.yml`](../deploy/prometheus/alerts.yml), checked with `promtool`:

| Alert | Fires when |
|---|---|
| `FerrumInstanceDown` | an instance stops answering scrapes for 1 minute |
| `FerrumNoBackendAvailable` | an instance sees no available backend for 1 minute |
| `FerrumBackendDown` | a backend is unavailable for 5 minutes |
| `FerrumHighUpstreamErrorRate` | more than 5% of AI requests fail for 10 minutes |
| `FerrumSlowFirstByte` | p95 time to first byte above 10 s for 10 minutes |
| `FerrumHeavyRateLimiting` | more than 5 requests per second are refused by limits |
| `FerrumRedisErrors` | Redis errors keep happening for 5 minutes |
| `FerrumConfigReloadFailed` | a keys, backend or certificate file was refused |
| `FerrumConcurrencySaturated` | in-flight requests stay above 90% of `MAX_CONCURRENCY` |

## Stats endpoint and dashboard

`GET /_ferrum/stats` returns the same information as JSON (see the [API reference](API.md#_ferrumstats)). The dashboard
at `/_ferrum` polls it every 2 seconds and shows request counters, active streams, cache hits, each backend with its
state, active requests, errors and p95 time to first byte, and the traffic of each API key. Paste an admin key to
open it. The key stays in the browser tab only.

The dashboard shows one instance. For a cluster, use Prometheus and Grafana.

## Logs

Logs go to standard error. `LOG_FORMAT=json` writes one JSON object per line:

```json
{"timestamp":"2026-12-19T15:32:39.157Z","level":"INFO","message":"request","request_id":"facbbd-3ae5-12",
 "client_ip":"10.0.4.17","method":"POST","path":"/v1/chat/completions","status":200,"duration_ms":182.4,
 "key":"web-app","backend":"http://gpu2:8000","cache":"miss","target":"ferrum::access"}
```

| Field | Meaning |
|---|---|
| `request_id` | Same value as the `x-request-id` response header, and the header sent to the backend |
| `client_ip` | Peer address, or the first `X-Forwarded-For` entry with `TRUST_PROXY=true` |
| `status`, `duration_ms` | Status code and time until response headers |
| `key` | Key name (never the key itself), `-` when unauthenticated |
| `backend` | Backend that answered, `-` for other routes |
| `cache` | `hit`, `miss` or `-` |

Access lines have the target `ferrum::access`. `/healthz` and `/readyz` are not logged so probes don't flood the
output, but they are counted in the metrics. To keep only warnings and errors: `RUST_LOG=warn`. To keep application
logs but drop access lines: `RUST_LOG=info,ferrum::access=off`.

Other events worth watching in the logs:

| Message starts with | Level | Meaning |
|---|---|---|
| `backend … unreachable` | warn | Connection to a backend failed; it is paused for the cooldown and the next one is tried |
| `backend … returned 503, failing over` | warn | A backend answered 502, 503 or 504 and another one was tried |
| `health check: backend … unreachable` / `answered 5xx` | warn | An active health check failed; the backend is paused |
| `health check: backend … is back` | info | A paused backend passed a health check |
| `API keys reloaded`, `backend list reloaded`, `TLS certificate reloaded` | info | A file change was applied |
| `… not reloaded, keeping the previous ones` | error | A file is invalid; the previous version stays active |
| `connected to Redis` | info | Limits are shared across instances |
| `Redis unavailable`, `Redis error, using fallback` | warn | Limits fall back to local ones (or `503` when fail-closed) |
| `draining`, `graceful shutdown`, `shutdown complete` | info | Shutdown progress |

## Tracing a request across services

Search for the `x-request-id` in your logs. With `TRUST_PROXY=true`, an id set by your ingress is kept, so the same
id appears in the ingress logs, in Ferrum's access log and in the model server's logs (vLLM and most servers log
incoming request ids).

# Observability

Ferrum gives you five views of what it is doing: Prometheus metrics, a JSON stats endpoint, the built-in dashboard,
structured logs and OpenTelemetry traces. Every request carries an id, and a trace id when tracing is on, that ties
them together.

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
| `ferrum_key_token_budget_exceeded_total` | counter | `key` | Requests refused because that key's token budget was used up. |
| `ferrum_key_prompt_tokens_total`, `ferrum_key_completion_tokens_total` | counter | `key` | Tokens used by the key, as reported by the backends. |
| `ferrum_backend_prompt_tokens_total`, `ferrum_backend_completion_tokens_total` | counter | `backend` | Tokens processed by the backend. |
| `ferrum_route_requests_total` | counter | `route` | Requests sent to each [model route](CONFIGURATION.md#routing-by-model-name). `default` is `UPSTREAM_URLS`. |
| `ferrum_route_prompt_tokens_total`, `ferrum_route_completion_tokens_total` | counter | `route` | Tokens per model route. |
| `ferrum_key_spend_total` | counter | `key`, `currency` | Money spent by the key, from [`MODEL_PRICES`](CONFIGURATION.md#spend), as a decimal amount. |
| `ferrum_route_spend_total` | counter | `route`, `currency` | Money spent per model route. |
| `ferrum_key_spend_budget_exceeded_total` | counter | `key` | Requests refused because that key's spend budget was used up. |
| `ferrum_unpriced_responses_total` | counter | | Answers with token usage whose model has no price in `MODEL_PRICES`. Should stay at zero. |

Histogram buckets go from 5 ms to 300 s, which covers both static files and long generations.

### Token usage

Ferrum reads the token counts that the backend writes at the end of each successful response (status 2xx, streamed or
not) and adds them to the key, the backend and the route. Nothing is estimated: if the backend doesn't report usage,
nothing is counted. Three formats are recognised:

| Format | Fields | Servers |
|---|---|---|
| OpenAI | `usage.prompt_tokens`, `usage.completion_tokens` | vLLM, TGI, llama.cpp server, LocalAI, Ollama `/v1`, OpenAI |
| Ollama native | `prompt_eval_count`, `eval_count` | Ollama `/api/chat`, `/api/generate` |
| Anthropic style | `input_tokens`, `output_tokens` | Servers that follow that format |

For [Anthropic and Gemini backends](CONFIGURATION.md#anthropic-and-gemini-backends) the translator reads the usage
itself, streamed or not, whatever the client asked for: Anthropic's `input_tokens` plus prompt-cache tokens, and
Gemini's `promptTokenCount`, `candidatesTokenCount` and thinking tokens.

### Spend

With [`MODEL_PRICES`](CONFIGURATION.md#spend), each counted answer is also priced: prompt tokens × input price plus
completion tokens × output price, for the `model` of the request. The cost is added to the key and the route, to the
key's spend budget window and, with `REDIS_URL`, to the cluster totals in Redis, at the same moment as the tokens and
with the same limits (nothing for cached answers or streams cut before their end). Upstream discounts such as cached
input or batch prices are not applied, so treat the numbers as list-price estimates and compare them with your
provider's invoice.

Points to know:

* **OpenAI-format streams only include usage when the client asks for it** with
  `"stream_options": {"include_usage": true}`. Without it, streamed requests to vLLM or OpenAI-compatible servers are
  not counted. Non-streamed requests and Ollama's native API always include usage.
* Only the last 16 KiB of a response are read, so the cost doesn't grow with the length of the answer.
* Answers from the response cache are not counted again: no tokens were used.
* A stream cut before its end (client gone, backend error) is not counted, because the usage comes last.
* Prometheus counters live in each instance. In a cluster, sum them in Prometheus. They restart at zero with the
  process, like every Prometheus counter.
* With `REDIS_URL`, each instance also adds its counts to Redis, so [`/_ferrum/usage`](API.md#_ferrumusage) and token
  budgets see the totals of the whole cluster. These writes happen in the background after the response; if Redis is
  down they are lost (and counted in `ferrum_redis_errors_total`), the local counters are not.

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

# Tokens used by each key over the last 30 days
sum by (key) (increase(ferrum_key_prompt_tokens_total[30d]) + increase(ferrum_key_completion_tokens_total[30d]))

# Generated tokens per second per model route
sum by (route) (rate(ferrum_route_completion_tokens_total[5m]))

# Spend per key over the last 30 days, and per route today
sum by (key, currency) (increase(ferrum_key_spend_total[30d]))
sum by (route, currency) (increase(ferrum_route_spend_total[1d]))

# Answers that could not be priced (a model is missing from MODEL_PRICES)
sum(increase(ferrum_unpriced_responses_total[1h]))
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
| `FerrumConfigReloadFailed` | a keys, backend, routes or certificate file was refused |
| `FerrumConcurrencySaturated` | in-flight requests stay above 90% of `MAX_CONCURRENCY` |
| `FerrumUnpricedResponses` | answers were not priced in the last 30 minutes (a model is missing from `MODEL_PRICES`) |

## Stats endpoint and dashboard

`GET /_ferrum/stats` returns the same information as JSON (see the [API reference](API.md#_ferrumstats)). The dashboard
at `/_ferrum` polls it every 2 seconds and shows request counters, active streams, cache hits, each backend with its
state, active requests, errors, p95 time to first byte, tokens and spend, each model route, and the traffic, tokens, spend and budgets of
each API key. Paste an admin key to
open it. The key stays in the browser tab only.

The dashboard shows one instance. For a cluster, use Prometheus and Grafana.

## Logs

Logs go to standard error. `LOG_FORMAT=json` writes one JSON object per line:

```json
{"timestamp":"2026-12-19T15:32:39.157Z","level":"INFO","message":"request","request_id":"facbbd-3ae5-12",
 "client_ip":"10.0.4.17","method":"POST","path":"/v1/chat/completions","status":200,"duration_ms":182.4,
 "key":"web-app","backend":"http://gpu2:8000","cache":"miss","model":"llama3.1:70b",
 "trace_id":"4bf92f3577b34da6a3ce929d0e0e4736","target":"ferrum::access"}
```

| Field | Meaning |
|---|---|
| `request_id` | Same value as the `x-request-id` response header, and the header sent to the backend |
| `client_ip` | Peer address, or the first `X-Forwarded-For` entry with `TRUST_PROXY=true` |
| `status`, `duration_ms` | Status code and time until response headers |
| `key` | Key name (never the key itself), `-` when unauthenticated |
| `backend` | Backend that answered, `-` for other routes |
| `cache` | `hit`, `miss` or `-` |
| `model` | The `model` field of the request body, `-` when absent or not read |
| `trace_id` | OpenTelemetry trace id, `-` when tracing is off or the trace is not sampled |

Access lines have the target `ferrum::access`. `/healthz` and `/readyz` are not logged so probes don't flood the
output, but they are counted in the metrics. To keep only warnings and errors: `RUST_LOG=warn`. To keep application
logs but drop access lines: `RUST_LOG=info,ferrum::access=off`.

Other events worth watching in the logs:

| Message starts with | Level | Meaning |
|---|---|---|
| `backend … unreachable` | error | Connection to a backend failed; it is paused for the cooldown and the next one is tried |
| `backend … returned 503, failing over` | warn | A backend answered 502, 503 or 504 and another one was tried |
| `health check: backend … unreachable` / `answered 5xx` | warn | An active health check failed; the backend is paused |
| `health check: backend … is back` | info | A paused backend passed a health check |
| `API keys reloaded`, `backend list reloaded`, `model routes reloaded`, `TLS certificate reloaded` | info | A file change was applied |
| `certificate issued for …`, `certificate for … loaded from the cache` | info | Automatic certificates are being served |
| `automatic certificate for …` | error | Getting or renewing a certificate failed; it is retried |
| `… not reloaded, keeping the previous ones` | error | A file is invalid; the previous version stays active |
| `connected to Redis` | info | Limits are shared across instances |
| `Redis unavailable`, `Redis error, using fallback` | warn | Limits fall back to local ones (or `503` when fail-closed) |
| `draining`, `graceful shutdown`, `shutdown complete` | info | Shutdown progress |

## OpenTelemetry traces

Set `OTEL_EXPORTER_OTLP_ENDPOINT` to an OpenTelemetry collector (or to Jaeger, Grafana Tempo, Honeycomb, Datadog and
other backends that accept OTLP) and Ferrum exports traces over OTLP/HTTP (port 4318), or over OTLP/gRPC (port 4317)
with `OTEL_EXPORTER_OTLP_PROTOCOL=grpc`. gRPC to an `https://` endpoint uses TLS with the system's trusted roots.
Ferrum exports:

* a **server span** per request (`POST /v1/*`, `GET static`…) with the method, path, status, client address, request
  id and key name;
* a **client span** per backend attempt, child of the first, with the backend address, attempt number, status, model,
  route, and the token counts once the response has finished. A failover shows as two client spans. The span stays
  open until the last byte of the stream, so its length is the full generation time.

Each backend request carries a W3C `traceparent` header pointing at its client span. vLLM (with
`--otlp-traces-endpoint`), TGI and other instrumented servers attach their own spans to it, so one trace runs from
the edge to the model server.

```yaml
# Minimal collector that forwards to Tempo
receivers:
  otlp:
    protocols:
      http: { endpoint: 0.0.0.0:4318 }
exporters:
  otlphttp: { endpoint: http://tempo:4318 }
service:
  pipelines:
    traces: { receivers: [otlp], exporters: [otlphttp] }
```

Behaviour worth knowing:

* An incoming `traceparent` is followed only with `TRUST_PROXY=true`, for the same reason as `X-Request-Id`: otherwise
  any client could join or flood your traces. Without it, each request starts a new trace.
* `/healthz` and `/readyz` produce no spans.
* Spans are exported in batches by a background thread. If the collector is down, spans are dropped after the queue
  fills (2048 by default); requests are never slowed or failed by tracing.
* Sampling uses `OTEL_TRACES_SAMPLER_ARG` for new traces and follows the parent's decision otherwise.
* The spans follow the OpenTelemetry HTTP and GenAI conventions where they apply (`http.request.method`,
  `http.response.status_code`, `server.address`, `gen_ai.request.model`, `gen_ai.usage.input_tokens`,
  `gen_ai.usage.output_tokens`). Ferrum-specific attributes start with `ferrum.`: `ferrum.route`, `ferrum.attempt`,
`ferrum.provider` (`openai`, `anthropic` or `gemini`) and `ferrum.cost` (the answer's price, when known).

## OpenTelemetry metrics

With `OTEL_METRICS_EXPORTER=otlp`, Ferrum also pushes its metrics to the collector every `OTEL_METRIC_EXPORT_INTERVAL`
milliseconds (60 s by default), over the same protocol as traces unless `OTEL_EXPORTER_OTLP_METRICS_PROTOCOL` says
otherwise. Use it when you collect everything over OTLP and don't run a Prometheus scraper; `/metrics` keeps working
either way. The last values are flushed on shutdown.

| Instrument | Type | Attributes |
|---|---|---|
| `http.server.request.duration` | histogram, seconds | `http.request.method`, `http.route` (a fixed set such as `/v1/*`), `http.response.status_code` |
| `ferrum.requests`, `ferrum.proxied`, `ferrum.upstream_errors`, `ferrum.failovers`, `ferrum.rate_limited`, `ferrum.unauthorized`, `ferrum.cache.hits`, `ferrum.cache.misses` | counter | |
| `ferrum.in_flight`, `ferrum.active_streams` | gauge | |
| `ferrum.backend.up`, `ferrum.backend.active_requests` | gauge | `server.address` |
| `ferrum.backend.requests`, `ferrum.backend.errors` | counter | `server.address` |
| `ferrum.backend.tokens` | counter | `server.address`, `gen_ai.token.type` (`input` or `output`) |
| `ferrum.route.requests`, `ferrum.route.tokens` | counter | `ferrum.route`, and `gen_ai.token.type` for tokens |
| `ferrum.key.requests`, `ferrum.key.rate_limited`, `ferrum.key.budget_exceeded`, `ferrum.key.spend_budget_exceeded`, `ferrum.key.tokens` | counter | `ferrum.key`, and `gen_ai.token.type` for tokens |
| `ferrum.key.spend`, `ferrum.route.spend` | counter (float), unit = `PRICE_CURRENCY` | `ferrum.key` or `ferrum.route` |

Every instrument carries the resource attributes `service.name`, `service.version` and `service.instance.id`, so
instances of a cluster stay apart. Counters are cumulative.

```yaml
# Collector receiving traces and metrics over gRPC
receivers:
  otlp:
    protocols:
      grpc: { endpoint: 0.0.0.0:4317 }
exporters:
  otlphttp: { endpoint: http://tempo:4318 }
  prometheusremotewrite: { endpoint: http://mimir:9009/api/v1/push }
service:
  pipelines:
    traces: { receivers: [otlp], exporters: [otlphttp] }
    metrics: { receivers: [otlp], exporters: [prometheusremotewrite] }
```

`scripts/otel-test.sh` checks both protocols against a real collector.

## Tracing a request across services

With OpenTelemetry, open the trace from the `trace_id` of the access log. Without it, search for the `x-request-id` in
your logs. With `TRUST_PROXY=true`, an id set by your ingress is kept, so the same id appears in the ingress logs, in
Ferrum's access log and in the model server's logs (vLLM and most servers log incoming request ids).

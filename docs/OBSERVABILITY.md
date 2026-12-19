# Observability

Ferrum gives you three views of what it is doing: Prometheus metrics, a JSON endpoint with a live dashboard, and structured logs.

## Prometheus metrics

`GET /metrics` (API key required) returns the Prometheus text format. All counters are global to the process and reset on restart.

| Metric | Type | Description |
|---|---|---|
| `ferrum_requests_total` | counter | Every HTTP request received, all routes included |
| `ferrum_in_flight_requests` | gauge | Requests being processed, counted until their response headers are sent |
| `ferrum_proxied_total` | counter | Requests that reached the AI gateway after auth and rate limiting |
| `ferrum_upstream_errors_total` | counter | Connection failures to a backend (refused, DNS, 5 s connect timeout…) |
| `ferrum_failovers_total` | counter | Times a request moved on to another backend |
| `ferrum_rate_limited_total` | counter | Requests rejected with `429` |
| `ferrum_unauthorized_total` | counter | Requests rejected with `401` |
| `ferrum_uptime_seconds` | gauge | Seconds since start-up |
| `ferrum_backend_up{backend="<url>"}` | gauge | `1` if the backend is available, `0` while it is paused after a failure |

Notes:

* `ferrum_in_flight_requests` stops counting a streamed request once its headers are sent, so long generations are not included.
* A `502/503/504` answer from a backend counts as a failover but not as an upstream error; only connection failures increment `ferrum_upstream_errors_total`.
* There are no latency histograms yet (see the [roadmap](../README.md#project-status)).

### Scrape configuration

```yaml
scrape_configs:
  - job_name: ferrum
    metrics_path: /metrics
    authorization: { type: Bearer, credentials: "<one of your API_KEYS>" }
    static_configs: [{ targets: ["ferrum:8080"] }]
```

Tip: give Prometheus its own key in `API_KEYS` so you can rotate it separately.

### Useful queries

```promql
# Requests per second
rate(ferrum_requests_total[5m])

# Share of AI requests that needed a failover
rate(ferrum_failovers_total[5m]) / rate(ferrum_proxied_total[5m])

# Backends currently paused
count(ferrum_backend_up == 0)

# Rejections
rate(ferrum_rate_limited_total[5m])
rate(ferrum_unauthorized_total[5m])
```

### Suggested alerts

```yaml
groups:
  - name: ferrum
    rules:
      - alert: FerrumAllBackendsDown
        expr: sum(ferrum_backend_up) == 0
        for: 1m
      - alert: FerrumBackendFlapping
        expr: rate(ferrum_failovers_total[10m]) > 0.1
        for: 10m
      - alert: FerrumAuthFailures
        expr: rate(ferrum_unauthorized_total[5m]) > 1
        for: 5m
```

## JSON statistics and dashboard

`GET /_ferrum/stats` returns the same counters as JSON (schema in [API.md](API.md#_ferrumstats)).

`/_ferrum` is a dashboard built into the binary: counters, requests per second over the last two minutes, and the state of each backend.
Open it, paste an API key into the field at the top right, and it refreshes every 2 seconds. The key is stored in `sessionStorage` and
disappears when the tab is closed.

## Logs

Ferrum logs to standard output with [`tracing`](https://docs.rs/tracing). The level is set with `RUST_LOG`
([`EnvFilter` syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)).

| Level | What you see |
|---|---|
| `info` (default) | Start-up line (version, address, number of backends), shutdown |
| `warn` | Missing `API_KEYS`, a backend answering 502/503/504 and being skipped |
| `error` | A backend that cannot be reached |
| `tower_http=debug` | One line per request and response, with status and latency |

Examples:

```bash
RUST_LOG=info ./ferrum                          # quiet, for production
RUST_LOG=info,tower_http=debug ./ferrum         # access log
RUST_LOG=debug ./ferrum                         # everything, including dependencies
```

Every response carries an `x-request-id` header (`<ms since start, hex>-<counter, hex>`). Ask clients to include it in bug reports.

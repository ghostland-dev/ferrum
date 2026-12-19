# Configuration

Ferrum is configured with environment variables, plus three optional files that are reloaded while it runs
(API keys, backend list, TLS certificate). Copy `.env.example` to get started, and run `ferrum --check-config`
to validate a setup before you deploy it. The [interactive docs](https://ghostland-dev.github.io/ferrum/#configure)
include a generator that writes the variables for you.

Ferrum refuses to start when a value is invalid and lists every problem at once.

## Server

| Variable | Default | Description |
|---|---|---|
| `BIND` | `0.0.0.0:8080` | Listen address, for example `0.0.0.0:8443` or `[::]:8080`. |
| `PUBLIC_DIR` | `public` | Static files folder. `index.html` is the fallback for client-side routes. |
| `DASHBOARD` | `true` | Serve the dashboard at `/_ferrum`. Set `false` to remove it. |
| `TLS_CERT_FILE` | | PEM certificate chain. Enables HTTPS with HTTP/2. Set together with `TLS_KEY_FILE`. |
| `TLS_KEY_FILE` | | PEM private key (PKCS#8, PKCS#1 or SEC1). |
| `MAX_CONCURRENCY` | `1024` | Requests processed at the same time. Beyond that Ferrum answers `503` right away. |
| `MAX_BODY_BYTES` | `10485760` | Largest accepted request body (10 MiB). |
| `REQUEST_TIMEOUT_SECS` | `300` | Time allowed on `/v1/*` until the backend's response headers arrive. A stream that has started is never cut. |

## AI backends

| Variable | Default | Description |
|---|---|---|
| `UPSTREAM_URLS` | `http://127.0.0.1:11434` | Backends, comma separated. `UPSTREAM_URL` is accepted for a single one. |
| `UPSTREAM_URLS_FILE` | | File with one backend URL per line (`#` starts a comment). Reloaded on change and on `SIGHUP`. Use it instead of `UPSTREAM_URLS`. |
| `UPSTREAM_API_KEY` | | Sent to every backend as `Authorization: Bearer …`. Clients never see it. |
| `LB_STRATEGY` | `round_robin` | `round_robin`, or `least_conn` to send each request to the backend with the fewest requests in progress. `least_conn` suits LLMs, where requests last from milliseconds to minutes. |
| `BACKEND_COOLDOWN_SECS` | `10` | How long a backend stays paused after a failed request. |
| `UPSTREAM_CONNECT_TIMEOUT_SECS` | `5` | Connection timeout. After it, Ferrum fails over to the next backend. |
| `UPSTREAM_READ_TIMEOUT_SECS` | `300` | Longest silence allowed between two chunks of a backend's response. |
| `HEALTH_CHECK_INTERVAL_SECS` | `0` | Probe every backend at this interval. `0` keeps passive detection only (a backend is paused when a real request fails). |
| `HEALTH_CHECK_PATH` | `/` | Path probed by health checks, for example `/health` for vLLM or TGI. Any status below 500 counts as healthy. |
| `HEALTH_CHECK_TIMEOUT_SECS` | `2` | Timeout of one probe, also used by `/readyz`. |

## Access control

| Variable | Default | Description |
|---|---|---|
| `API_KEYS` | | Keys accepted on `/v1/*`, comma separated (`API_KEY` is accepted). Each must be at least 16 characters. They appear as `key-1`, `key-2`… in metrics and logs. |
| `ADMIN_KEYS` | | Keys for `/metrics` and `/_ferrum/stats` only (named `admin-1`…). When at least one admin key exists, user keys can no longer read those endpoints, and admin keys cannot call `/v1/*`. |
| `API_KEYS_FILE` | | Named keys with roles and quotas, reloaded on change and on `SIGHUP`. See [Keys file](#keys-file). |
| `ALLOW_ANONYMOUS` | `false` | With no key configured, `/v1/*`, `/metrics` and `/_ferrum/stats` answer `401` unless this is `true`. |
| `KEY_RATE_LIMIT_RPM` | `0` | Default quota per key in requests per minute. `0` means no quota. A key's `rpm=` option overrides it. |
| `RATE_LIMIT_RPS` | `20` | Requests per second allowed per client IP on `/v1/*`, burst included. |
| `TRUST_PROXY` | `false` | Read the client IP from `X-Forwarded-For` and accept an incoming `X-Request-Id`. Only enable it when Ferrum can be reached solely through your proxy, otherwise both headers can be forged. |
| `CORS_ALLOWED_ORIGINS` | | Origins allowed to call `/v1/*` from a browser, comma separated, or `*`. Empty disables CORS. |

### Keys file

```text
# name       key, or sha256:<hex> of the key                                   options
alice        3f6c0e2b9b1d4c7a8e5f...                                            rpm=120
ci-pipeline  sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 rpm=600
grafana      sha256:2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae role=admin
```

* `name`: letters, digits, `-`, `_` and `.`. It is the label used in metrics, logs and the dashboard; the key itself is never logged.
* key: the secret itself, or `sha256:` followed by its hash so the file holds no secret. Print the hash with `ferrum hash-key` (it reads the key from standard input, so it stays out of your shell history).
* `role=admin`: the key can only read `/metrics` and `/_ferrum/stats`.
* `rpm=N`: quota in requests per minute for this key.

When the file changes, Ferrum validates it completely before switching. If any line is wrong, the previous keys stay
active, the error is logged and `ferrum_config_reload_errors_total` increases. Counters and quotas of a key are kept
across reloads as long as its name doesn't change.

## Cluster

| Variable | Default | Description |
|---|---|---|
| `REDIS_URL` | | `redis://`, `rediss://` (TLS) or `unix://` URL. Per-IP limits and per-key quotas are then shared by every instance. |
| `REDIS_PREFIX` | `ferrum:` | Prefix of the Redis keys, to share one Redis between environments. |
| `REDIS_FAIL_OPEN` | `true` | If Redis can't be reached within 250 ms, `true` falls back to each instance's local limits and `false` answers `503`. |

See [Clustering](CLUSTERING.md) for how the pieces fit together.

## Response cache

| Variable | Default | Description |
|---|---|---|
| `CACHE_TTL_SECS` | `0` | Cache identical non-streamed `/v1/*` requests for this long. `0` disables the cache. |
| `CACHE_MAX_ENTRIES` | `1000` | Oldest entries are evicted beyond this number. |
| `CACHE_MAX_BODY_BYTES` | `1048576` | Larger responses are never cached. |

Entries are scoped per API key: two keys never share an answer. Only `200` responses that are not server-sent events are
stored. Responses carry `x-ferrum-cache: hit` or `miss`. Turn it on only for deterministic requests (temperature 0,
embeddings, classification); a chat with sampling would always return the first answer.

## Security headers

| Variable | Default | Description |
|---|---|---|
| `CONTENT_SECURITY_POLICY` | `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'` | Policy sent on every response. Set `off` to send none, for example when your site loads scripts from a CDN and you manage the policy elsewhere. |
| `HSTS_MAX_AGE` | `63072000` | `Strict-Transport-Security` max-age in seconds. `0` disables the header. |

## Logs and shutdown

| Variable | Default | Description |
|---|---|---|
| `LOG_FORMAT` | `text` | `json` writes one JSON object per line, ready for Loki, Elasticsearch or Datadog. |
| `ACCESS_LOG` | `true` | One line per request with request id, client IP, method, path, status, duration, key name, backend and cache status. |
| `RUST_LOG` | `info` | Log filter, for example `warn` or `info,ferrum::access=off`. |
| `DRAIN_SECS` | `0` | On `SIGTERM`, `/readyz` answers `503` for this long before Ferrum stops accepting connections, so load balancers stop sending traffic first. Use 5 to 10 in Kubernetes. |
| `SHUTDOWN_TIMEOUT_SECS` | `30` | After the drain, time given to requests and streams in progress before they are closed. |
| `RELOAD_INTERVAL_SECS` | `5` | How often the keys file, backend file and certificate are checked for changes. |

## Command line

| Command | Effect |
|---|---|
| `ferrum` | Start the server. |
| `ferrum --check-config` | Validate the environment and every file, print a summary and warnings, exit `0` or `1`. Use it in CI. |
| `ferrum --healthcheck` | Call `/healthz` locally (over HTTPS when TLS is on) and exit `0` or `1`. Used by the Docker `HEALTHCHECK`. |
| `ferrum hash-key [KEY]` | Print `sha256:<hex>` for the keys file. Without `KEY`, reads it from standard input. |
| `ferrum --version` | Print the version. |

## Signals

| Signal | Effect |
|---|---|
| `SIGHUP` | Reload the keys file, the backend file and the TLS certificate now. |
| `SIGTERM`, `SIGINT` | Drain, then shut down gracefully. |

## Examples

```bash
# Three vLLM nodes, least connections, active health checks, named keys
UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \
LB_STRATEGY=least_conn HEALTH_CHECK_INTERVAL_SECS=5 HEALTH_CHECK_PATH=/health \
API_KEYS_FILE=/etc/ferrum/keys ADMIN_KEYS=$(openssl rand -hex 32) \
./ferrum

# HTTPS without a proxy in front
TLS_CERT_FILE=/etc/ferrum/fullchain.pem TLS_KEY_FILE=/etc/ferrum/privkey.pem \
BIND=0.0.0.0:443 API_KEYS=$(openssl rand -hex 32) ./ferrum
```

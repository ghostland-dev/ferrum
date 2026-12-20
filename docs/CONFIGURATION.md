# Configuration

Ferrum is configured with environment variables, plus four optional files that are reloaded while it runs
(API keys, backend list, model routes, TLS certificate). Copy `.env.example` to get started, and run `ferrum --check-config`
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
| `ACME_DOMAINS` | | Get certificates automatically for these domains, comma separated. See [Automatic certificates](#automatic-certificates). Use it instead of `TLS_CERT_FILE`. |
| `MAX_CONCURRENCY` | `1024` | Requests processed at the same time. Beyond that Ferrum answers `503` right away. |
| `MAX_BODY_BYTES` | `10485760` | Largest accepted request body (10 MiB). |
| `REQUEST_TIMEOUT_SECS` | `300` | Time allowed on `/v1/*` until the backend's response headers arrive. A stream that has started is never cut. |

## AI backends

| Variable | Default | Description |
|---|---|---|
| `UPSTREAM_URLS` | `http://127.0.0.1:11434` | Backends, comma separated. `UPSTREAM_URL` is accepted for a single one. A URL can start with `anthropic+` or `gemini+`, see [Anthropic and Gemini backends](#anthropic-and-gemini-backends). |
| `UPSTREAM_URLS_FILE` | | File with one backend URL per line (`#` starts a comment). Reloaded on change and on `SIGHUP`. Use it instead of `UPSTREAM_URLS`. |
| `UPSTREAM_API_KEY` | | Sent to every OpenAI-compatible backend as `Authorization: Bearer …`, and to Anthropic and Gemini backends when their own key isn't set. Clients never see it. |
| `LB_STRATEGY` | `round_robin` | `round_robin`, or `least_conn` to send each request to the backend with the fewest requests in progress. `least_conn` suits LLMs, where requests last from milliseconds to minutes. |
| `BACKEND_COOLDOWN_SECS` | `10` | How long a backend stays paused after a failed request. |
| `UPSTREAM_CONNECT_TIMEOUT_SECS` | `5` | Connection timeout. After it, Ferrum fails over to the next backend. |
| `UPSTREAM_READ_TIMEOUT_SECS` | `300` | Longest silence allowed between two chunks of a backend's response. |
| `HEALTH_CHECK_INTERVAL_SECS` | `0` | Probe every backend at this interval. `0` keeps passive detection only (a backend is paused when a real request fails). |
| `HEALTH_CHECK_PATH` | `/` | Path probed by health checks, for example `/health` for vLLM or TGI. Any status below 500 counts as healthy. |
| `HEALTH_CHECK_TIMEOUT_SECS` | `2` | Timeout of one probe, also used by `/readyz`. |

## Routing by model name

By default every request goes to the backends of `UPSTREAM_URLS`. Model routes send requests to a different pool
depending on the `model` field of the JSON body, so one endpoint can serve a large model on GPU servers and
embeddings on CPU servers.

| Variable | Default | Description |
|---|---|---|
| `MODEL_ROUTES` | | Routes, one per line or separated by `;`. See the format below. |
| `MODEL_ROUTES_FILE` | | Same format in a file, reloaded on change and on `SIGHUP`. Use it instead of `MODEL_ROUTES`. |
| `MODEL_ROUTES_STRICT` | `false` | Answer `404` with the code `model_not_found` when a request names a model that no route matches, instead of sending it to `UPSTREAM_URLS`. |

```text
# pattern            backends, comma separated
llama3.1:70b         http://gpu1:8000,http://gpu2:8000
llama3*              http://gpu3:8000
text-embedding-*     http://cpu1:8000,http://cpu2:8000
```

* A pattern is an exact model name, or a prefix ending with `*`. A `*` anywhere else is refused.
* An exact match wins, then the longest matching prefix, then `UPSTREAM_URLS` (the route named `default`).
* Requests with no `model` field, with a body that is not JSON, or with a `GET` method use `UPSTREAM_URLS`, even in strict mode.
* Each route has its own balancing, failover and health checks, with the same `LB_STRATEGY`. Failover stays inside the route: a request for `llama3*` is never sent to a CPU server.
* A backend listed in several routes is one backend: its health, active requests and counters are shared.
* Only the top-level `model` field is read, and only when the body is valid JSON. The body is forwarded unchanged.

When the routes change, Ferrum validates them completely before switching; if a line is wrong, the previous routes
stay active. Request and token counters of a route are kept as long as its pattern doesn't change.

## Anthropic and Gemini backends

Clients keep speaking the OpenAI API. A backend URL that starts with `anthropic+` or `gemini+` receives
`POST /v1/chat/completions` translated to that provider's API, and its answers, streamed or not, are translated back.
It works in `UPSTREAM_URLS`, `UPSTREAM_URLS_FILE` and model routes, next to ordinary backends.

```mermaid
sequenceDiagram
    participant C as OpenAI client
    participant F as Ferrum
    participant A as api.anthropic.com
    C->>F: POST /v1/chat/completions<br/>model claude-sonnet-4-5, stream true
    F->>F: route claude-* to anthropic+ backend,<br/>OpenAI body to Messages API body
    F->>A: POST /v1/messages<br/>x-api-key, anthropic-version
    A-->>F: SSE: message_start, content_block_delta...
    F-->>C: SSE: chat.completion.chunk...
    A-->>F: message_delta (stop_reason, usage), message_stop
    F-->>C: last chunk with finish_reason, usage chunk, [DONE]
    F->>F: tokens and spend counted for the key
```

```text
# model routes: local models, Claude and Gemini behind one endpoint
llama*      http://gpu1:8000,http://gpu2:8000
claude-*    anthropic+https://api.anthropic.com
gemini-*    gemini+https://generativelanguage.googleapis.com
```

| Variable | Default | Description |
|---|---|---|
| `ANTHROPIC_API_KEY` | | Sent to `anthropic+` backends as `x-api-key`, with `anthropic-version: 2023-06-01`. Falls back to `UPSTREAM_API_KEY`. |
| `GEMINI_API_KEY` | | Sent to `gemini+` backends as `x-goog-api-key`. Falls back to `UPSTREAM_API_KEY`. |
| `TRANSLATE_MAX_TOKENS` | `4096` | `max_tokens` sent to Anthropic when the request has neither `max_tokens` nor `max_completion_tokens`. Anthropic requires one. |

What is translated:

* Messages: `system` and `developer` (joined into Anthropic's `system` or Gemini's `systemInstruction`), `user`,
  `assistant` and `tool`. Consecutive messages of the same role are merged, as both APIs expect turns to alternate.
* Content: text, and images as `data:` URLs (Anthropic also takes `https:` image URLs). Audio and file parts are refused
  with `400`.
* Tools: `tools`, `tool_choice` (`auto`, `none`, `required`, or one function), `parallel_tool_calls: false` for
  Anthropic, assistant `tool_calls` and `tool` results. For Gemini, the JSON Schema keywords it refuses
  (`additionalProperties`, `$schema`) are removed.
* Settings: `max_tokens` or `max_completion_tokens`, `temperature` (capped at 1 for Anthropic), `top_p`, `stop`,
  `user` (Anthropic `metadata.user_id`), `response_format` JSON mode and JSON schema (Gemini).
* Answers: text, tool calls, `finish_reason` (`stop`, `length`, `tool_calls`, `content_filter`) and `usage`, with
  Anthropic prompt-cache tokens added to `prompt_tokens` and Gemini thinking tokens to `completion_tokens`.
* Streams: OpenAI `chat.completion.chunk` events ending with `data: [DONE]`, plus the usage chunk when the request
  sets `stream_options.include_usage`. Tokens are counted either way.
* Errors: the provider's status code, with the body in the OpenAI shape `{"error": {"message", "type", "code"}}`.

Other endpoints (`/v1/embeddings`, `/v1/models`, images, audio) are not translated: Anthropic and Gemini backends are
skipped for them, and a route with no other backend answers `404` with the code `unsupported_endpoint`. A request that
can't be translated (no `messages`, invalid JSON) gets `400` with the code `translation_failed` before any backend is
called. Failover, health checks, caching, token counting and spend work as for any backend.

## Spend

Ferrum turns the tokens of every answer into money, with the prices you give it. Spend is counted per key and per
route, shown in `/_ferrum/usage`, `/_ferrum/stats`, `/metrics` and the dashboard, and can be limited per key.

| Variable | Default | Description |
|---|---|---|
| `MODEL_PRICES` | | Price table, one model per line or separated by `;`. See the format below. Without it, spend is not tracked. |
| `MODEL_PRICES_FILE` | | Same format in a file, reloaded on change and on `SIGHUP`. Use it instead of `MODEL_PRICES`. |
| `PRICE_CURRENCY` | `USD` | Three-letter code of the currency the prices are in. It is a label: Ferrum doesn't convert. |
| `KEY_SPEND_BUDGET` | | Default spend budget per user key, as `AMOUNT/hour`, `/day`, `/week` or `/month`, for example `20/month`. A key's `spend=` option overrides it. |

```text
# model pattern      input   output    (price per million tokens)
gpt-4o               2.50    10.00
claude-sonnet-*      3       15
claude-haiku-*       0.80    4
gemini-2.5-flash     0.30    2.50
llama*               0       0
```

* A pattern is a model name, or a prefix ending with `*`; an exact name wins, then the longest prefix.
* The model is the `model` field of the request. Answers for a model with no price are counted in
  `ferrum_unpriced_responses_total`, so you notice a missing line; list local models at `0 0` to keep that counter
  quiet.
* Prices have at most 6 decimals. Amounts are kept as integers (10⁻⁹ of the currency), so totals never drift.
* Ferrum prices input and output tokens. Discounts such as cached-input prices or batch rates are not applied.

## Access control

| Variable | Default | Description |
|---|---|---|
| `API_KEYS` | | Keys accepted on `/v1/*`, comma separated (`API_KEY` is accepted). Each must be at least 16 characters. They appear as `key-1`, `key-2`… in metrics and logs. |
| `ADMIN_KEYS` | | Keys for `/metrics` and `/_ferrum/stats` only (named `admin-1`…). When at least one admin key exists, user keys can no longer read those endpoints, and admin keys cannot call `/v1/*`. |
| `API_KEYS_FILE` | | Named keys with roles and quotas, reloaded on change and on `SIGHUP`. See [Keys file](#keys-file). |
| `ALLOW_ANONYMOUS` | `false` | With no key configured, `/v1/*`, `/metrics` and `/_ferrum/stats` answer `401` unless this is `true`. |
| `KEY_RATE_LIMIT_RPM` | `0` | Default quota per key in requests per minute. `0` means no quota. A key's `rpm=` option overrides it. |
| `KEY_SPEND_BUDGET` | | Default spend budget per user key, see [Spend](#spend). |
| `KEY_TOKEN_BUDGET` | | Default token budget per user key, as `N/hour`, `N/day`, `N/week` or `N/month` (`k` and `m` suffixes allowed, for example `2m/month`). A key's `tokens=` option overrides it. Windows are fixed and in UTC. With `REDIS_URL`, usage is counted across the cluster. |
| `RATE_LIMIT_RPS` | `20` | Requests per second allowed per client IP on `/v1/*`, burst included. |
| `TRUST_PROXY` | `false` | Read the client IP from `X-Forwarded-For` and accept an incoming `X-Request-Id`. Only enable it when Ferrum can be reached solely through your proxy, otherwise both headers can be forged. |
| `CORS_ALLOWED_ORIGINS` | | Origins allowed to call `/v1/*` from a browser, comma separated, or `*`. Empty disables CORS. |

### Keys file

```text
# name       key, or sha256:<hex> of the key                                   options
alice        3f6c0e2b9b1d4c7a8e5f...                                            rpm=120 spend=20/month
ci-pipeline  sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 rpm=600
grafana      sha256:2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae role=admin
```

* `name`: letters, digits, `-`, `_` and `.`. It is the label used in metrics, logs and the dashboard; the key itself is never logged.
* key: the secret itself, or `sha256:` followed by its hash so the file holds no secret. Print the hash with `ferrum hash-key` (it reads the key from standard input, so it stays out of your shell history).
* `role=admin`: the key can only read `/metrics`, `/_ferrum/stats` and `/_ferrum/usage`.
* `rpm=N`: quota in requests per minute for this key.
* `tokens=N/period`: token budget (prompt plus completion tokens, as reported by the backends). Once used up, the key
  gets `429` with `x-ratelimit-scope: tokens` until the window ends. `tokens=none` removes the default budget for this key.
  Usage is only known when a response ends, so the request that crosses the budget completes, and concurrent requests
  can go a little over.
* `spend=AMOUNT/period`: spend budget in the currency of `PRICE_CURRENCY`, for example `spend=20/month` or
  `spend=0.50/day`. Once used up, the key gets `429` with `x-ratelimit-scope: spend` and the code
  `spend_budget_exceeded` until the window ends. `spend=none` removes the default. It needs `MODEL_PRICES`, and it is
  charged when a response ends, like token budgets.

When the file changes, Ferrum validates it completely before switching. If any line is wrong, the previous keys stay
active, the error is logged and `ferrum_config_reload_errors_total` increases. Counters and quotas of a key are kept
across reloads as long as its name doesn't change.

## Automatic certificates

With `ACME_DOMAINS`, Ferrum gets certificates from Let's Encrypt (or any ACME server), serves them, and renews them
before they expire. It answers the TLS-ALPN-01 challenge on its own HTTPS port, so no port 80 and no other process
are needed.

| Variable | Default | Description |
|---|---|---|
| `ACME_DOMAINS` | | Domains of the certificate, comma separated. With TLS-ALPN-01 each must point to this server. Wildcards such as `*.example.com` need `ACME_CHALLENGE=dns-01`. |
| `ACME_CHALLENGE` | `tls-alpn-01` | `tls-alpn-01` (answered on port 443) or `dns-01` (a TXT record, for wildcards, clusters and private servers). |
| `ACME_DNS_PROVIDER` | | With `dns-01`: `cloudflare` or `exec`. |
| `CLOUDFLARE_API_TOKEN` | | Cloudflare API token with Zone:Read and DNS:Edit on the zone. |
| `ACME_DNS_HOOK` | | With `exec`: a program run as `HOOK set NAME VALUE` and `HOOK unset NAME VALUE` (no shell), where NAME is `_acme-challenge.<domain>`. It must exit `0` once the record is published. 120 s timeout. |
| `ACME_DNS_WAIT_SECS` | `20` | Wait after setting the records before asking the certificate authority to check them. |
| `ACME_STORE` | `dir` | `dir` keeps the account and certificate in `ACME_CACHE_DIR`; `redis` keeps them in Redis so a cluster orders one certificate and every instance serves it (needs `dns-01` and `REDIS_URL`). |
| `ACME_CONTACT` | | Email addresses for the ACME account, comma separated. Let's Encrypt uses them to warn you about problems. `mailto:` is added when missing. |
| `ACME_CACHE_DIR` | `acme-cache` | Where the account key and certificates are kept. It must be writable and survive restarts, otherwise every restart asks for a new certificate and you will hit the rate limits. |
| `ACME_DIRECTORY` | `letsencrypt` | `letsencrypt`, `letsencrypt-staging` (for tests: certificates browsers don't trust, much higher limits) or the `https://` URL of another ACME server, such as step-ca. |
| `ACME_CA_FILE` | | PEM file with the CA to trust when talking to a private ACME server. By default the public web roots are used. |

Requirements and limits:

* The certificate authority connects to port 443 of every domain. Ferrum must listen on 443, or a port forward or load
  balancer must send TCP traffic for 443 to it without terminating TLS.
* The first certificate is requested at start-up. Until it arrives, HTTPS connections fail. With Let's Encrypt this
  usually takes a few seconds.
* Let's Encrypt allows 5 certificates for the same set of names per week. Test with `ACME_DIRECTORY=letsencrypt-staging` first.
* In a cluster, see [Clustering](CLUSTERING.md#https-in-a-cluster).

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
| `ACCESS_LOG` | `true` | One line per request with request id, client IP, method, path, status, duration, key name, backend, model, cache status and trace id. |
| `RUST_LOG` | `info` | Log filter, for example `warn` or `info,ferrum::access=off`. |
| `DRAIN_SECS` | `0` | On `SIGTERM`, `/readyz` answers `503` for this long before Ferrum stops accepting connections, so load balancers stop sending traffic first. Use 5 to 10 in Kubernetes. |
| `SHUTDOWN_TIMEOUT_SECS` | `30` | After the drain, time given to requests and streams in progress before they are closed. |
| `RELOAD_INTERVAL_SECS` | `5` | How often the keys file, backend file, routes file and certificate are checked for changes. |

## Tracing (OpenTelemetry)

Tracing is off until an OTLP endpoint is set. Ferrum then exports one span per request and one per backend attempt
over OTLP/HTTP with protobuf or OTLP/gRPC, and sends the W3C `traceparent` header to backends. Metrics can be pushed
over OTLP too. See
[Observability](OBSERVABILITY.md#opentelemetry-traces).

| Variable | Default | Description |
|---|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | | Collector base URL, for example `http://otel-collector:4318`. Spans are sent to `/v1/traces` under it. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | | Full traces URL. Takes precedence over the variable above. |
| `OTEL_EXPORTER_OTLP_HEADERS` | | Extra headers for the collector, for example `authorization=Bearer abc`. |
| `OTEL_SERVICE_NAME` | `ferrum` | `service.name` of the spans. |
| `OTEL_TRACES_SAMPLER_ARG` | `1.0` | Share of new traces that are kept, from `0` to `1`. A request that arrives with a sampled trace context from a trusted proxy is always kept. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` | `http/protobuf` (port 4318) or `grpc` (port 4317). `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` and `..._METRICS_PROTOCOL` set it per signal. |
| `OTEL_TRACES_EXPORTER` | `otlp` | `none` turns traces off while keeping metrics. |
| `OTEL_METRICS_EXPORTER` | `none` | `otlp` pushes the metrics of `/metrics` and an `http.server.request.duration` histogram over OTLP. Off by default so a collector without a metrics pipeline gets nothing unexpected. |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` | | Full metrics URL. Takes precedence over `OTEL_EXPORTER_OTLP_ENDPOINT`. |
| `OTEL_METRIC_EXPORT_INTERVAL` | `60000` | Milliseconds between two metric exports. |
| `OTEL_SDK_DISABLED` | `false` | `true` turns traces and metrics off even when an endpoint is set. |

Other standard `OTEL_EXPORTER_OTLP_*` and `OTEL_BSP_*` variables (timeouts, batch size, export delay) are honoured.
`http/json` is not supported.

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
| `SIGHUP` | Reload the keys file, the backend file, the routes file and the TLS certificate now. |
| `SIGTERM`, `SIGINT` | Drain, then shut down gracefully. |

## Examples

```bash
# Three vLLM nodes, least connections, active health checks, named keys
UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \
LB_STRATEGY=least_conn HEALTH_CHECK_INTERVAL_SECS=5 HEALTH_CHECK_PATH=/health \
API_KEYS_FILE=/etc/ferrum/keys ADMIN_KEYS=$(openssl rand -hex 32) \
./ferrum

# HTTPS without a proxy in front, with your certificate
TLS_CERT_FILE=/etc/ferrum/fullchain.pem TLS_KEY_FILE=/etc/ferrum/privkey.pem \
BIND=0.0.0.0:443 API_KEYS=$(openssl rand -hex 32) ./ferrum

# HTTPS with automatic certificates from Let's Encrypt
ACME_DOMAINS=ai.example.com ACME_CONTACT=ops@example.com ACME_CACHE_DIR=/var/lib/ferrum/acme \
BIND=0.0.0.0:443 API_KEYS=$(openssl rand -hex 32) ./ferrum

# A 70B model on two GPU servers, embeddings on CPU servers, everything else on a small model,
# traces sent to an OpenTelemetry collector
UPSTREAM_URLS=http://small:11434 \
MODEL_ROUTES="llama3.1:70b http://gpu1:8000,http://gpu2:8000; text-embedding-* http://cpu1:8000" \
OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318 \
API_KEYS_FILE=/etc/ferrum/keys ./ferrum

# Local models plus Claude and Gemini, priced in euros, 30 EUR per key per month
UPSTREAM_URLS=http://ollama:11434 \
MODEL_ROUTES="claude-* anthropic+https://api.anthropic.com; gemini-* gemini+https://generativelanguage.googleapis.com" \
ANTHROPIC_API_KEY=sk-ant-... GEMINI_API_KEY=... \
MODEL_PRICES_FILE=/etc/ferrum/prices PRICE_CURRENCY=EUR KEY_SPEND_BUDGET=30/month \
API_KEYS_FILE=/etc/ferrum/keys ./ferrum
```

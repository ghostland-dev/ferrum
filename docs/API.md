# HTTP API reference

Ferrum exposes four groups of routes: the AI gateway (`/v1/*`), admin endpoints, health probes and your static site.
Every response carries the [security headers](#headers-added-to-every-response) and an `x-request-id`.

| Route | Methods | Who can call it | Rate limited | Purpose |
|---|---|---|---|---|
| [`/v1/*`](#v1-ai-gateway) | any | user keys | yes | Proxy to the AI backends |
| [`/healthz`](#healthz) | GET | anyone | no | Liveness |
| [`/readyz`](#readyz) | GET | anyone | no | Readiness |
| [`/metrics`](#metrics) | GET | admin keys (user keys when no admin key exists) | no | Prometheus metrics |
| [`/_ferrum/stats`](#_ferrumstats) | GET | same as `/metrics` | no | JSON statistics |
| [`/_ferrum`](#_ferrum) | GET | anyone (the page holds no data) | no | Dashboard, unless `DASHBOARD=false` |
| [`/*`](#static-files) | GET, HEAD | anyone | no | Files from `PUBLIC_DIR` |

## Authentication

Send the key in either header:

```
Authorization: Bearer <key>
x-api-key: <key>
```

The second form helps with SDKs that only know `x-api-key`.

* Keys are stored as SHA-256 digests. The presented key is hashed, then compared with **every** stored digest in
  constant time (`subtle`), so response timing reveals nothing about the keys.
* Missing or unknown key: `401`, `WWW-Authenticate: Bearer`, body `unauthorized`, `ferrum_unauthorized_total` increases.
* Admin key on `/v1/*`: `403 forbidden: admin keys cannot call /v1`.
* User key on `/metrics` or `/_ferrum/stats` while an admin key exists: `403 forbidden: an admin key is required`.
* No key configured at all: `401` on protected routes, unless `ALLOW_ANONYMOUS=true`.

See [Configuration](CONFIGURATION.md#access-control) for `API_KEYS`, `ADMIN_KEYS` and the keys file.

## `/v1/*`: AI gateway

Any method and any path under `/v1/` is forwarded to a backend, path and query string unchanged:

```
POST /v1/chat/completions?x=1  →  POST {backend}/v1/chat/completions?x=1
```

This works with any backend that speaks an OpenAI-style API: Ollama, vLLM, llama.cpp server, TGI, LocalAI,
LM Studio, SGLang and others. Backends written `anthropic+https://…` or `gemini+https://…` receive
`/v1/chat/completions` translated to their own API instead; see [Translated backends](#translated-backends).

### Processing order

```mermaid
flowchart TD
    req(["Request to /v1/*"]) --> cors{"OPTIONS preflight?"}
    cors -->|yes| pre["Preflight answered<br/>with CORS headers"]
    cors -->|no| auth{"Valid key?"}
    auth -->|no| e401["401"]
    auth -->|yes| quota{"Quota, token budget,<br/>spend budget, IP limit"}
    quota -->|exceeded| e429["429 with Retry-After<br/>and x-ratelimit-scope"]
    quota -->|ok| body{"Body within<br/>MAX_BODY_BYTES?"}
    body -->|no| e413["413"]
    body -->|yes| route{"Model route"}
    route -->|"unknown model, strict"| e404["404"]
    route --> cache{"Cached?"}
    cache -->|hit| hit["200 from cache"]
    cache -->|miss| tr["Translate for anthropic+<br/>and gemini+ backends"]
    tr --> lb["Pick a backend, fail over<br/>until the first byte"]
    lb -->|"none answered"| e502["502, or the last<br/>backend's 502/503/504"]
    lb --> stream["Stream the answer,<br/>count tokens and spend"]
```

The numbered list gives the details of each step:

1. **CORS** preflight answered here when `CORS_ALLOWED_ORIGINS` is set (no key needed for `OPTIONS`).
2. **Timeout**: `REQUEST_TIMEOUT_SECS` (300 s) until the backend's response headers.
3. **Authentication** (above).
4. **Per-key quota**, if the key has one: `429` with `Retry-After: 60` and `x-ratelimit-scope: key`.
5. **Token budget**, if the key has one and has used it up in the current window: `429` with `Retry-After` set to the
   seconds left in the window and `x-ratelimit-scope: tokens`.
6. **Spend budget**, if the key has one and has spent it in the current window: `429` with `Retry-After` set to the
   seconds left in the window and `x-ratelimit-scope: spend`.
7. **Per-IP rate limit**: `429` with `Retry-After: 1` and `x-ratelimit-scope: ip`.
8. **Body** read into memory, up to `MAX_BODY_BYTES`, so it can be replayed on failover.
9. **Model route** chosen from the `model` field of a JSON `POST` body when [model routes](CONFIGURATION.md#routing-by-model-name)
   are set. In strict mode, an unknown model gets `404` here.
10. **Cache** lookup when `CACHE_TTL_SECS` is set.
11. **Translation** of the request for the route's Anthropic and Gemini backends, if any.
12. **Backend selection and failover** inside the route (see [Architecture](ARCHITECTURE.md#life-of-an-ai-request)).
13. **Streaming** of the response (translated back for Anthropic and Gemini), then token counting and spend at its end.

### What is forwarded

| Direction | Forwarded | Never forwarded |
|---|---|---|
| Client to backend | method, path, query, body, `Content-Type`, `Accept`, `x-request-id`, `Authorization: Bearer $UPSTREAM_API_KEY` when set, `traceparent` (Ferrum's own span) when tracing is on. Translated backends get the translated body and their provider key instead | the client's `Authorization` and `x-api-key`, cookies, `X-Forwarded-*`, every other header |
| Backend to client | status code, body (streamed), `Content-Type`, `Cache-Control` | every other header |

Ferrum adds `x-accel-buffering: no` so nginx and similar proxies don't buffer the response, and
`x-ferrum-cache: hit` or `miss` when the cache is on. `GET` and `HEAD` requests are sent without a body.

For a key with a token budget, every answer also carries the OpenAI-style headers below. They describe the budget
before this request; its own tokens are counted when its response ends.

| Header | Example | Meaning |
|---|---|---|
| `x-ratelimit-limit-tokens` | `2000000` | tokens allowed per window |
| `x-ratelimit-remaining-tokens` | `1250000` | tokens left in the current window |
| `x-ratelimit-reset-tokens` | `86399s` | seconds until the window ends (UTC hour, day, Monday-based week or calendar month) |

### Status codes

| Code | Cause | Body |
|---|---|---|
| any | the backend's own answer, passed through | backend body |
| `401` | missing or unknown key | `unauthorized` |
| `403` | key with the wrong role | `forbidden: …` |
| `400` | the request can't be translated for the route's Anthropic or Gemini backends | OpenAI-style JSON error, code `translation_failed` |
| `404` | `MODEL_ROUTES_STRICT=true` and no route matches the requested model | OpenAI-style JSON error, code `model_not_found` |
| `404` | an endpoint other than `/v1/chat/completions` on a route with only Anthropic or Gemini backends | OpenAI-style JSON error, code `unsupported_endpoint` |
| `408` | no response headers within `REQUEST_TIMEOUT_SECS` | empty |
| `413` | body larger than `MAX_BODY_BYTES` | `payload too large` or `length limit exceeded` |
| `429` | per-key quota or per-IP limit (see `x-ratelimit-scope`) | `rate limited…` |
| `429` | token budget of the key used up (`x-ratelimit-scope: tokens`) | OpenAI-style JSON error, code `token_budget_exceeded` |
| `429` | spend budget of the key used up (`x-ratelimit-scope: spend`) | OpenAI-style JSON error, code `spend_budget_exceeded` |
| `502` | no backend could be reached | `upstream unavailable` |
| `502`, `503`, `504` | returned by the **last** backend tried | backend body |
| `503` | `MAX_CONCURRENCY` reached, or Redis down with `REDIS_FAIL_OPEN=false` | empty or `rate limiter unavailable` |

A `502`, `503` or `504` from a backend that is not the last candidate never reaches the client: Ferrum pauses that
backend and tries the next one.

### Streaming

The response body is relayed chunk by chunk as the backend produces it. Server-sent events (`text/event-stream`) are
never compressed and never cached, so each token is flushed immediately. Failover only happens before the response
starts. If a backend dies in the middle of a stream, the client's connection ends and the request is not replayed,
because the client already received part of the answer. Ferrum never cuts a stream on its own; only
`UPSTREAM_READ_TIMEOUT_SECS` of silence from the backend ends it.

### Token budget used up

```json
{"error":{"message":"token budget of this API key used up: 2000417 tokens used, 2000000 allowed per month","type":"tokens","code":"token_budget_exceeded"}}
```

OpenAI SDKs treat it like their own token limit and retry after `Retry-After`, which can be long; set a retry limit in
your client if waiting until the next window is not wanted.

### Spend budget used up

```json
{"error":{"message":"spend budget of this API key used up: 20.0132 USD spent, 20 USD allowed per month","type":"insufficient_quota","code":"spend_budget_exceeded"}}
```

The type is OpenAI's `insufficient_quota`, which SDKs report as a quota error instead of retrying.

### Translated backends

For a backend written `anthropic+https://api.anthropic.com` or `gemini+https://generativelanguage.googleapis.com`,
`POST /v1/chat/completions` is translated:

| | Anthropic | Gemini |
|---|---|---|
| Request sent to | `POST /v1/messages` | `POST /v1beta/models/{model}:generateContent`, or `:streamGenerateContent?alt=sse` |
| Credentials | `x-api-key: $ANTHROPIC_API_KEY`, `anthropic-version: 2023-06-01` | `x-goog-api-key: $GEMINI_API_KEY` |
| Answer | `chat.completion`, or `chat.completion.chunk` events and `data: [DONE]` | same |
| Errors | provider status, OpenAI error shape | same |

The client sends and receives the OpenAI format only. The full list of translated fields is in
[Configuration](CONFIGURATION.md#anthropic-and-gemini-backends). Other endpoints skip these backends.

### Unknown model in strict mode

```json
{"error":{"message":"model \"gpt-x\" is not served here","type":"invalid_request_error","code":"model_not_found"}}
```

The format matches what OpenAI SDKs expect, so they raise a "not found" error with that message.

### Example

```bash
curl -N http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer $KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello"}]}'
```

## `/healthz`

Always `200 ok` while the process serves requests. It never contacts the backends. Use it for liveness.
`ferrum --healthcheck` calls it locally and exits with `0` or `1`.

## `/readyz`

| Situation | Answer |
|---|---|
| The instance is draining after `SIGTERM` | `503 draining` |
| Active health checks on, at least one backend healthy | `200 ready` |
| Active health checks on, no backend healthy | `503 no backend available` |
| Health checks off: one backend answers `GET {backend}` within `HEALTH_CHECK_TIMEOUT_SECS` | `200 ready` |
| Health checks off: none answers | `503 no backend reachable` |

Any HTTP status from a backend counts as reachable in the last two cases. Use `/readyz` for readiness probes.

## `/metrics`

Prometheus text format (`text/plain; version=0.0.4`). See [Observability](OBSERVABILITY.md) for every metric.

## `/_ferrum/stats`

The same data as JSON, sent with `Cache-Control: no-store`:

```json
{
  "version": "0.6.0",
  "instance": "a1b2c3",
  "uptime_secs": 3600,
  "draining": false,
  "requests": 1042,
  "in_flight": 2,
  "active_streams": 5,
  "proxied": 880,
  "upstream_errors": 3,
  "failovers": 3,
  "rate_limited": 12,
  "unauthorized": 5,
  "cache_hits": 40,
  "cache_misses": 61,
  "shared_limits": true,
  "tracing": true,
  "prompt_tokens": 182340,
  "completion_tokens": 51022,
  "spend": 4.21734,
  "currency": "USD",
  "unpriced": 0,
  "backends": [
    { "url": "http://gpu1:8000", "up": false, "active": 0, "requests": 410, "errors": 3, "ttfb_p50": 0.25, "ttfb_p95": 1,
      "prompt_tokens": 90120, "completion_tokens": 24800, "provider": "openai" },
    { "url": "http://gpu2:8000", "up": true, "active": 5, "requests": 470, "errors": 0, "ttfb_p50": 0.25, "ttfb_p95": 0.5,
      "prompt_tokens": 92220, "completion_tokens": 26222, "provider": "openai" }
  ],
  "routes": [
    { "name": "default", "requests": 880, "prompt_tokens": 182340, "completion_tokens": 51022, "spend": 4.21734,
      "backends": ["http://gpu1:8000", "http://gpu2:8000"] }
  ],
  "keys": [
    { "name": "alice", "requests": 300, "rate_limited": 2, "budget_exceeded": 0, "prompt_tokens": 61200, "completion_tokens": 17400,
      "spend": 1.0446, "spend_exceeded": 0 }
  ]
}
```

`ttfb_p50` and `ttfb_p95` are seconds until the backend's response headers, rounded up to the histogram bucket.
They are `null` before the first request. `routes` always contains `default` (the `UPSTREAM_URLS` pool) first, then one
entry per model route. Token counts are those reported by the backends (see
[Token usage](OBSERVABILITY.md#token-usage)); the top-level totals are the sum over routes. `spend` is in `currency`,
from `MODEL_PRICES` (`0` without prices); `unpriced` counts answers whose model has no price. `provider` is `openai`,
`anthropic` or `gemini`.

## `/_ferrum/usage`

Token usage and spend per user key, for billing and budgets. Admin keys only, sent with `Cache-Control: no-store`. With
`REDIS_URL`, the numbers are the totals of the whole cluster since the counters were created in Redis (`"scope": "cluster"`);
otherwise they are those of this instance since it started (`"scope": "instance"`). If Redis can't be reached, the
local numbers are returned with `"scope": "instance"`.

```json
{
  "scope": "cluster",
  "currency": "USD",
  "keys": [
    { "name": "alice", "prompt_tokens": 1712004, "completion_tokens": 288413, "spend": 9.4625,
      "budget": { "tokens": 2000000, "period": "month", "used": 2000417, "remaining": 0, "resets_at": 1798761600 },
      "spend_budget": { "amount": 20, "period": "month", "used": 9.4625, "remaining": 10.5375, "resets_at": 1798761600 } },
    { "name": "ci-pipeline", "prompt_tokens": 51200, "completion_tokens": 9100, "spend": 0, "budget": null, "spend_budget": null }
  ]
}
```

`used` counts the current window only; `resets_at` is a Unix time in seconds. `prompt_tokens`, `completion_tokens` and
`spend` never reset. Amounts are decimal numbers in `currency`. In Redis the totals live in the hash
`{REDIS_PREFIX}usage:{name}` (fields `prompt`, `completion`, and `spend` in 10⁻⁹ of the currency); delete that key to
start over.

## `/_ferrum`

The dashboard page. It contains no data: you paste a key in the page and it polls `/_ferrum/stats` every 2 seconds.
The key stays in the tab's `sessionStorage`. Its assets are embedded in the binary and cached for one hour:
`/_ferrum/dashboard.js`, `/_ferrum/logo.svg`, `/_ferrum/logo-wordmark.svg`.

## Static files

Every other path is served from `PUBLIC_DIR`:

* If `file.br` or `file.gz` exists next to `file` and the client accepts it, the precompressed file is sent.
* Otherwise text responses are compressed on the fly (zstd, brotli, gzip or deflate, following `Accept-Encoding`).
* Conditional requests use `Last-Modified` and `If-Modified-Since` (no `ETag`), and `Range` requests are supported.
* Methods other than `GET` and `HEAD` get `405 Method Not Allowed`.
* Unknown paths return `PUBLIC_DIR/index.html`, so client-side routers work.

## Headers added to every response

| Header | Value |
|---|---|
| `Content-Security-Policy` | `CONTENT_SECURITY_POLICY`, strict by default |
| `Strict-Transport-Security` | `max-age=HSTS_MAX_AGE; includeSubDomains` (2 years by default) |
| `X-Frame-Options` | `DENY` |
| `X-Content-Type-Options` | `nosniff` |
| `Referrer-Policy` | `no-referrer` |
| `Cross-Origin-Opener-Policy` | `same-origin` |
| `Permissions-Policy` | `camera=(), microphone=(), geolocation=()` |
| `x-request-id` | The incoming id when `TRUST_PROXY=true` and it is valid (up to 128 characters among letters, digits, `-_.:`), otherwise `<instance>-<ms>-<counter>` in hexadecimal |

## Timeouts

| What | Default | Variable |
|---|---|---|
| `/v1/*` until response headers | 300 s, then `408` | `REQUEST_TIMEOUT_SECS` |
| Connecting to a backend | 5 s, then failover | `UPSTREAM_CONNECT_TIMEOUT_SECS` |
| Silence between two chunks of a response | 300 s | `UPSTREAM_READ_TIMEOUT_SECS` |
| One health check or readiness probe | 2 s | `HEALTH_CHECK_TIMEOUT_SECS` |
| Redis operation | 250 ms, then fallback | fixed |
| Idle connections to backends kept in the pool | 60 s | fixed |
| Requests in progress at shutdown | 30 s | `SHUTDOWN_TIMEOUT_SECS` |

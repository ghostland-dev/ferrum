# HTTP API reference

Ferrum exposes four groups of routes: the AI gateway (`/v1/*`), admin endpoints, health probes and your static site.
Every response, whatever the route, carries the [security headers](#headers-added-to-every-response) and an `x-request-id`.

| Route | Methods | Auth | Rate limited | Purpose |
|---|---|---|---|---|
| [`/v1/*`](#v1-ai-gateway) | any | API key | yes | Proxy to the AI backends |
| [`/healthz`](#healthz) | GET | — | no | Liveness |
| [`/readyz`](#readyz) | GET | — | no | Readiness |
| [`/metrics`](#metrics) | GET | API key | no | Prometheus metrics |
| [`/_ferrum/stats`](#_ferrumstats) | GET | API key | no | JSON statistics |
| [`/_ferrum`](#_ferrum) | GET | — | no | Dashboard page and its assets |
| [`/*`](#static-files) | GET, HEAD | — | no | Files from `PUBLIC_DIR` |

## Authentication

When `API_KEYS` is set, protected routes need:

```
Authorization: Bearer <one of API_KEYS>
```

* The scheme is case-sensitive and must be `Bearer ` followed by the key.
* The token is compared against **every** configured key in constant time (`subtle::ConstantTimeEq`), without stopping at the first match.
* On failure Ferrum answers `401` with `WWW-Authenticate: Bearer` and the body `unauthorized`, and increments `ferrum_unauthorized_total`.
* When `API_KEYS` is empty, no key is required and a warning is logged at start-up.

## `/v1/*`: AI gateway

Any method and any path under `/v1/` is forwarded to a backend, path and query string unchanged:

```
POST /v1/chat/completions?x=1  →  POST {backend}/v1/chat/completions?x=1
```

This makes Ferrum compatible with any backend that speaks an OpenAI-style API: Ollama, vLLM, llama.cpp server, TGI, LocalAI, LM Studio and others.

### Processing order

1. **Timeout**: 300 s until the backend's response headers arrive (see [Timeouts](#timeouts)).
2. **Authentication** (above).
3. **Rate limit**: token bucket per client IP, `RATE_LIMIT_RPS` per second with a burst of the same size. Over the limit: `429`, `Retry-After: 1`, body `rate limited`.
4. **Body**: read into memory, up to `MAX_BODY_BYTES`. Larger: `413`, body `payload too large`.
5. **Backend selection and failover** (see [Architecture](ARCHITECTURE.md#life-of-an-ai-request)).
6. **Streaming** of the response.

### What is forwarded

| Direction | Forwarded | Never forwarded |
|---|---|---|
| Client → backend | method, path, query, body, `Content-Type`, `Accept`, `Authorization: Bearer $UPSTREAM_API_KEY` if set | the client's `Authorization`, cookies, `X-Forwarded-*`, every other header |
| Backend → client | status code, body (streamed), `Content-Type`, `Cache-Control` | every other header |

Ferrum adds `x-accel-buffering: no` to every proxied response so that nginx and similar proxies don't buffer it.
`GET` and `HEAD` requests are sent without a body.

### Status codes

| Code | Source | Body |
|---|---|---|
| any | the backend's own answer, passed through | backend body |
| `401` | missing or wrong API key | `unauthorized` |
| `408` | no response headers within 300 s | empty |
| `413` | body larger than `MAX_BODY_BYTES` | `payload too large` or `length limit exceeded` |
| `429` | rate limit exceeded | `rate limited` |
| `502` | every backend failed to connect | `upstream unavailable` |
| `502/503/504` | returned by the **last** candidate backend | backend body |
| `503` | `MAX_CONCURRENCY` reached (load shedding) | empty |

A `502`, `503` or `504` from a backend that is *not* the last candidate never reaches the client: Ferrum pauses that backend and tries the next one.

### Streaming

The response body is relayed chunk by chunk as the backend produces it. Ferrum never waits for the full answer,
and server-sent events (`text/event-stream`) are **not compressed**, so each token is flushed immediately.
Failover only happens before the response starts; if a backend dies in the middle of a stream, the client's connection ends and
the request is not replayed (the client already received part of the answer).

### Example

```bash
curl -N http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer $KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello"}]}'
```

## `/healthz`

Always `200 ok` while the process is serving requests. Use it as a liveness probe. It never contacts the backends.
`ferrum --healthcheck` calls this route over `127.0.0.1:<BIND port>` and exits with `0` or `1`.

## `/readyz`

Sends `GET {backend}` (the base URL) to each backend in order, with a 2 s timeout, and returns:

* `200` as soon as one backend returns **any** HTTP response (even a 404: the server is up);
* `503` if none answered.

Use it as a readiness probe so traffic only arrives once a model server is reachable.

## `/metrics`

Prometheus text format (`text/plain; version=0.0.4`). Requires the API key. See [Observability](OBSERVABILITY.md) for the list of metrics.

## `/_ferrum/stats`

The same counters as JSON. Requires the API key. Sent with `Cache-Control: no-store`.

```json
{
  "version": "0.2.0",
  "uptime_secs": 3600,
  "requests": 1042,
  "in_flight": 2,
  "proxied": 880,
  "upstream_errors": 3,
  "failovers": 3,
  "rate_limited": 12,
  "unauthorized": 5,
  "backends": [
    { "url": "http://gpu1:8000", "up": false },
    { "url": "http://gpu2:8000", "up": true }
  ]
}
```

`up` is `false` while a backend is paused after a failure.

## `/_ferrum`

The dashboard page. It is public but contains no data: the page asks for a key and then polls `/_ferrum/stats` every 2 s.
The key stays in the tab's `sessionStorage`.

Assets embedded in the binary (cached for one hour):

| Path | Type |
|---|---|
| `/_ferrum/dashboard.js` | `text/javascript` |
| `/_ferrum/logo.svg` | `image/svg+xml` |
| `/_ferrum/logo-wordmark.svg` | `image/svg+xml` |

## Static files

Every other path is served from `PUBLIC_DIR`:

* If `file.br` or `file.gz` exists next to `file` and the client accepts it, the precompressed file is sent.
* Otherwise text responses are compressed on the fly (zstd, brotli, gzip or deflate, depending on `Accept-Encoding`).
* Conditional requests use `Last-Modified` / `If-Modified-Since` (no `ETag`), and `Range` requests are supported.
* Methods other than `GET` and `HEAD` get `405 Method Not Allowed`.
* Unknown paths return `PUBLIC_DIR/index.html` so client-side routers (React Router, Vue Router…) work.

## Headers added to every response

| Header | Value |
|---|---|
| `Content-Security-Policy` | `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'` |
| `Strict-Transport-Security` | `max-age=63072000; includeSubDomains` |
| `X-Frame-Options` | `DENY` |
| `X-Content-Type-Options` | `nosniff` |
| `Referrer-Policy` | `no-referrer` |
| `Cross-Origin-Opener-Policy` | `same-origin` |
| `Permissions-Policy` | `camera=(), microphone=(), geolocation=()` |
| `x-request-id` | `<ms since start, hex>-<counter, hex>`, e.g. `1a2b3c-2f` |

The CSP also applies to your static site. If it loads scripts, fonts or images from other origins, change the policy in `src/main.rs` (`security_headers`).

## Timeouts

| What | Limit | Configurable |
|---|---|---|
| `/v1/*` until response headers | 300 s, then `408` | in code |
| Connecting to a backend | 5 s, then failover | in code |
| Readiness check per backend | 2 s | in code |
| Idle backend connections kept in the pool | 60 s | in code |
| Streamed response body | **no limit** from Ferrum | — |

Long generations are not cut: once headers are received, the body can stream for as long as the backend keeps sending.

# Architecture

## Overview

Ferrum is one process built on `tokio`, `hyper` and `axum`. It listens on one port (HTTP, or HTTPS with HTTP/2 when a
certificate file or automatic certificates are configured) and routes each request to one of four places: health probes, admin endpoints, the AI
gateway or the static files.

```mermaid
flowchart TB
    client(["Client"]) -->|"HTTP/1.1 or HTTP/2, optional TLS"| edge
    acme["ACME server"] -. "certificates (optional)" .-> edge

    subgraph ferrum ["Ferrum, one process"]
        edge["Compression, body limit, concurrency cap, load shedding<br/>security headers, request id, access log"]
        edge --> probes["/healthz /readyz /_ferrum<br/>public"]
        edge --> admin["/metrics /_ferrum/stats<br/>/_ferrum/usage<br/>admin key"]
        edge --> gw["/v1/*<br/>user key"]
        edge --> files["Static files<br/>SPA fallback"]
        gw --> guard["CORS, timeout, key auth, quota,<br/>token and spend budgets, IP limit"]
        guard --> pick["Model route, cache,<br/>translation for anthropic+ and gemini+"]
        pick --> lb["Backend selection, failover,<br/>streaming, tokens and spend"]
    end

    lb --> r1[("Route default<br/>vLLM, Ollama")]
    lb --> r2[("Route llama3*")]
    lb --> r3[("Route claude-*<br/>Anthropic API")]

    cfg[/"Keys, backends, routes,<br/>prices, certificate"/] -. "reloaded live" .-> ferrum
    ferrum <-. "limits, budgets, usage,<br/>certificates (optional)" .-> redis[("Redis")]
    ferrum -. "traces, metrics (optional)" .-> otel["OTLP collector"]
```

Authentication runs before rate limiting, so requests without a valid key never consume the limits of real users.
They are counted separately in `ferrum_unauthorized_total`.

## Source layout

| File | Responsibility |
|---|---|
| `src/main.rs` | Command line, start-up, live reload (file watching and `SIGHUP`), HTTPS and automatic certificates, graceful drain and shutdown |
| `src/config.rs` | Reads and validates every environment variable, collecting all errors at once |
| `src/app.rs` | Shared state, middlewares (request id, access log, auth, limits, security headers), admin endpoints, router |
| `src/proxy.rs` | `/v1/*`: model route choice, cache lookup, translation, backend selection, failover, streaming with per-backend tracking, spend, upstream spans |
| `src/translate.rs` | OpenAI chat format to and from the Anthropic Messages and Gemini APIs: requests, answers, event streams and errors |
| `src/pricing.rs` | Price table (`MODEL_PRICES`), cost of an answer in integer nanos of the currency, decimal parsing and formatting |
| `src/backends.rs` | Backend pool and model routes, round-robin and least-connections, passive pausing, active health checks, live reload |
| `src/usage.rs` | Reads token usage from the end of backend responses (OpenAI, Ollama and Anthropic formats) |
| `src/telemetry.rs` | Log output, OpenTelemetry tracer and meter (OTLP over HTTP or gRPC), W3C trace context in and out |
| `src/budget.rs` | Token and spend budget parsing and UTC windows (hour, day, week, calendar month) |
| `src/certs.rs` | DNS-01 certificates: ordering, TXT records through Cloudflare or a hook, storage in a folder or Redis with a lock, renewal |
| `src/keys.rs` | Key parsing, hashing, constant-time verification, roles, per-key quotas, counters kept across reloads |
| `src/limits.rs` | Per-IP and per-key limits, token and spend budgets and usage totals, local or shared through Redis, fail-open or fail-closed |
| `src/cache.rs` | Optional response cache, scoped per key, with expiry and eviction |
| `src/metrics.rs` | Lock-free counters and histograms, Prometheus and JSON formatting |

## Life of an AI request

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant F as Ferrum
    participant R as Redis (optional)
    participant B1 as Backend 1
    participant B2 as Backend 2
    C->>F: POST /v1/chat/completions
    F->>F: key auth (SHA-256, constant time)
    F->>R: quota, token and spend budgets, IP limit
    R-->>F: counters
    F->>F: body, model route, cache, translation
    F->>B1: request
    B1-->>F: 503 or connection error
    Note over F,B1: Backend 1 paused for BACKEND_COOLDOWN_SECS
    F->>B2: same request, replayed
    B2-->>F: 200, response headers
    F-->>C: chunks relayed as they arrive
    B2-->>F: last chunk, with usage
    F-->>C: end of stream
    F->>F: tokens and spend added to key, backend and route
    F--)R: tokens and spend added to the cluster totals
```

Failover can only happen before step 10: once the first byte has reached the client, the request is never replayed.

1. **Request id**: taken from `x-request-id` if `TRUST_PROXY=true` and valid, otherwise generated with a per-instance prefix.
2. **Authentication**: the key from `Authorization: Bearer` or `x-api-key` is hashed with SHA-256 and compared in constant time
   with every stored digest. The role must be `user`.
3. **Per-key quota** (if the key has `rpm`), then **token budget** and **spend budget** (if the key has them), then
   **per-IP rate limit**.
   Local counters, or one Redis round trip each when `REDIS_URL` is set.
4. **Body** read into memory (up to `MAX_BODY_BYTES`), which makes the request replayable.
5. **Model route**: when routes are configured, the top-level `model` field of a JSON body picks the backend pool: exact
   name, then longest prefix, then the default pool. In strict mode an unknown model is answered `404`.
6. **Cache**: with `CACHE_TTL_SECS`, a hit is answered immediately.
7. **Translation**: if the pool has Anthropic or Gemini backends, the request is translated once per provider. A request
   that can't be translated is answered `400`; an endpoint other than chat completions leaves those backends out.
8. **Backend order** inside the chosen pool: available backends first, then paused ones as a last resort. Within each
   group, round-robin rotation, or fewest requests in progress with `least_conn`.
9. **Forwarding** with a header allow-list (`Content-Type`, `Accept`, `x-request-id`, and `traceparent` when tracing).
   The client's credentials are never forwarded.
10. **Failover**: a connection error, or a 502, 503 or 504, pauses the backend for `BACKEND_COOLDOWN_SECS` and the next one is
   tried. The last candidate's answer is returned as is.
11. **Streaming**: as soon as headers arrive, the body is relayed chunk by chunk with `x-accel-buffering: no` (Anthropic
   and Gemini event streams are translated to OpenAI chunks on the way; their non-streamed answers and errors are read
   whole and translated). A wrapper around the
   stream keeps `ferrum_active_streams` and the backend's active count accurate until the last byte or the client's disconnect,
   records the full response time, and fills the cache when the answer is cacheable. It also keeps the last 16 KiB of a
   successful response; when the stream ends, the token usage found there is added to the key, backend and route, to
   the key's budget window (and to Redis in the background), and to the upstream span, which closes at that moment.
   With a price table, the tokens are priced for the request's model and the cost is added the same way, to the key,
   the route and the key's spend window.

## Backend health

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Available
    Available --> Paused: request fails, or 502, 503, 504
    Available --> Paused: active probe fails
    Paused --> Available: active probe succeeds
    Paused --> Available: cooldown ends (passive only)
    note right of Paused
        still tried after every
        available backend
    end note
```

Two mechanisms work together:

* **Passive**: a real request that fails pauses the backend for the cooldown. No extra traffic, reacts within one request.
* **Active** (`HEALTH_CHECK_INTERVAL_SECS`): every backend is probed at the interval. A failed probe pauses it until a later
  probe succeeds; a successful probe makes it available at once, even before its cooldown ends.

A paused backend is still tried after all available ones, so a wrong health check path can slow things down but never
blocks traffic completely.

Health is tracked per backend, not per route: a server listed in two routes is probed once, and a failure seen through
one route pauses it for the other too.

## Live reload

```mermaid
flowchart LR
    trig["File modified<br/>or SIGHUP"] --> parse["Parse and validate<br/>the whole file"]
    parse -->|valid| swap["Atomic swap (arc-swap):<br/>new requests use it"]
    parse -->|"any error"| keep["Previous version stays,<br/>error logged and counted"]
    swap --> state["Counters, health and limiters<br/>kept by name or URL"]
```

A background task watches the keys file, the backend file, the routes file and the TLS certificate (modification time, every
`RELOAD_INTERVAL_SECS`) and also reacts to `SIGHUP`. Each file is parsed and validated completely, then swapped in with a single
atomic pointer store (`arc-swap`). Requests in progress keep the version they started with. A file with an error is refused and
the previous version stays active. When backends or routes change, backends whose URL is unchanged keep their health,
active requests and counters, so a reload never resets the dashboard or confuses `least_conn`.

Automatic certificates are renewed by a separate task that comes with the ACME client. Certificates are requested when
they are missing or close to expiry, stored in `ACME_CACHE_DIR`, and swapped in for new connections without a restart.

## Data model

What the configuration describes, and what each answer is counted against:

```mermaid
erDiagram
    API_KEY {
        string name "label in metrics and logs"
        sha256 digest "the key is never stored"
        enum role "user or admin"
        int rpm "requests per minute, 0 = none"
    }
    TOKEN_BUDGET {
        int tokens
        enum period "hour, day, week, month"
    }
    SPEND_BUDGET {
        decimal amount "in PRICE_CURRENCY"
        enum period "hour, day, week, month"
    }
    ROUTE {
        string pattern "exact name or prefix*"
    }
    BACKEND {
        string url
        enum provider "openai, anthropic, gemini"
    }
    PRICE {
        string pattern "exact name or prefix*"
        decimal input "per million tokens"
        decimal output "per million tokens"
    }
    ANSWER {
        string model
        int prompt_tokens
        int completion_tokens
        decimal cost
    }
    API_KEY ||--o| TOKEN_BUDGET : "tokens="
    API_KEY ||--o| SPEND_BUDGET : "spend="
    ROUTE }o--|{ BACKEND : "sends to"
    API_KEY ||--o{ ANSWER : "is charged for"
    ROUTE ||--o{ ANSWER : counts
    BACKEND ||--o{ ANSWER : serves
    PRICE |o--o{ ANSWER : prices
```

A backend listed in several routes is a single backend, and the route named `default` is `UPSTREAM_URLS`.

## Design choices

* **Lock-free hot path**: counters, histograms, backend state and the current key and backend lists are atomics or
  `arc-swap` pointers. The only mutex guards the optional cache.
* **Few dependencies, no OpenSSL**: TLS uses rustls with the aws-lc-rs provider (post-quantum key exchange preferred).
  Metrics and JSON output are formatted by hand; `serde_json` is only used to read the `model` field.
* **Keys are never kept in clear**: only SHA-256 digests are held in memory, and the keys file can hold digests only.
  Logs and metrics use key names.
* **Secure defaults**: no key means no access (unless `ALLOW_ANONYMOUS=true`), strict CSP, HSTS, `X-Frame-Options: DENY`,
  keys of at least 16 characters.
* **Dependency-free dashboard**: HTML, JS and SVG embedded with `include_str!`, script in a separate file so the CSP needs no
  `unsafe-inline` for scripts, DOM built with `textContent` only.
* **Built-in `--healthcheck`**: allows distroless images with no shell and no curl.
* **Tracing costs nothing when off**: without an OTLP endpoint no span is created at all. When on, spans are batched and
  exported by a background thread, never on the request path.

## Limits

* Fixed Redis windows allow up to twice the limit across a window boundary.
* The cache lives in each instance's memory.
* `/v1/*` request bodies are held in memory, so very large uploads are not a good fit.
* Translation covers the OpenAI chat API to Anthropic and Gemini only; other endpoints and other providers need an
  OpenAI-compatible backend.
* Spend uses the prices you configure, for input and output tokens; provider discounts (cached input, batch) are not
  applied.
* Token counts come from the backends. Ferrum doesn't tokenize, so a backend that doesn't report usage isn't counted.
* Token and spend budgets are checked before a request and charged after it, so they can be exceeded by the requests in
  flight.
* DNS-01 talks to Cloudflare directly; other DNS providers go through a hook program.

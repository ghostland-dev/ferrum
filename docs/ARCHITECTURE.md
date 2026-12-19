# Architecture

## Overview

Ferrum is one process built on `tokio`, `hyper` and `axum`. It listens on one port (HTTP, or HTTPS with HTTP/2 when a
certificate is configured) and routes each request to one of four places: health probes, admin endpoints, the AI
gateway or the static files.

```
                       ┌──────────────────────────── Ferrum ─────────────────────────────┐
 client ──HTTP(S)──►   │ compression, body limit, concurrency cap, load shedding          │
                       │ security headers, request id, access log, latency histogram      │
                       │   ├─ /healthz /readyz /_ferrum                         (public)   │
                       │   ├─ /metrics /_ferrum/stats ─► admin auth                         │
                       │   ├─ /v1/*  ─► CORS ─► timeout ─► key auth ─► quota ─► IP limit    │──► backend A
                       │   │          ─► cache ─► backend selection ─► streaming proxy    │──► backend B
                       │   └─ everything else ─► static files + SPA fallback               │
                       └──────────────────────────────────────────────────────────────────┘
                              ▲ keys file, backend file, TLS certificate (reloaded live)
                              ▼ Redis (optional): shared rate limits and quotas
```

Authentication runs before rate limiting, so requests without a valid key never consume the limits of real users.
They are counted separately in `ferrum_unauthorized_total`.

## Source layout

| File | Responsibility |
|---|---|
| `src/main.rs` | Command line, start-up, live reload (file watching and `SIGHUP`), HTTPS, graceful drain and shutdown |
| `src/config.rs` | Reads and validates every environment variable, collecting all errors at once |
| `src/app.rs` | Shared state, middlewares (request id, access log, auth, limits, security headers), admin endpoints, router |
| `src/proxy.rs` | `/v1/*`: cache lookup, backend selection, failover, streaming with per-backend tracking |
| `src/backends.rs` | Backend pool, round-robin and least-connections, passive pausing, active health checks, live list reload |
| `src/keys.rs` | Key parsing, hashing, constant-time verification, roles, per-key quotas, counters kept across reloads |
| `src/limits.rs` | Per-IP and per-key limits, local token buckets or shared Redis windows, fail-open or fail-closed |
| `src/cache.rs` | Optional response cache, scoped per key, with expiry and eviction |
| `src/metrics.rs` | Lock-free counters and histograms, Prometheus and JSON formatting |

## Life of an AI request

1. **Request id**: taken from `x-request-id` if `TRUST_PROXY=true` and valid, otherwise generated with a per-instance prefix.
2. **Authentication**: the key from `Authorization: Bearer` or `x-api-key` is hashed with SHA-256 and compared in constant time
   with every stored digest. The role must be `user`.
3. **Per-key quota** (if the key has `rpm`), then **per-IP rate limit**. Local token buckets, or one atomic Redis `INCR` each
   when `REDIS_URL` is set.
4. **Body** read into memory (up to `MAX_BODY_BYTES`), which makes the request replayable.
5. **Cache**: with `CACHE_TTL_SECS`, a hit is answered immediately.
6. **Backend order**: available backends first, then paused ones as a last resort. Within each group, round-robin
   rotation, or fewest requests in progress with `least_conn`.
7. **Forwarding** with a header allow-list (`Content-Type`, `Accept`, `x-request-id`). The client's credentials are never forwarded.
8. **Failover**: a connection error, or a 502, 503 or 504, pauses the backend for `BACKEND_COOLDOWN_SECS` and the next one is
   tried. The last candidate's answer is returned as is.
9. **Streaming**: as soon as headers arrive, the body is relayed chunk by chunk with `x-accel-buffering: no`. A wrapper around the
   stream keeps `ferrum_active_streams` and the backend's active count accurate until the last byte or the client's disconnect,
   records the full response time, and fills the cache when the answer is cacheable.

## Backend health

Two mechanisms work together:

* **Passive**: a real request that fails pauses the backend for the cooldown. No extra traffic, reacts within one request.
* **Active** (`HEALTH_CHECK_INTERVAL_SECS`): every backend is probed at the interval. A failed probe pauses it until a later
  probe succeeds; a successful probe makes it available at once, even before its cooldown ends.

A paused backend is still tried after all available ones, so a wrong health check path can slow things down but never
blocks traffic completely.

## Live reload

A background task watches the keys file, the backend file and the TLS certificate (modification time, every
`RELOAD_INTERVAL_SECS`) and also reacts to `SIGHUP`. Each file is parsed and validated completely, then swapped in with a single
atomic pointer store (`arc-swap`). Requests in progress keep the version they started with. A file with an error is refused and
the previous version stays active.

## Design choices

* **Lock-free hot path**: counters, histograms, backend state and the current key and backend lists are atomics or
  `arc-swap` pointers. The only mutex guards the optional cache.
* **Few dependencies, no OpenSSL**: TLS uses rustls with the aws-lc-rs provider (post-quantum key exchange preferred).
  Metrics and JSON are formatted by hand.
* **Keys are never kept in clear**: only SHA-256 digests are held in memory, and the keys file can hold digests only.
  Logs and metrics use key names.
* **Secure defaults**: no key means no access (unless `ALLOW_ANONYMOUS=true`), strict CSP, HSTS, `X-Frame-Options: DENY`,
  keys of at least 16 characters.
* **Dependency-free dashboard**: HTML, JS and SVG embedded with `include_str!`, script in a separate file so the CSP needs no
  `unsafe-inline` for scripts, DOM built with `textContent` only.
* **Built-in `--healthcheck`**: allows distroless images with no shell and no curl.

## Limits

* Fixed Redis windows allow up to twice the limit across a window boundary.
* The cache lives in each instance's memory.
* `/v1/*` request bodies are held in memory, so very large uploads are not a good fit.
* Ferrum forwards requests as they are; it doesn't translate between provider APIs.

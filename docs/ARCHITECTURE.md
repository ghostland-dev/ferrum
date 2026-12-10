# Architecture

## Middleware stack

Layers are applied from the outside in:

```
Request ─► Compression ─► Body limit ─► Concurrency cap ─► Load shedding (503)
        ─► Trace (logs) ─► Security headers ─► Tracking (counters, x-request-id)
        ─► Router
              ├─ /healthz /readyz /_ferrum/*           (public)
              ├─ /metrics /_ferrum/stats               ─► Auth ─► handler
              ├─ /v1/*   ─► Timeout 300 s ─► Auth ─► Rate limit ─► Proxy
              └─ fallback ─► static files (+ SPA fallback)
```

On `/v1/*`, authentication runs **before** rate limiting: an attacker without a key does not use up
rate-limit credit that belongs to other clients, and their attempts are counted in
`ferrum_unauthorized_total`.

## Life of an AI request

1. Bearer authentication (constant-time comparison against every key).
2. Per-IP rate limiting (`governor` token bucket, purged every 60 s).
3. The body is read into memory (≤ `MAX_BODY_BYTES`), which makes the request **replayable**.
4. Backend selection: round-robin; paused backends are sorted last.
5. The request is sent with a header allow-list (`Content-Type`, `Accept`). The client's `Authorization` is never forwarded.
6. **Failover**: a connection error or a 502/503/504 status pauses the backend and the next one is tried. The last candidate returns its response as is.
7. As soon as the response headers arrive, the body is relayed **as a stream** (`Body::from_stream`): nothing is buffered, and `x-accel-buffering: no` is added for intermediate proxies.

## Design choices

* **One file, few dependencies**: `axum` / `tokio` / `tower-http` / `reqwest` (rustls, no OpenSSL) plus `governor` and `subtle`. Metrics and JSON are written by hand to avoid extra crates.
* **Lock-free state**: counters and backend state are atomics; there is no mutex on the hot path.
* **Time-based pause instead of active health checks**: no background task per backend. A real request failing is the signal, and the backend is tried again after the cooldown.
* **Dependency-free dashboard**: HTML/JS/SVG embedded with `include_str!`, JavaScript in a separate file to satisfy the CSP (no inline script), DOM built with `textContent` (no `innerHTML`).
* **Built-in `--healthcheck`**: allows `distroless` images with no shell and no curl.

## Design limits

* `in_flight` counts requests until the response headers are sent, not until the end of a stream.
* Counters are global (not per API key, route or backend).
* The limiter table lives in local memory: with several instances, each one applies its own limit.

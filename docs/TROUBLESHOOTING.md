# Troubleshooting

## Tokens arrive all at once instead of one by one

Something between the client and Ferrum is buffering the response.

* **nginx**: add `proxy_buffering off;` (Ferrum already sends `x-accel-buffering: no`, but some setups ignore it).
* **Caddy**: add `flush_interval -1` inside `reverse_proxy` (see `deploy/Caddyfile`).
* **Cloudflare or another CDN**: make sure the response is `text/event-stream`; most CDNs stream that content type.
* **Your client**: `curl` needs `-N`; in JavaScript, read `res.body` as a stream instead of calling `res.json()` or `res.text()`.
* **The request itself**: the backend only streams if you ask for it, usually with `"stream": true`.

## `401 unauthorized`

* The header must be exactly `Authorization: Bearer <key>`, with a capital `B` and one space.
* Keys are compared exactly: no trailing spaces or newlines. Check with `echo -n "$KEY" | wc -c`.
* After changing `API_KEYS`, restart Ferrum; keys are read only at start-up.

## Everyone gets `429` behind a proxy

Without `TRUST_PROXY=true`, Ferrum sees every request as coming from your proxy's IP and all clients share one rate-limit bucket.
Set `TRUST_PROXY=true` **only** if Ferrum can be reached solely through that proxy, and make sure the proxy sets `X-Forwarded-For`.

## `502 upstream unavailable`

No backend could be reached.

* Check the URL from the machine or container running Ferrum: `curl http://127.0.0.1:11434`.
* In Docker, `127.0.0.1` is the container itself. Use `host.docker.internal` (add `--add-host=host.docker.internal:host-gateway` on Linux), a Compose service name, or the host's IP.
* Ollama listens on `127.0.0.1` by default. If Ferrum runs elsewhere, start Ollama with `OLLAMA_HOST=0.0.0.0`.
* Look for `backend … unreachable` in the logs, and at `ferrum_backend_up` in `/metrics`.

## `/readyz` returns `503`

None of the backends answered `GET <backend URL>` within 2 seconds. Same checks as above. Any HTTP status counts as ready, so a backend
that answers `404` on its root is fine.

## `413 payload too large`

The request is larger than `MAX_BODY_BYTES` (10 MiB by default). Raise it if you send images or long contexts; remember that `/v1/*`
bodies are held in memory.

## `408` on long requests

The backend did not send response headers within 300 s. This usually means a non-streamed request on a slow model. Use
`"stream": true` so headers arrive right away; once streaming has started there is no time limit.

## `503` with an empty body

`MAX_CONCURRENCY` requests are already in progress and Ferrum is shedding load. Raise the limit or add capacity.

## My site's scripts, fonts or images are blocked

The default Content-Security-Policy only allows resources from your own origin. Edit `security_headers` in `src/main.rs`
and rebuild. Check the browser console: it names the directive that blocked the resource.

## The dashboard shows "API key required or invalid"

Paste one of your `API_KEYS` into the field at the top right of `/_ferrum`. The key is kept for the tab only.

## Start-up fails

| Message | Cause |
|---|---|
| `invalid BIND` | `BIND` is not `host:port`, e.g. `0.0.0.0:8080` or `[::]:8080` |
| `cannot bind address` | Port already in use, or below 1024 without privileges |
| `invalid value for RATE_LIMIT_RPS` (or another variable) | Not a number |
| `no backend configured` | `UPSTREAM_URLS` contains only commas or spaces (an empty value falls back to `http://127.0.0.1:11434`) |

## Still stuck?

Run with `RUST_LOG=debug`, then [open an issue](https://github.com/ghostland-dev/ferrum/issues/new/choose) with the version
(`ferrum --version`), your backend, the command you ran and the logs. Remove your API keys first.

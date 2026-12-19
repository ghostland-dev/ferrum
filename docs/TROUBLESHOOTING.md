# Troubleshooting

Start with `ferrum --check-config`: it validates every variable and file, prints a summary of what Ferrum will do and
warns about risky settings. Most problems show up there.

## Start-up fails

Ferrum lists every problem at once, then exits. Common messages:

| Message | Cause |
|---|---|
| `BIND: expected host:port` | Use `0.0.0.0:8080` or `[::]:8080` |
| `cannot serve on …: Address already in use` | Another process uses the port |
| `cannot serve on …: Permission denied` | Port below 1024 without `CAP_NET_BIND_SERVICE` |
| `RATE_LIMIT_RPS: invalid value` (or another variable) | Not a number, or out of range |
| `key is shorter than 16 characters` | Short keys are refused. Generate one with `openssl rand -hex 32` |
| `the same key is configured twice` | One secret used under two names or roles. Give each its own key |
| `name … is already used by an environment key` | A name in `API_KEYS_FILE` collides with `key-N` or `admin-N` |
| `set either UPSTREAM_URLS or UPSTREAM_URLS_FILE, not both` | Pick one source for backends |
| `TLS_CERT_FILE and TLS_KEY_FILE must be set together` | One of the two is missing |
| `cannot load TLS certificate or key` | Wrong path, unreadable file, or key and certificate don't match |
| `invalid REDIS_URL` | Use `redis://host:6379`, `rediss://…` or `unix:///path` |

## `401 unauthorized`

* Send `Authorization: Bearer <key>` (capital `B`, one space) or `x-api-key: <key>`.
* No key is configured at all? Ferrum is closed by default. Set `API_KEYS` or `API_KEYS_FILE`, or
  `ALLOW_ANONYMOUS=true` for a local test.
* Keys are compared exactly: no trailing spaces or newlines. Check with `printf %s "$KEY" | wc -c`.
* Key just added to the keys file? Reloads happen every `RELOAD_INTERVAL_SECS` (5 s). Look for `API keys reloaded` or
  `keys not reloaded` in the logs.

## `403 forbidden`

* `admin keys cannot call /v1`: you used a key from `ADMIN_KEYS` or with `role=admin`. Use a user key.
* `an admin key is required`: once an admin key exists, user keys can't read `/metrics` and `/_ferrum/stats`.

## Tokens arrive all at once instead of one by one

Something between the client and Ferrum buffers the response.

* **nginx**: add `proxy_buffering off;` (Ferrum sends `x-accel-buffering: no`, but some setups ignore it).
* **Caddy**: add `flush_interval -1` inside `reverse_proxy` and don't put `encode` in front of `/v1` (see `deploy/Caddyfile`).
* **CDN**: make sure the response is `text/event-stream`; most CDNs stream that content type.
* **Your client**: `curl` needs `-N`; in JavaScript, read `res.body` as a stream instead of calling `res.json()`.
* **The request**: most backends only stream when asked, usually with `"stream": true`.

## `429` responses

Check the `x-ratelimit-scope` header:

* `key`: the key's quota (`rpm` in the keys file, or `KEY_RATE_LIMIT_RPM`) is used up for this minute.
* `ip`: the client IP sent more than `RATE_LIMIT_RPS` requests in a second.

Behind a proxy without `TRUST_PROXY=true`, every request seems to come from the proxy and all clients share one IP
limit. Set `TRUST_PROXY=true` **only** if Ferrum can be reached solely through that proxy.

With several instances and no Redis, each instance applies the limits on its own, so the cluster accepts more than
the configured values. Set `REDIS_URL` to share them.

## `502 upstream unavailable`

No backend could be reached.

* Test the URL from where Ferrum runs: `curl http://127.0.0.1:11434`.
* In Docker, `127.0.0.1` is the container itself. Use a Compose service name, the host's IP, or
  `host.docker.internal` (with `--add-host host.docker.internal:host-gateway` on Linux).
* Ollama listens on `127.0.0.1` by default. If Ferrum runs elsewhere, start Ollama with `OLLAMA_HOST=0.0.0.0`.
* Look for `backend … unreachable` in the logs and at `ferrum_backend_up` in `/metrics`.

## `/readyz` returns `503`

* `draining`: the instance received `SIGTERM` and is shutting down. Expected during deployments.
* `no backend available`: active health checks failed on every backend. Check `HEALTH_CHECK_PATH` (vLLM and TGI use
  `/health`, Ollama answers on `/`) and look for `health check: backend …` in the logs. Any status below 500 counts as
  healthy.
* `no backend reachable`: without health checks, no backend answered within `HEALTH_CHECK_TIMEOUT_SECS`.

## Requests fail during deployments

* Set `DRAIN_SECS` (5 to 10) so load balancers stop sending traffic before the instance closes.
* Give the platform enough time: `terminationGracePeriodSeconds` (Kubernetes) or `TimeoutStopSec` (systemd) above
  `DRAIN_SECS + SHUTDOWN_TIMEOUT_SECS`.
* Use `maxUnavailable: 0` and a PodDisruptionBudget, as in `deploy/kubernetes`.

## Redis

* `Redis unavailable, retrying` at start-up: Ferrum starts anyway and reconnects in the background. Until then limits
  are local (or `503` with `REDIS_FAIL_OPEN=false`).
* `ferrum_shared_limits` is `0`: Ferrum isn't connected right now. Check the URL, password, network policy and TLS.
* Redis is slow: each request waits at most 250 ms for it, then falls back. Keep Redis close to Ferrum.

## A file change was not applied

Look for `not reloaded, keeping the previous ones` in the logs: the file has an error, and the message says which line.
The previous version keeps working. `ferrum_config_reload_errors_total` counts these. After fixing the file, the next
check (or `kill -HUP`) applies it.

## `413 payload too large`

The request is larger than `MAX_BODY_BYTES` (10 MiB by default). Raise it for images or long contexts; `/v1/*` bodies
are held in memory.

## `408` on long requests

The backend didn't send response headers within `REQUEST_TIMEOUT_SECS` (300 s). This usually means a non-streamed
request on a slow model. Use `"stream": true` so headers arrive right away, or raise the timeout.

## Streams stop after exactly 60 seconds

A load balancer in front has an idle timeout (AWS ALB defaults to 60 s). Raise it above your longest generation.

## `503` with an empty body

`MAX_CONCURRENCY` requests are already in progress and Ferrum sheds load. Raise the limit or add instances.

## My site's scripts, fonts or images are blocked

The default Content Security Policy only allows resources from your own origin. Set `CONTENT_SECURITY_POLICY` to
your own policy, or `off` if you manage it elsewhere. The browser console names the directive that blocked the resource.

## The dashboard asks for a key

Paste an admin key (or a user key if you have no admin key) into the field at the top right of `/_ferrum`. The key is
kept for the tab only.

## Still stuck?

Run with `RUST_LOG=debug`, then [open an issue](https://github.com/ghostland-dev/ferrum/issues/new/choose) with the
version (`ferrum --version`), the output of `ferrum --check-config`, your backend, and the logs. Remove your keys first.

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
| `MODEL_ROUTES: line N: …` or `MODEL_ROUTES_FILE: line N: …` | A route is wrong: `*` not at the end, no backend URL, a bad URL, a pattern listed twice, or the reserved name `default` |
| `set either MODEL_ROUTES or MODEL_ROUTES_FILE, not both` | Pick one source for routes |
| `set either ACME_DOMAINS or TLS_CERT_FILE / TLS_KEY_FILE, not both` | Automatic certificates and certificate files are exclusive |
| `ACME_DOMAINS: "*.example.com" is not a valid domain name` | Wildcards need a DNS challenge, which Ferrum doesn't do. List each name |
| `ACME_CACHE_DIR …: Permission denied` | The cache folder must be writable by the Ferrum user |
| `OTEL_EXPORTER_OTLP_ENDPOINT: … must start with http:// or https://` | Give the full URL, for example `http://otel-collector:4318` |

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
* `tokens`: the key's token budget (`tokens=` in the keys file, or `KEY_TOKEN_BUDGET`) is used up until the end of the
  window; `Retry-After` gives the seconds left. `GET /_ferrum/usage` with an admin key shows each key's use. To give a key
  more, raise its budget in the keys file (applied on reload); usage already counted stays.
* `spend`: the key's spend budget (`spend=` in the keys file, or `KEY_SPEND_BUDGET`) is used up until the end of the
  window. `/_ferrum/usage` shows what each key spent; raise the budget in the keys file to give it more.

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

## A request goes to the wrong backends

With model routes, check `"model"` in the access log (`-` means the field wasn't read: not a `POST`, not JSON, or no
`model` field) and the `routes` list in `/_ferrum/stats`. An exact name beats a prefix, and the longest prefix wins.
Names are compared exactly, including case and tags: `llama3` doesn't match `llama3:8b`, use `llama3*`.

## `404` with `model_not_found`

`MODEL_ROUTES_STRICT=true` and no route matches the requested model. Add a route, fix the model name in the client, or
turn strict mode off so unknown models go to `UPSTREAM_URLS`.

## `400` with `translation_failed`, or `404` with `unsupported_endpoint`

The route has Anthropic or Gemini backends (`anthropic+` or `gemini+` URLs).

* `translation_failed`: the request couldn't be translated: no `messages`, invalid JSON, an audio or file content
  part, an `https:` image URL for Gemini (send a `data:` URL), or a `tool` message that answers no earlier tool call.
  The message says which.
* `unsupported_endpoint`: only `/v1/chat/completions` is translated. Send embeddings, `/v1/models` and the like to a
  route with an OpenAI-compatible backend, or add one to the route.
* `401` or `403` from the provider (with its message in the OpenAI error shape): check `ANTHROPIC_API_KEY` or
  `GEMINI_API_KEY`. `ferrum --check-config` warns when a prefixed backend has no key.

## Spend stays at zero, or `ferrum_unpriced_responses_total` grows

* Spend needs `MODEL_PRICES` or `MODEL_PRICES_FILE`, and token usage (see below): no tokens, no cost.
* The price is looked up with the `model` field of the request. If the counter of unpriced answers grows, a model is
  missing: add a line for it (a prefix such as `claude-*` covers versions), or `name 0 0` for free local models.
* Cache hits cost nothing, and spend is in each instance's memory unless `REDIS_URL` is set.

## Token counters stay at zero

* Streamed OpenAI-format requests only carry usage when the client sends `"stream_options": {"include_usage": true}`.
* The backend must report usage (see the [formats recognised](OBSERVABILITY.md#token-usage)). Some proxies in front of
  models strip it.
* Errors, streams cut before the end and cache hits are not counted.

## No traces in my tracing backend

* Check that `ferrum --check-config` shows `tracing … OpenTelemetry to …`.
* The port must match the protocol: 4318 for the default `http/protobuf`, 4317 with `OTEL_EXPORTER_OTLP_PROTOCOL=grpc`.
  Over HTTP, `OTEL_EXPORTER_OTLP_ENDPOINT` gets `/v1/traces` added; with `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, give
  the full URL. Over gRPC, give the base URL only.
* No metrics? They are off unless `OTEL_METRICS_EXPORTER=otlp`, and sent every 60 s by default
  (`OTEL_METRIC_EXPORT_INTERVAL`).
* Spans are sent in batches every 5 seconds by default; wait a moment.
* `OTEL_TRACES_SAMPLER_ARG=0` keeps no new trace.
* Export failures are logged as `OTLP export exhausted retries` (target `opentelemetry-otlp`) and
  `BatchSpanProcessor.ExportError` (target `opentelemetry_sdk`). Requests keep working; only spans are lost.

## Automatic certificates are not issued

* Look for `automatic certificate for …` errors in the logs. Ferrum retries on its own.
* The domain must resolve to this server and port 443 must reach Ferrum directly, without a proxy or load balancer
  that terminates TLS. Port 80 isn't used, so opening it doesn't help.
* `too many certificates already issued`: you hit Let's Encrypt's weekly limit, usually because `ACME_CACHE_DIR`
  wasn't persistent. Make it a volume, test with `ACME_DIRECTORY=letsencrypt-staging`, and wait for the limit to reset.
* Until the first certificate arrives, HTTPS connections fail with a handshake error. This is expected for a few
  seconds after the first start.
* With DNS-01:
  * `Cloudflare API: ... Invalid access token` or `no zone found`: the token lacks Zone:Read or DNS:Edit on that zone.
  * `ACME_DNS_HOOK ... failed`: the hook exited with an error; its standard error is in the message. Run it by hand
    with `set _acme-challenge.example.com test`.
  * `the ACME server did not validate the TXT records`: the record was not visible yet. Raise `ACME_DNS_WAIT_SECS`, and
    check with `dig TXT _acme-challenge.example.com @1.1.1.1` while Ferrum waits.
  * Issuance errors are retried after 60 s, then twice as long each time, up to an hour, to stay under the
    certificate authority's rate limits.
  * With `ACME_STORE=redis`, only one instance orders; the others log nothing until the certificate appears in Redis
    and then log `loaded from Redis`.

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

# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.6.0] - 2026-12-20

The two features of the comparison table Ferrum lacked: spend tracking in money, and translation between provider
APIs. No breaking change: both are off until you configure them.

### Added

- **Spend in money.** `MODEL_PRICES` (or `MODEL_PRICES_FILE`, reloaded live) gives input and output prices per
  million tokens per model name or prefix, in `PRICE_CURRENCY`. Each answer's tokens are priced for the request's
  model and added to the key and the route. Amounts are integers in 10⁻⁹ of the currency, so totals never drift.
- **Money budgets per key.** `spend=AMOUNT/period` in the keys file, or `KEY_SPEND_BUDGET` as the default for user
  keys. Once spent, the key gets `429` with `x-ratelimit-scope: spend` and the OpenAI code `spend_budget_exceeded`
  until the window ends. With `REDIS_URL` the budget and the spend totals hold across the cluster.
- **Anthropic and Gemini behind the OpenAI API.** A backend URL starting with `anthropic+` or `gemini+` receives
  `/v1/chat/completions` translated to the Messages or Gemini API, with `ANTHROPIC_API_KEY` or `GEMINI_API_KEY`.
  Messages, images, tools and tool choice, streaming (with the usage chunk on request), finish reasons, usage and
  errors are translated both ways. Other endpoints skip these backends (`404 unsupported_endpoint` when nothing else
  can serve them), and a request that can't be translated gets `400 translation_failed`. `TRANSLATE_MAX_TOKENS` sets
  Anthropic's required `max_tokens` when the client sends none.
- Spend in `/_ferrum/stats`, `/_ferrum/usage` (with the spend budget window), the dashboard, and the metrics
  `ferrum_key_spend_total`, `ferrum_route_spend_total`, `ferrum_key_spend_budget_exceeded_total` and
  `ferrum_unpriced_responses_total`, plus the OTLP instruments `ferrum.key.spend` and `ferrum.route.spend` and the span
  attributes `ferrum.provider` and `ferrum.cost`. New alert `FerrumUnpricedResponses`.
- `--check-config` and start-up warn about a spend budget without prices and about a provider backend without its
  key. The Helm chart takes `modelPrices`, `keys.anthropicApiKey` and `keys.geminiApiKey`; the configuration generator
  on the website knows the new settings.
- Tests: unit tests for prices, money budgets and both translations (requests, answers, streams fed in small pieces,
  errors), and end-to-end tests against a fake Anthropic and Gemini server, with spend budgets shared through Redis.

### Changed

- **Dependencies.** axum 0.8, tower 0.5, tower-http 0.6, governor 0.10 and sha2 0.11. The `/v1/*` route uses the
  axum 0.8 wildcard syntax, and a request that times out still gets `408`. No change in behaviour or configuration.

### Fixed

- The configuration generator on the website said wildcard domains need a DNS challenge "which Ferrum doesn't do";
  it now points to `ACME_CHALLENGE=dns-01`.
- **Documentation site.** The site was not published for 0.5.0 because GitHub Pages was off for the repository. It is
  back, and the development guide explains how to turn Pages on when the deploy fails with `Not Found`.

## [0.5.0] - 2026-12-19

The four items of the status board: token budgets per key, token counts shared across the cluster, OTLP over gRPC
with OpenTelemetry metrics, and the DNS-01 challenge. No breaking change: everything new is off until you configure it.

### Added

- **Token budgets per key.** `tokens=N/period` in the keys file, or `KEY_TOKEN_BUDGET` as the default for user keys
  (`tokens=none` opts a key out). Periods are `hour`, `day`, `week` (from Monday) and `month` (calendar), in UTC;
  amounts accept `k` and `m`, as in `2m/month`. A key that has used its budget gets `429` with
  `x-ratelimit-scope: tokens`, a `Retry-After` until the window ends and an OpenAI-style JSON error with code
  `token_budget_exceeded`. Answers for keys with a budget carry `x-ratelimit-limit-tokens`,
  `x-ratelimit-remaining-tokens` and `x-ratelimit-reset-tokens`. New metric
  `ferrum_key_token_budget_exceeded_total`, new `budget_exceeded` field per key in `/_ferrum/stats`.
- **Cluster-wide token counts.** With `REDIS_URL`, each response's tokens are added in Redis to the key's budget
  window and to its totals, so budgets hold across the cluster. Redis down: local counts, or `503` with
  `REDIS_FAIL_OPEN=false`.
- **`/_ferrum/usage`** (admin keys): prompt and completion tokens per key and the state of each budget, for the whole
  cluster with Redis. The dashboard shows each key's budget.
- **OTLP over gRPC.** `OTEL_EXPORTER_OTLP_PROTOCOL=grpc` (or the per-signal variables) exports over gRPC, with TLS and
  the system roots for `https://` endpoints.
- **OpenTelemetry metrics.** `OTEL_METRICS_EXPORTER=otlp` pushes every metric of `/metrics` plus an
  `http.server.request.duration` histogram, with `service.instance.id` on each, every `OTEL_METRIC_EXPORT_INTERVAL`.
  `OTEL_TRACES_EXPORTER=none` keeps metrics without traces.
- **DNS-01 challenge.** `ACME_CHALLENGE=dns-01` with `ACME_DNS_PROVIDER=cloudflare` (`CLOUDFLARE_API_TOKEN`) or
  `exec` (`ACME_DNS_HOOK`, called as `set|unset NAME VALUE`). Wildcard names such as `*.example.com` are accepted with
  it, and the server doesn't have to be reachable from the internet. `ACME_DNS_WAIT_SECS` sets the pause before
  validation. Issuance errors are retried with a backoff from 60 s to 1 h.
- **Certificates shared by a cluster.** `ACME_STORE=redis` keeps the ACME account and certificate in Redis: one
  instance takes a lock and orders, every instance serves the same certificate and picks up renewals within an hour.
- `scripts/otel-test.sh` tests export against the real OpenTelemetry Collector; `scripts/acme-test.sh` now covers
  DNS-01 with a hook, a wildcard, the Cloudflare API (through `scripts/fake_cloudflare.py`) and the Redis store with
  three instances. The smoke test covers budgets, alone and shared through Redis.

### Changed

- `--healthcheck` connects to the base name when the first `ACME_DOMAINS` entry is a wildcard.
- `--check-config` shows the token budget, the challenge and store of automatic certificates, and the protocol of
  each OpenTelemetry signal. It refuses `http/json`, wildcards without DNS-01, and `ACME_STORE=redis` without DNS-01
  or `REDIS_URL`.

### Security

- With `ACME_STORE=redis`, certificate and account private keys are stored in Redis unencrypted. Use a private Redis
  with authentication and TLS. See the security model.

## [0.4.0] - 2026-12-19

The four features announced on the project status board: routing by model name, token usage per key, OpenTelemetry
traces and automatic certificates. No breaking change: every new feature is off until you configure it.

### Added

- **Routing by model name.** `MODEL_ROUTES` or `MODEL_ROUTES_FILE` (reloaded live) send requests to different backend
  pools depending on the `model` field of the JSON body. Exact names and prefixes ending with `*`; exact match first,
  then the longest prefix, then `UPSTREAM_URLS`. Each route has its own balancing and failover; a backend listed in
  several routes shares its health and counters. `MODEL_ROUTES_STRICT=true` answers unknown models with an
  OpenAI-style `404 model_not_found`.
- **Token usage per key.** Prompt and completion tokens are read from the end of successful backend responses
  (OpenAI `usage`, Ollama `prompt_eval_count` / `eval_count`, `input_tokens` / `output_tokens`), streamed or not, and
  counted per key, backend and route. New metrics `ferrum_{key,backend,route}_{prompt,completion}_tokens_total` and
  `ferrum_route_requests_total`; token fields and a `routes` list in `/_ferrum/stats`; tokens and routes on the
  dashboard.
- **OpenTelemetry traces.** With `OTEL_EXPORTER_OTLP_ENDPOINT`, a server span per request and a client span per backend
  attempt are exported over OTLP/HTTP, and the W3C `traceparent` header is sent to backends so their spans join the
  trace. Incoming trace context is followed only with `TRUST_PROXY=true`. Sampling with `OTEL_TRACES_SAMPLER_ARG`,
  `OTEL_SERVICE_NAME`, `OTEL_SDK_DISABLED` and the standard `OTEL_EXPORTER_OTLP_*` variables.
- **Automatic certificates.** `ACME_DOMAINS` gets certificates from Let's Encrypt or any ACME server through the
  TLS-ALPN-01 challenge on the HTTPS port, keeps them in `ACME_CACHE_DIR` and renews them in the background.
  `ACME_CONTACT`, `ACME_DIRECTORY` (`letsencrypt`, `letsencrypt-staging` or a URL) and `ACME_CA_FILE` for private
  ACME servers. `--healthcheck` works in this mode.
- Access log fields `model` and `trace_id`.
- `--check-config` shows model routes, certificates and tracing, and warns when `ACME_DOMAINS` is used on a port
  other than 443 or without a contact.
- Helm: `modelRoutes` value, rendered into a live-reloaded file. systemd unit: commented `StateDirectory` for the ACME
  cache.
- `scripts/acme-test.sh` tests automatic certificates against Pebble; it runs in CI. The end-to-end suite gains checks
  for model routes, token usage and trace export, with a fake OTLP collector.

### Changed

- HTTPS backends are verified against the system's trust store instead of a certificate list compiled into the
  binary (reqwest 0.13 with rustls-platform-verifier). A private CA installed on the host is now trusted. The
  container images already include the CA bundle; a custom image needs `/etc/ssl/certs` too.
- The `backend … unreachable` log line was documented as `warn`; it is `error`, and the documentation now says so.

## [0.3.0] - 2026-12-19

This release makes Ferrum ready to run as a cluster in production. Read **Breaking changes** before upgrading.

### Breaking changes
- **Closed by default.** With no API key configured, `/v1/*`, `/metrics` and `/_ferrum/stats` now answer `401`.
  Set `ALLOW_ANONYMOUS=true` to keep the previous behaviour (local tests only).
- **Keys must be at least 16 characters.** Shorter keys are refused at start-up. Generate keys with `openssl rand -hex 32`.
- **One secret per key.** The same key configured twice (for example in `API_KEYS` and `ADMIN_KEYS`) is an error.
- **Request logs changed.** The generic HTTP trace lines are replaced by one access log line per request
  (target `ferrum::access`). Probes on `/healthz` and `/readyz` are no longer logged.
- **Invalid values stop start-up** instead of silently falling back to defaults, and every error is listed at once.

### Added
- **HTTPS and HTTP/2** with `TLS_CERT_FILE` and `TLS_KEY_FILE` (rustls, no OpenSSL, post-quantum key exchange offered
  first). The certificate is reloaded when the files change.
- **Shared limits across instances** with `REDIS_URL`: per-IP rate limits and per-key quotas hold for the whole cluster.
  `REDIS_FAIL_OPEN` chooses between falling back to local limits and answering `503` when Redis is down.
- **Named keys file** (`API_KEYS_FILE`) with `sha256:` hashed keys, roles and per-key quotas (`rpm=`), reloaded live on
  change and on `SIGHUP`. An invalid file is refused and the previous keys stay active.
- **Admin keys** (`ADMIN_KEYS`, `role=admin`) for `/metrics` and `/_ferrum/stats`, separated from API access.
- **Per-key quotas** (`KEY_RATE_LIMIT_RPM`, `rpm=`) with `x-ratelimit-scope` on `429` answers.
- `x-api-key` header accepted as an alternative to `Authorization: Bearer`.
- **Active health checks** (`HEALTH_CHECK_INTERVAL_SECS`, `HEALTH_CHECK_PATH`, `HEALTH_CHECK_TIMEOUT_SECS`):
  backends are taken out and brought back without waiting for user traffic.
- **Least-connections load balancing** (`LB_STRATEGY=least_conn`), suited to requests of very different lengths.
- **Backend list file** (`UPSTREAM_URLS_FILE`), reloaded live.
- **Graceful drain**: on `SIGTERM`, `/readyz` answers `503` for `DRAIN_SECS` before connections close, then requests and
  streams get `SHUTDOWN_TIMEOUT_SECS` to finish.
- **Optional response cache** (`CACHE_TTL_SECS`) for identical non-streamed requests, scoped per key.
- **CORS** for browser apps (`CORS_ALLOWED_ORIGINS`).
- **Configurable security headers**: `CONTENT_SECURITY_POLICY`, `HSTS_MAX_AGE`.
- **Separate timeouts** for connection, headers and silence between chunks (`UPSTREAM_CONNECT_TIMEOUT_SECS`,
  `UPSTREAM_READ_TIMEOUT_SECS`).
- **JSON logs** (`LOG_FORMAT=json`) and an access log with request id, client IP, status, duration, key name, backend and
  cache status. Keys are never logged.
- Request ids are unique across a cluster, forwarded to backends, and kept from a trusted proxy.
- **Metrics**: latency histograms (overall, per-backend time to first byte and full response), per-backend active
  requests, requests and errors, per-key requests and quota rejections, active streams, cache, Redis, health check,
  reload and drain metrics, `ferrum_build_info`.
- Dashboard: active streams, cache hits, per-backend load and p95 time to first byte, per-key traffic.
- Command line: `--check-config` (validates everything and warns about risky settings) and `hash-key`.
- `DASHBOARD=false` to remove the dashboard.
- Deployment files: Kubernetes manifests (Deployment, Service, PodDisruptionBudget, HorizontalPodAutoscaler), Helm
  chart with optional ServiceMonitor, Prometheus alert rules, Compose profile with Redis.
- Release workflow: static Linux binaries for x86_64 and aarch64 with `SHA256SUMS`, multi-arch image on GHCR with
  provenance and SBOM attestations.
- CI: MSRV check, `cargo deny`, lint of the deployment files, Docker image health test, weekly runs. Dependabot.
- Documentation: clustering guide, rewritten configuration, API, architecture, deployment, security, observability,
  troubleshooting and development guides. Interactive documentation site on GitHub Pages.

### Changed
- The code is split into modules (`config`, `app`, `proxy`, `backends`, `keys`, `limits`, `cache`, `metrics`).
- Keys are held in memory as SHA-256 digests only.
- TLS uses the aws-lc-rs provider only; `ring` and OpenSSL are no longer in the dependency tree.
- Docker image based on Debian 13 distroless, logs in JSON by default.
- The systemd unit checks the configuration before starting and supports `systemctl reload`.
- Minimum Rust version is 1.88.

## [0.2.0] - 2026-12-12

### Added
- Round-robin load balancing and automatic failover across several backends (`UPSTREAM_URLS`, `BACKEND_COOLDOWN_SECS`).
- Multiple API keys; `TRUST_PROXY` to read the real client IP behind a proxy.
- Prometheus metrics (`/metrics`), JSON statistics (`/_ferrum/stats`) and a live dashboard (`/_ferrum`).
- `x-request-id` on every response, `--healthcheck` and `--version` flags.
- Logo, Docker Compose, systemd unit, Caddyfile, CI, unit tests and end-to-end tests.

## [0.1.0] - 2026-11-28

### Added
- Static file server with SPA fallback and compression.
- Streaming AI reverse proxy, Bearer authentication, per-IP rate limiting, security headers.

[Unreleased]: https://github.com/ghostland-dev/ferrum/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/ghostland-dev/ferrum/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/ghostland-dev/ferrum/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/ghostland-dev/ferrum/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ghostland-dev/ferrum/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ghostland-dev/ferrum/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ghostland-dev/ferrum/releases/tag/v0.1.0

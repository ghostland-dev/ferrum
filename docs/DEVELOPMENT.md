# Development

## Requirements

* Rust **1.88 or newer** (`rustup update stable`), declared as `rust-version` in `Cargo.toml`.
* A C compiler (`gcc` or `clang`), used once to build the aws-lc cryptography library that rustls relies on.
* For the end-to-end tests: `bash`, `curl`, `python3` and `openssl`. `redis-server` is optional; when it is installed,
  the cluster tests run too.

## Build and run

```bash
cargo run                                         # debug build on 0.0.0.0:8080
ALLOW_ANONYMOUS=true RUST_LOG=debug cargo run      # local test without keys
cargo build --release                             # optimized build in target/release/ferrum
```

The release profile uses fat LTO, one codegen unit, `panic = "abort"` and symbol stripping. It takes a few minutes;
use debug builds while developing.

## Tests

```bash
cargo test                                        # unit tests
cargo build --release && ./scripts/smoke.sh       # end-to-end tests against the release binary
```

`scripts/smoke.sh` runs Ferrum as a real process against two fake backends (`scripts/fake_backend.py`) and a fake
OpenTelemetry collector (`scripts/fake_collector.py`), and checks about 90 behaviours, grouped by area:

| Area | What is checked |
|---|---|
| Command line | `--version`, `hash-key`, `--check-config` (valid, all errors at once, duplicate keys), `--healthcheck` |
| Basics | health, readiness, home page, dashboard, security headers, request ids |
| Authentication | no key, wrong key, env key, `x-api-key`, hashed key from file, admin and user roles |
| Proxy | round-robin across both backends, tokens arriving incrementally, request id forwarded to the backend |
| Cache | miss then hit with identical body, isolation between keys, streams never cached |
| Quotas and limits | per-key quota with `x-ratelimit-scope`, per-IP burst |
| Live reload | key added without restart, key removed after `SIGHUP`, invalid file refused, backend list file edited |
| CORS | allowed origin, unknown origin |
| Metrics | histograms, per-backend and per-key series, cache and reload counters |
| Failover | backend killed: all requests served by the other, then brought back by health checks without traffic |
| Token usage | usage read from streamed and JSON answers, counted per key, backend and route |
| Logs | JSON access log with key names, keys never logged |
| Drain | `/readyz` 503 during the drain, traffic still served, process exits |
| HTTPS | TLS, HTTP/2, proxy over HTTPS, `--healthcheck` over HTTPS |
| Token budgets | headers, `429` with scope `tokens`, `tokens=none`, default budget, per-key refusals metric, `/_ferrum/usage` |
| Model routes and tracing | prefix route, default pool, live routes reload, strict mode `404`, `traceparent` sent to backends, trace continued from a trusted proxy, spans exported over OTLP |
| Cluster (with Redis) | two instances sharing one limit, one token budget shared by two instances, cluster usage totals, fail-open when Redis stops, Redis errors counted |

Set `BIN=path/to/ferrum` to test another binary and `REQUIRE_REDIS=1` to fail when Redis is missing (CI does).

Automatic certificates have their own test, which needs Docker on Linux:

```bash
cargo build --release && ./scripts/acme-test.sh
```

It starts [Pebble](https://github.com/letsencrypt/pebble), the ACME test server from Let's Encrypt, with its DNS
server, and checks that Ferrum:

* gets a certificate through TLS-ALPN-01, serves it over HTTP/2, passes `--healthcheck`, and reloads it from the cache
  after a restart without asking again;
* gets a wildcard certificate through DNS-01 with a hook, and removes the records afterwards;
* gets a certificate through the Cloudflare API (a fake one, `scripts/fake_cloudflare.py`, that writes to Pebble's
  DNS server) and reports a wrong token;
* with Redis, lets two instances share one certificate: one order, the same certificate on both, a third instance
  loading it without ordering again.

OpenTelemetry export is tested against the real OpenTelemetry Collector, also with Docker:

```bash
cargo build --release && ./scripts/otel-test.sh
```

It checks traces and metrics over gRPC, metrics over HTTP, `OTEL_TRACES_EXPORTER=none`, and the final flush on shutdown.

## Continuous integration

`.github/workflows/ci.yml` runs on pushes to `main`, on pull requests and every Monday:

1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`
4. `cargo build --release --locked` and `./scripts/smoke.sh` with Redis, then `./scripts/acme-test.sh` against Pebble
   and `./scripts/otel-test.sh` against the OpenTelemetry Collector
5. `cargo deny check` (licences, advisories, duplicate and unknown sources) using `deny.toml`
6. Lint of the deployment files: `helm lint`, `kubectl kustomize`, `promtool check rules`
7. Docker image build

`.github/workflows/release.yml` runs when a `v*` tag is pushed: it builds static Linux binaries for x86_64 and aarch64,
publishes them with `SHA256SUMS` on the GitHub release, and pushes a multi-arch image to GHCR with provenance and SBOM
attestations. `.github/workflows/pages.yml` publishes the documentation site. Dependabot opens weekly updates for
Cargo, GitHub Actions and Docker.

## Code tour

| File | Lines | What to read first |
|---|---|---|
| `src/main.rs` | ~820 | `main` (command line), `run` (start-up order), `acme_acceptor`, `spawn_reloader` and `reload`, `shutdown` |
| `src/config.rs` | ~1100 | `Config::from_lookup`: every variable, its default and its validation. Tests use a fake lookup instead of the real environment |
| `src/app.rs` | ~1280 | `router` (middleware order), `track` (request id, server span, access log), `authenticate`, `auth_api`, `stats`, `prometheus` |
| `src/proxy.rs` | ~570 | `proxy` (model route, cache, translation, failover loop, upstream span) and `Tracked` (stream wrapper doing the accounting and pricing on drop) |
| `src/translate.rs` | ~1230 | `request` (OpenAI to Anthropic or Gemini), `response_body` and `error_body` (answers back), `Stream` (event stream translation, one chunk at a time) |
| `src/pricing.rs` | ~260 | `parse_prices`, `Prices::cost` (exact name, then longest prefix), `parse_decimal` and `money` (integer amounts) |
| `src/backends.rs` | ~550 | `Pool::select` (model routes), `Pool::order_in` (balancing), `mark_down` / `mark_up`, `spawn_health_checks`, `parse_routes` |
| `src/usage.rs` | ~180 | `parse`: finds token counts in the tail of a response without decoding it all |
| `src/telemetry.rs` | ~520 | `init` (log and trace layers, HTTP or gRPC exporter), `init_metrics` (OTLP metrics), trace context extraction and injection |
| `src/keys.rs` | ~410 | `parse_file`, `KeyStore::verify` (constant time), `Registry` (stats kept across reloads) |
| `src/limits.rs` | ~460 | `Limits::check_ip` and `check_key`: local buckets or Redis, fail-open or fail-closed; `budget`, `spend_budget`, `record_usage` and `cluster_usage` for budgets |
| `src/budget.rs` | ~320 | `Budget::parse` (`2m/month`), `SpendBudget::parse` (`20/month`), `Period::window` (UTC windows, calendar months), `LocalUsage` |
| `src/certs.rs` | ~630 | DNS-01: `Manager::step` (load, renew, lock), `issue` (order, TXT records, finalize), the Cloudflare and hook providers, `Resolver` |
| `src/cache.rs` | ~130 | `Cache::key` (scope, method, path, body hash), expiry and eviction |
| `src/metrics.rs` | ~220 | `Histogram` (lock-free buckets) and the Prometheus text helpers |

Other folders:

| Path | Purpose |
|---|---|
| `assets/` | Dashboard HTML and JS, logos, embedded in the binary with `include_str!` |
| `public/` | Default home page served from `PUBLIC_DIR` |
| `scripts/` | End-to-end tests, ACME and OpenTelemetry tests, fake backend (OpenAI, Anthropic and Gemini answers), fake collector and fake Cloudflare API |
| `deploy/` | systemd unit, Caddyfile, Kubernetes manifests, Helm chart, Prometheus alerts |
| `docs/` | This documentation, also rendered on the website |
| `site/` | The documentation website: plain HTML, CSS and JS, no build step |

### Design rules

* **No locks on the hot path.** Counters, histograms and backend state are atomics; lists that can be reloaded live
  behind `arc-swap`.
* **No `unsafe`.**
* **Few dependencies.** Metrics and JSON output are formatted by hand. A new crate needs a good reason.
* **Optional features cost nothing when off.** No span is created without an OTLP endpoint and no ACME task runs
  without `ACME_DOMAINS`.
* **Validate everything, then swap.** Configuration and reloaded files are checked completely before they replace the
  current version, and errors are collected rather than reported one at a time.
* **Never log a secret.** Use key names.
* **Every new setting** goes in `src/config.rs`, `docs/CONFIGURATION.md`, `.env.example`, the configuration generator
  in `site/app.js`, and if relevant the Helm chart.
* **Every new behaviour** gets a unit test, and an end-to-end check in `scripts/smoke.sh` when it involves the network.

## Working on the documentation site

```bash
mkdir -p site/docs && cp docs/*.md CHANGELOG.md CONTRIBUTING.md site/docs/
python3 -m http.server -d site 8000     # open http://localhost:8000
```

`site/docs/` is filled by the Pages workflow at deploy time and is git-ignored.

The workflow runs on every push to `main` that touches `site/`, `docs/`, `CHANGELOG.md` or `CONTRIBUTING.md`, and
can be started by hand with `gh workflow run pages.yml`. It needs GitHub Pages enabled with **Settings → Pages →
Source: GitHub Actions**. If the `configure-pages` step fails with `Get Pages site failed … Not Found`, Pages is off
(this happens when a repository changes visibility, or on a fork). Turn it back on in the settings, or with
`gh api -X POST repos/OWNER/ferrum/pages -f build_type=workflow`, then start the workflow again.

## Releasing

1. Update `version` in `Cargo.toml` and in `deploy/helm/ferrum/Chart.yaml`, run `cargo build` so `Cargo.lock` follows.
2. Move the `Unreleased` entries in `CHANGELOG.md` under the new version with today's date.
3. Commit as `chore(release): X.Y.Z`, tag `vX.Y.Z`, push the tag. The release workflow does the rest.
4. Edit the GitHub release notes from the changelog entry.

## Commit messages

[Conventional Commits](https://www.conventionalcommits.org/): `feat`, `fix`, `docs`, `refactor`, `perf`, `test`,
`build`, `ci`, `chore`, with an optional scope such as `gateway`, `auth`, `metrics`, `deploy`, `site`.

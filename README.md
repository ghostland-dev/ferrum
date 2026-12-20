<p align="center">
  <img src="assets/logo-wordmark.svg" alt="Ferrum" width="520">
</p>

<p align="center">
  <b>A Rust web server with a built-in AI inference gateway.</b><br>
  One binary that serves your web app and puts your language models behind keys, quotas, failover and HTTPS,
  on one machine or across a cluster.
</p>

<p align="center">
  <a href="https://github.com/ghostland-dev/ferrum/actions/workflows/ci.yml"><img src="https://github.com/ghostland-dev/ferrum/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://ghostland-dev.github.io/ferrum/"><img src="https://img.shields.io/badge/docs-interactive-e2571c" alt="Interactive docs"></a>
  <a href="https://github.com/ghostland-dev/ferrum/releases"><img src="https://img.shields.io/github/v/release/ghostland-dev/ferrum?color=e2571c" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

<p align="center">
  <a href="https://ghostland-dev.github.io/ferrum/"><b>Interactive documentation</b></a>
  &nbsp;&nbsp;
  <a href="docs/CONFIGURATION.md">Configuration</a>
  &nbsp;&nbsp;
  <a href="docs/CLUSTERING.md">Clustering</a>
  &nbsp;&nbsp;
  <a href="docs/DEPLOYMENT.md">Deployment</a>
  &nbsp;&nbsp;
  <a href="docs/SECURITY.md">Security</a>
</p>

---

## Why Ferrum?

Putting a self-hosted model (Ollama, vLLM, llama.cpp, TGI and others) behind a real application usually means
stacking a web server, an auth proxy, a rate limiter, a metrics exporter and a TLS terminator, then tuning each of
them so streamed tokens aren't buffered. Ferrum does this in one Rust process with no runtime and no OpenSSL.
Point it at your models and your `public/` folder and it is ready for production traffic.

## What you get without plugins

| | |
|---|---|
| **Web app and AI gateway in one binary** | Static site with SPA fallback and an OpenAI-compatible `/v1/*` proxy from the same executable. |
| **Failover that never breaks a stream** | If a backend is down or answers 502, 503 or 504, the request is replayed on the next one before any byte reaches the client. A stream that has started is never replayed or duplicated. |
| **Health-aware load balancing** | Round-robin or least-connections, passive failure detection plus active health checks that bring a backend back without waiting for user traffic. |
| **Keys built for teams** | Named keys with roles and per-key quotas, stored as SHA-256 hashes, reloaded live from a file. Separate admin keys for monitoring. |
| **Cluster-wide limits** | With Redis, rate limits and quotas hold across every instance. If Redis goes away, you choose between local limits and refusing traffic. |
| **Zero-downtime operations** | Keys, backend list and TLS certificate reload without restart; an invalid file is refused and the old one stays. `SIGTERM` drains traffic before closing. |
| **Routing by model name** | One endpoint, several pools: send `llama3.1:70b` to your GPU servers and `text-embedding-*` to CPU servers, each with its own balancing and failover. |
| **Token usage and budgets per key** | Prompt and completion tokens read from the backends' own answers (OpenAI, Ollama and Anthropic formats), counted per key, backend and route. Give a key `tokens=2m/month` and it is refused with an OpenAI-style `429` once it has used them; with Redis, the budget holds across the cluster. |
| **Spend in money, and money budgets** | Give your prices per million tokens in `MODEL_PRICES` and Ferrum turns every answer's tokens into a cost, per key and per route, in your currency. Give a key `spend=20/month` and it is refused once it has spent that; with Redis, across the cluster. |
| **Claude and Gemini behind the OpenAI API** | Write a backend as `anthropic+https://api.anthropic.com` or `gemini+https://generativelanguage.googleapis.com` and OpenAI clients call `/v1/chat/completions` as usual: messages, images, tools and streaming are translated both ways, and errors come back in the OpenAI shape. |
| **Native HTTPS, certificates included** | TLS 1.2 and 1.3 with HTTP/2 through rustls, post-quantum key exchange offered first. Bring your certificate, or let Ferrum get and renew one from Let's Encrypt, including wildcard certificates through DNS-01 (Cloudflare or your own script), shared by a whole cluster through Redis. |
| **Observability included** | Prometheus metrics with latency histograms, OpenTelemetry traces and metrics over OTLP (HTTP or gRPC) from the edge to the model server, JSON access logs with request and trace ids, a live dashboard. |
| **Zero-buffer streaming** | Responses are relayed as they arrive and tagged `x-accel-buffering: no`, so a proxy in front won't hold tokens back. |
| **Secure by default** | No key means no access. Strict CSP, HSTS and frame protections on every response. Client credentials are never forwarded to backends. |

### How it compares

Built-in features without third-party plugins, as of Ferrum 0.6. ✅ built in, ◐ possible with extra configuration,
modules, paid editions or plugins, ✗ not provided.

| | **Ferrum** | nginx | Caddy | LiteLLM proxy | Ollama alone |
|---|:-:|:-:|:-:|:-:|:-:|
| Static site with SPA fallback | ✅ | ✅ | ✅ | ✗ | ✗ |
| Streaming AI reverse proxy | ✅ | ◐ | ✅ | ✅ | ✗ |
| Failover across model backends | ✅ | ◐ | ✅ | ✅ | ✗ |
| Active health checks | ✅ | ◐ | ✅ | ◐ | ✗ |
| Least-connections balancing | ✅ | ✅ | ✅ | ✅ | ✗ |
| API keys with roles | ✅ | ◐ | ◐ | ✅ | ✗ |
| Per-key quotas | ✅ | ◐ | ◐ | ✅ | ✗ |
| Rate limits shared across instances | ✅ | ◐ | ◐ | ✅ | ✗ |
| Live reload of keys and backends | ✅ | ✅ | ✅ | ✅ | ✗ |
| Routing by model name | ✅ | ◐ | ◐ | ✅ | ✗ |
| Token usage per key | ✅ | ✗ | ✗ | ✅ | ✗ |
| Token budgets per key | ✅ | ✗ | ✗ | ✅ | ✗ |
| HTTPS with your certificate | ✅ | ✅ | ✅ | ◐ | ✗ |
| Automatic certificates (ACME) | ✅ | ◐ | ✅ | ✗ | ✗ |
| Wildcard certificates (DNS-01) | ✅ | ✗ | ◐ | ✗ | ✗ |
| Prometheus metrics | ✅ | ◐ | ✅ | ◐ | ✗ |
| OpenTelemetry traces | ✅ | ◐ | ✅ | ✅ | ✗ |
| Built-in dashboard | ✅ | ✗ | ✗ | ✅ | ✗ |
| Spend tracking in money | ✅ | ✗ | ✗ | ✅ | ✗ |
| Money budgets per key | ✅ | ✗ | ✗ | ✅ | ✗ |
| Translation between provider APIs | ◐ | ✗ | ✗ | ✅ | ✗ |
| Single binary, no runtime | ✅ | ✅ | ✅ | ✗ | ✅ |

◐ for translation: Ferrum translates the OpenAI chat API to Anthropic and Gemini, the two big APIs that aren't
OpenAI-compatible; other endpoints (embeddings, images, audio) go only to OpenAI-compatible backends.

**When to pick something else:** for one API over dozens of cloud providers, or a price list maintained for you,
use LiteLLM. Ferrum prices tokens with the prices you give it in `MODEL_PRICES`. For DNS-01 with a provider other than
Cloudflare you write a small hook script; cert-manager supports many more providers out of the box.

## Use cases

<details open>
<summary><b>1. Ship a chat app and its model together</b></summary>

Your front-end build goes in `public/`, Ollama runs next to Ferrum, and only Ferrum publishes a port.
```bash
export API_KEYS=$(openssl rand -hex 32)
docker compose up -d --build
docker compose exec ollama ollama pull llama3
```
</details>

<details>
<summary><b>2. One endpoint for a pool of GPU servers</b></summary>

Spread requests over several vLLM nodes by current load. When one restarts or runs out of memory, traffic moves to
the others and comes back when its health check passes.
```bash
UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \
LB_STRATEGY=least_conn HEALTH_CHECK_INTERVAL_SECS=5 HEALTH_CHECK_PATH=/health \
API_KEYS_FILE=/etc/ferrum/keys ./ferrum
```
</details>

<details>
<summary><b>3. Several models behind one URL</b></summary>

Clients keep one base URL and pick a model as usual. Ferrum reads the `model` field and sends the request to the
servers that run it. Unknown models can be refused with an OpenAI-style `404`.
```bash
UPSTREAM_URLS=http://small:11434 \
MODEL_ROUTES="llama3.1:70b http://gpu1:8000,http://gpu2:8000; text-embedding-* http://cpu1:8000,http://cpu2:8000" \
MODEL_ROUTES_STRICT=true ./ferrum
```
</details>

<details>
<summary><b>4. Local models and Claude or Gemini behind one OpenAI endpoint</b></summary>

Keep your local models for everyday traffic and send the big ones to the cloud, with every client speaking OpenAI.
Ferrum translates requests and streams for Anthropic and Gemini, prices each answer and stops a key at its budget.
```bash
UPSTREAM_URLS=http://ollama:11434 \
MODEL_ROUTES="claude-* anthropic+https://api.anthropic.com; gemini-* gemini+https://generativelanguage.googleapis.com" \
ANTHROPIC_API_KEY=sk-ant-... GEMINI_API_KEY=... \
MODEL_PRICES="claude-sonnet-* 3 15; gemini-2.5-flash 0.30 2.50; llama* 0 0" KEY_SPEND_BUDGET=50/month ./ferrum
```
</details>

<details>
<summary><b>5. Give every team its own key and quota</b></summary>

Ollama and most model servers have no authentication. Put Ferrum in front: each team or service gets a named key and
a quota, you see who uses how many tokens in Grafana, and you can revoke a key without a restart.
```text
# /etc/ferrum/keys
web-app      sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08   rpm=600
data-team    sha256:60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752   rpm=120 tokens=2m/month spend=40/month
prometheus   sha256:fd61a03af4f77d870fc21e05e7e80678095c92d808cfb3b5c279ee04c74aca13   role=admin
```
</details>

<details>
<summary><b>6. Run it as a highly available cluster</b></summary>

Three or more replicas behind a load balancer, limits shared through Redis, rolling updates without dropped requests.
```bash
kubectl apply -k deploy/kubernetes
# or
helm install ferrum deploy/helm/ferrum --set keys.existingSecret=ferrum-keys
```
Add `OTEL_EXPORTER_OTLP_ENDPOINT` and every request becomes a trace from the load balancer to the model server.
See [Clustering](docs/CLUSTERING.md).
</details>

<details>
<summary><b>7. A hardened static server with automatic HTTPS</b></summary>

No AI at all? Ferrum is still a fast static and SPA server with gzip, brotli and zstd, precompressed files, strict
security headers, and certificates from Let's Encrypt renewed on their own.
```bash
PUBLIC_DIR=./dist ACME_DOMAINS=www.example.com ACME_CONTACT=you@example.com BIND=0.0.0.0:443 ./ferrum
```
</details>

## Quick start

```bash
# Build (Rust 1.88 or newer), or download a binary from the releases page
cargo build --release

# Run with a local Ollama backend
export KEY=$(openssl rand -hex 32)
API_KEYS=$KEY UPSTREAM_URLS=http://127.0.0.1:11434 ./target/release/ferrum
```

Open <http://localhost:8080> (your site) and <http://localhost:8080/_ferrum> (dashboard).

```bash
curl -N http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer $KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello!"}]}'
```

Or with Docker:

```bash
docker run -p 8080:8080 -e API_KEYS=$KEY -e UPSTREAM_URLS=http://host.docker.internal:11434 \
  --add-host host.docker.internal:host-gateway ghcr.io/ghostland-dev/ferrum:0.6.0
```

Before deploying, `ferrum --check-config` validates your settings and warns about risky ones.

## Endpoints

| Route | Access | Purpose |
|---|---|---|
| `/` and files in `PUBLIC_DIR` | public | Your website or web app |
| `/v1/*` | user key, quotas and rate limits | Proxy to the AI backends |
| `/healthz` | public | Liveness |
| `/readyz` | public | Readiness: `503` while draining or with no backend available |
| `/_ferrum` | public page, data needs a key | Dashboard |
| `/_ferrum/stats` | admin key | JSON statistics |
| `/_ferrum/usage` | admin key | Tokens, spend and budgets per key, for the whole cluster with Redis |
| `/metrics` | admin key | Prometheus metrics |

Full reference: [HTTP API](docs/API.md).

## Using Ferrum from your code

Any OpenAI-compatible client works by changing its base URL.

**Python (OpenAI SDK)**
```python
from openai import OpenAI
client = OpenAI(base_url="http://localhost:8080/v1", api_key=KEY)
for part in client.chat.completions.create(model="llama3", stream=True,
        messages=[{"role": "user", "content": "Hello"}]):
    print(part.choices[0].delta.content or "", end="")
```

**JavaScript**
```js
const res = await fetch("/v1/chat/completions", {
  method: "POST",
  headers: { "Content-Type": "application/json", Authorization: "Bearer " + KEY },
  body: JSON.stringify({ model: "llama3", stream: true, messages }),
});
for await (const chunk of res.body) render(new TextDecoder().decode(chunk));
```

The same code reaches Claude or Gemini when a [model route](docs/CONFIGURATION.md#anthropic-and-gemini-backends)
sends that model to an `anthropic+` or `gemini+` backend: only `model` changes.
```python
client.chat.completions.create(model="claude-sonnet-4-5", messages=[{"role": "user", "content": "Hello"}])
```

**Tokens and spend per key** (admin key)
```bash
curl -s -H "Authorization: Bearer $ADMIN_KEY" http://localhost:8080/_ferrum/usage
```

> A key in JavaScript served to the public is a public key. Call Ferrum from your own backend, or see
> [API keys in browsers](docs/SECURITY.md#api-keys-in-browsers).

## Project status

Every feature marked available below is covered by the end-to-end test suite, which runs the real binary against
real processes on each commit. The API may still change before 1.0; breaking changes are
always listed in the [changelog](CHANGELOG.md).

| Status | Feature |
|---|---|
| ✅ Available | Static files, SPA fallback, compression, precompressed files |
| ✅ Available | Streaming `/v1/*` proxy, round-robin and least-connections, failover, active health checks |
| ✅ Available | Named and hashed keys, admin role, per-key quotas, per-IP limits, Redis-shared limits |
| ✅ Available | Live reload of keys, backends and certificate; graceful drain |
| ✅ Available | Native HTTPS and HTTP/2, CORS, configurable security headers |
| ✅ Available | Prometheus histograms, per-backend and per-key metrics, JSON access logs, dashboard |
| ✅ Available | Optional response cache, `--check-config`, `hash-key` |
| ✅ Available | Docker image, static binaries, Kubernetes manifests, Helm chart, Prometheus alerts |
| ✅ Available | Routing by model name to different backend pools, strict mode, live reload of routes |
| ✅ Available | Token usage per key, backend and route, read from backend responses |
| ✅ Available | OpenTelemetry traces and metrics from the edge to the model server (OTLP over HTTP or gRPC, W3C trace context) |
| ✅ Available | Automatic certificates (ACME): TLS-ALPN-01, and DNS-01 with Cloudflare or a hook, wildcards included |
| ✅ Available | Token budgets per key (hour, day, week, month), token counts and certificates shared across the cluster through Redis |
| ✅ Available | Spend in money per key and route from your price table, money budgets per key, shared through Redis |
| ✅ Available | Translation of the OpenAI chat API to Anthropic and Gemini, streaming and tools included |
| 🔨 Next up | More built-in DNS providers for DNS-01 (Route 53, RFC 2136) |
| 🗓️ Planned | Token budgets per model route, and a warning metric when a key nears its budget |

Want to help with one of these? See [CONTRIBUTING.md](CONTRIBUTING.md).

## Documentation

| Guide | What's inside |
|---|---|
| [Configuration](docs/CONFIGURATION.md) | Every variable and default, keys file format, command line, signals |
| [Clustering](docs/CLUSTERING.md) | What is shared, Redis, readiness, rolling updates, sizing, checklist |
| [Deployment](docs/DEPLOYMENT.md) | Binaries, Docker, Compose, systemd, Kubernetes, Helm, HTTPS, proxies |
| [HTTP API](docs/API.md) | Routes, authentication, forwarded headers, status codes, streaming, timeouts |
| [Architecture](docs/ARCHITECTURE.md) | Request lifecycle, modules, health, live reload, design choices |
| [Observability](docs/OBSERVABILITY.md) | Every metric, PromQL, alert rules, dashboard, log format |
| [Security model](docs/SECURITY.md) | Defaults, threats covered and not covered, production checklist, key rotation |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | Start-up errors, 401, 403, 429, 502, buffering, deployments, Redis |
| [Development](docs/DEVELOPMENT.md) | Requirements, tests, CI, code tour, releases |

All of it is also on the [documentation website](https://ghostland-dev.github.io/ferrum/docs.html), with search.

## Tests

```bash
cargo test                                         # unit tests
cargo build --release && ./scripts/smoke.sh        # about 75 end-to-end checks
./scripts/acme-test.sh                             # automatic certificates against Pebble (Docker)
```

The end-to-end suite starts two fake AI backends, a fake OpenTelemetry collector, Ferrum, and when available Redis.
It checks authentication and roles, streaming, failover with a backend killed mid-test, health checks, quotas, live
reload, CORS, the cache, metrics, token usage, model routes, trace propagation and export, JSON logs, graceful drain,
HTTPS with HTTP/2, and limits shared between two instances. The ACME test gets a real certificate from Pebble, the
test server from Let's Encrypt.

## Project layout

```
ferrum/
├── src/                   # main, config, app, proxy, backends, keys, limits, cache, metrics
├── assets/                # logo and dashboard, embedded in the binary
├── public/                # default static site
├── scripts/               # end-to-end tests and fake backend
├── deploy/                # systemd, Caddyfile, Kubernetes, Helm chart, Prometheus alerts
├── docs/                  # guides and reference, also rendered on the website
├── site/                  # interactive documentation (GitHub Pages)
├── Dockerfile, Dockerfile.release, docker-compose.yml, .env.example, deny.toml
└── .github/               # CI, release, Pages, Dependabot, issue templates
```

## Performance

Ferrum runs on `tokio` and `hyper`, relays responses without buffering and keeps locks off the request path. No
benchmark figures are published here, because results depend on hardware and on the backends. Measure on your own
machines, for example with [`oha`](https://github.com/hatoo/oha):

```bash
oha -z 15s -c 200 http://localhost:8080/
```

## Known limitations

* No automatic certificates: provide them, or use cert-manager, certbot or Caddy.
* `/v1/*` request bodies are held in memory (up to `MAX_BODY_BYTES`), so very large uploads are not a good fit.
* Shared limits use fixed windows, which can briefly allow up to twice the limit across a window boundary.
* The response cache is per instance.
* No independent security audit has been done yet.

## Contributing

Issues and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first, and report
vulnerabilities privately as described in the [security policy](.github/SECURITY.md).

## License

[MIT](LICENSE)

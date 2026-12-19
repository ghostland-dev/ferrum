<p align="center">
  <img src="assets/logo-wordmark.svg" alt="Ferrum" width="520">
</p>

<p align="center">
  <b>A fast, secure, lightweight Rust web server with a built-in AI inference gateway.</b><br>
  One ~7 MB binary that serves your web app <i>and</i> puts your language models behind keys, limits and failover.
</p>

<p align="center">
  <a href="https://github.com/ghostland-dev/ferrum/actions/workflows/ci.yml"><img src="https://github.com/ghostland-dev/ferrum/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://ghostland-dev.github.io/ferrum/"><img src="https://img.shields.io/badge/docs-interactive-e2571c" alt="Interactive docs"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/status-v0.2%20beta-orange" alt="Status: v0.2 beta">
</p>

<p align="center">
  <a href="https://ghostland-dev.github.io/ferrum/"><b>Interactive documentation</b></a> ·
  <a href="docs/CONFIGURATION.md">Configuration</a> ·
  <a href="docs/API.md">HTTP API</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="docs/DEPLOYMENT.md">Deployment</a> ·
  <a href="docs/OBSERVABILITY.md">Observability</a> ·
  <a href="docs/SECURITY.md">Security</a> ·
  <a href="docs/TROUBLESHOOTING.md">Troubleshooting</a>
</p>

---

## Why Ferrum?

Putting a self-hosted model (Ollama, vLLM, llama.cpp, TGI…) behind a real web application usually means
stacking nginx, an auth proxy, a rate limiter and a metrics exporter, then tuning each one so streamed
tokens are not buffered. Ferrum does all of that in **one Rust process** with no runtime and no system
dependency. Drop it in front of your model, point it at your `public/` folder, and you are done.

## What Ferrum does that the usual stack doesn't

These are things you get **out of the box, with zero plugins**. Most of them can be rebuilt with other tools; the point is that you don't have to.

| | |
|---|---|
| **Web app + AI gateway in one binary** | Static site with SPA fallback *and* an OpenAI-compatible `/v1/*` proxy, from the same ~7 MB executable. No Python, no Node, no OpenSSL. |
| **Failover that never breaks a stream** | If a backend is down or answers 502/503/504, the request is replayed on the next one *before* any byte reaches the client. Once tokens start flowing, the stream is never replayed or duplicated. |
| **Zero-buffer streaming by default** | Responses are piped as they arrive and tagged `x-accel-buffering: no`, so nginx or Caddy in front won't hold tokens back either. |
| **Model is never exposed** | The client's `Authorization` header is never forwarded. Only `Content-Type` and `Accept` reach the backend, plus an optional upstream key that clients never see. |
| **Auth runs before rate limiting** | Unauthenticated traffic can't burn the rate-limit budget of real users, and is counted separately in `ferrum_unauthorized_total`. |
| **Distroless-ready health check** | `ferrum --healthcheck` probes the server itself, so Docker `HEALTHCHECK` works in an image with no shell and no curl. |
| **Built-in live dashboard** | `/_ferrum` shows traffic, failovers and backend health. It's CSP-clean (no inline script, no `innerHTML`) and the page holds no data until you enter a key. |
| **Constant-time key check** | Every request is compared against *all* keys without short-circuiting, so timing doesn't leak which key is close. |

### How it compares

Defaults without third-party plugins, as of v0.2. ✅ built in · ◐ possible with extra config, modules or plugins · — not provided.

| | **Ferrum** | nginx | Caddy | LiteLLM proxy | Ollama alone |
|---|:-:|:-:|:-:|:-:|:-:|
| Static site + SPA fallback | ✅ | ✅ | ✅ | — | — |
| Streaming AI reverse proxy | ✅ | ◐ | ✅ | ✅ | — |
| Failover across model backends | ✅ | ◐ | ✅ | ✅ | — |
| API-key auth (several keys) | ✅ | ◐ | ◐ | ✅ | — |
| Per-IP rate limiting | ✅ | ✅ | ◐ | ◐ | — |
| Prometheus metrics | ✅ | ◐ | ✅ | ◐ | — |
| Built-in dashboard | ✅ | — | — | ✅ | — |
| Automatic HTTPS | — | — | ✅ | — | — |
| Per-key quotas and budgets | — | — | — | ✅ | — |
| Translation between providers (OpenAI ↔ Anthropic ↔ …) | — | — | — | ✅ | — |
| Single static binary, no runtime | ✅ | ✅ | ✅ | — | ✅ |

**Where Ferrum is *not* the right tool:** if you need per-user budgets, spend tracking, or a unified API over
dozens of cloud providers, use LiteLLM. If you need automatic HTTPS, put Caddy in front of Ferrum
([recipe](docs/DEPLOYMENT.md#4-tls-with-caddy-recommended)). Ferrum is a pass-through gateway for
OpenAI-compatible backends, not a translation layer.

## Use cases

<details open>
<summary><b>1. Ship a chat app and its model together</b></summary>

Your React/Vue/Svelte build goes in `public/`, Ollama runs next to Ferrum, and only Ferrum publishes a port.
```bash
API_KEYS=$(openssl rand -hex 32) docker compose up -d --build
docker compose exec ollama ollama pull llama3
```
</details>

<details>
<summary><b>2. One endpoint for a pool of GPU servers</b></summary>

Spread load across several vLLM nodes. When one is restarted or out of memory, traffic moves to the others and the client never sees an error.
```bash
UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000,http://gpu3:8000 \
API_KEYS=team-a,team-b,ci BACKEND_COOLDOWN_SECS=15 ./ferrum
```
</details>

<details>
<summary><b>3. Share a local model with your team, safely</b></summary>

Ollama has no authentication. Put Ferrum in front: each team or tool gets its own key, abusive clients get `429`, and `/metrics` feeds your Grafana.
```bash
UPSTREAM_URLS=http://127.0.0.1:11434 API_KEYS=alice-key,bob-key,ci-key RATE_LIMIT_RPS=5 ./ferrum
```
</details>

<details>
<summary><b>4. Just a hardened static server</b></summary>

No AI at all? Ferrum is still a small, fast static/SPA server with gzip/brotli/zstd, precompressed files and strict security headers on every response.
```bash
PUBLIC_DIR=./dist ./ferrum
```
</details>

<details>
<summary><b>5. A sidecar in Kubernetes</b></summary>

`/healthz` and `/readyz` map directly to liveness and readiness probes, the image is distroless and non-root, and a read-only root filesystem works. See [Kubernetes](docs/DEPLOYMENT.md#5-kubernetes-excerpt).
</details>

## Quick start

```bash
# 1. Build (Rust 1.88 or newer)
cargo build --release

# 2. Run, with a local Ollama backend
API_KEYS=my-secret-key \
UPSTREAM_URLS=http://127.0.0.1:11434 \
./target/release/ferrum
```

Open <http://localhost:8080> (your site) and <http://localhost:8080/_ferrum> (dashboard).

```bash
curl -N http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer my-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hello!"}]}'
```

### With Docker

```bash
API_KEYS=my-secret-key docker compose up --build   # Ferrum + Ollama
```

## Endpoints

| Route | Access | Purpose |
|---|---|---|
| `/` and files in `./public` | public | Your website / web app |
| `/v1/*` | API key + rate limit | Proxy to the AI backends |
| `/healthz` | public | Liveness (always `ok`) |
| `/readyz` | public | 200 if at least one backend answers |
| `/_ferrum` | public page | Dashboard (enter the key in the page) |
| `/_ferrum/stats` | API key | JSON statistics |
| `/metrics` | API key | Prometheus metrics |

## Load balancing and failover

```
client ──► Ferrum ──► backend A  (try 1, round-robin)
                 └──► backend B  (try 2 if A is unreachable or returns 502/503/504)
```

* The request body is read into memory (capped by `MAX_BODY_BYTES`) so it can be replayed.
* A failing backend is **paused** for `BACKEND_COOLDOWN_SECS` seconds (10 by default), then tried again.
* Failover only happens **before** the response starts: a stream that has begun is never replayed.
* The response is never buffered; the first token reaches the client right away.

Try it in the [failover simulator](https://ghostland-dev.github.io/ferrum/#failover).

## Using Ferrum from your code

**JavaScript (browser or Node)**
```js
const res = await fetch("/v1/chat/completions", {
  method: "POST",
  headers: { "Content-Type": "application/json", Authorization: "Bearer " + KEY },
  body: JSON.stringify({ model: "llama3", stream: true, messages }),
});
for await (const chunk of res.body) process(new TextDecoder().decode(chunk));
```

**Python (official OpenAI SDK)**
```python
from openai import OpenAI
client = OpenAI(base_url="http://localhost:8080/v1", api_key="my-secret-key")
for part in client.chat.completions.create(model="llama3", stream=True,
        messages=[{"role": "user", "content": "Hello"}]):
    print(part.choices[0].delta.content or "", end="")
```

> Never put an API key in JavaScript that is served publicly. Call Ferrum from your own backend,
> or use short-lived per-user keys (see [docs/SECURITY.md](docs/SECURITY.md)).

## Project status

Ferrum is **beta (v0.2)**. Everything listed under *Available* is implemented and covered by the end-to-end test suite.

| Status | Feature |
|---|---|
| ✅ Available | Static files, SPA fallback, gzip/brotli/zstd, precompressed files |
| ✅ Available | Streaming `/v1/*` proxy, round-robin, automatic failover with cooldown |
| ✅ Available | Multiple API keys, per-IP rate limiting, load shedding, body and time limits |
| ✅ Available | Security headers, Prometheus metrics, JSON stats, live dashboard, `x-request-id` |
| ✅ Available | `/healthz`, `/readyz`, `--healthcheck`, `--version`, graceful shutdown |
| 🔨 Next up | Native TLS (rustls) so Ferrum can run without a proxy in front |
| 🔨 Next up | Latency histograms and per-backend counters in `/metrics` |
| 🗓️ Planned | Per-key quotas, key reload without restart |
| 🗓️ Planned | Optional response cache for identical non-streamed requests |
| 🗓️ Planned | Configuration hot reload |

Want to help with one of these? See [CONTRIBUTING.md](CONTRIBUTING.md).

## Documentation

| Guide | What's inside |
|---|---|
| [Configuration](docs/CONFIGURATION.md) | Every environment variable, default, CLI flag and fixed limit |
| [HTTP API](docs/API.md) | Routes, auth, forwarded headers, status codes, streaming, timeouts |
| [Architecture](docs/ARCHITECTURE.md) | Middleware stack, request lifecycle, design choices and limits |
| [Deployment](docs/DEPLOYMENT.md) | Docker, Compose, systemd, Caddy, nginx, Kubernetes |
| [Observability](docs/OBSERVABILITY.md) | Prometheus metrics, PromQL, alerts, dashboard, logs |
| [Security model](docs/SECURITY.md) | Threats covered and not covered, production checklist |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | Buffered tokens, 401/429/502/408, Docker networking, start-up errors |
| [Development](docs/DEVELOPMENT.md) | Requirements (Rust 1.88+), tests, CI, code tour, releases |

All of it is also on the [documentation website](https://ghostland-dev.github.io/ferrum/docs.html), with search.

## Tests

```bash
cargo test                                   # unit tests
cargo build --release && ./scripts/smoke.sh  # end to end: auth, streaming, failover, metrics, 429
```

`smoke.sh` starts two fake AI backends, kills one mid-test and checks that every request is still served.

## Project layout

```
ferrum/
├── src/main.rs            # the server (one file, ~700 lines)
├── assets/                # logo and dashboard (embedded in the binary)
├── public/                # your static site
├── scripts/               # smoke.sh + fake test backend
├── deploy/                # systemd unit, Caddyfile
├── docs/                  # guides and reference (also rendered on the website)
├── site/                  # interactive documentation (GitHub Pages)
├── Dockerfile · docker-compose.yml · .env.example
└── .github/               # CI, Pages, issue templates
```

## Performance

Ferrum runs on `tokio` and `hyper` (async I/O, no extra copy on the response path) and is built with
fat LTO. **No benchmark numbers are published here**: measure on your own hardware, for example with
[`oha`](https://github.com/hatoo/oha):

```bash
oha -z 15s -c 200 http://localhost:8080/
```

## Known limitations

* No built-in TLS yet: run Ferrum behind Caddy, nginx or a load balancer (see [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)).
* `/v1/*` request bodies are held in memory (up to `MAX_BODY_BYTES`), so it's not meant for very large uploads.
* Metrics are global counters, without latency histograms.
* Rate limiting is local to each instance.

## Contributing

Issues and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first, and report
vulnerabilities privately as described in [SECURITY.md](.github/SECURITY.md).

## License

[MIT](LICENSE)

# Configuration

Ferrum is configured with **environment variables** only (see `.env.example`).
The [interactive docs](https://ghostland-dev.github.io/ferrum/#configure) include a generator that
writes these for you.

| Variable | Default | Description |
|---|---|---|
| `BIND` | `0.0.0.0:8080` | Listen address. |
| `PUBLIC_DIR` | `public` | Static files folder; `index.html` is the SPA fallback. |
| `UPSTREAM_URLS` | `http://127.0.0.1:11434` | Comma-separated AI backends (`UPSTREAM_URL` is accepted for a single one). |
| `UPSTREAM_API_KEY` | *(empty)* | Key sent to the backends (`Authorization: Bearer …`). |
| `API_KEYS` | *(empty)* | Accepted keys, comma-separated (`API_KEY` is accepted). **Empty = open access** (a warning is logged at start-up). |
| `RATE_LIMIT_RPS` | `20` | Requests per second allowed per IP on `/v1/*` (burst = same value). |
| `TRUST_PROXY` | `false` | `true`: the client IP is read from `X-Forwarded-For` (first entry). **Only enable this behind a trusted proxy**, otherwise the header can be forged. |
| `MAX_CONCURRENCY` | `1024` | Maximum concurrent requests; beyond that, an immediate 503. |
| `MAX_BODY_BYTES` | `10485760` | Maximum request size (10 MiB). |
| `BACKEND_COOLDOWN_SECS` | `10` | How long a failing backend is paused. |
| `RUST_LOG` | `info` | Log level (`error`, `warn`, `info`, `debug`, `ferrum=debug,tower_http=info`…). |

## Command-line options

| Option | Effect |
|---|---|
| `--healthcheck` | Calls `/healthz` locally and exits with code 0 (healthy) or 1. Used by the Docker `HEALTHCHECK`. |
| `--version` | Prints the version. |

## Fixed values (change them in `src/main.rs`)

* `/v1/*` timeout: 300 s until the backend sends its response headers (`408` after that). A stream that has started is never cut by Ferrum.
* Backend connect timeout: 5 s (then failover to the next backend).
* Readiness check: 2 s per backend.
* CSP: `default-src 'self'` (adjust it if your site loads external resources).

## Examples

```bash
# Two vLLM backends, three keys, behind Caddy
UPSTREAM_URLS=http://gpu1:8000,http://gpu2:8000 \
API_KEYS=team-a-key,team-b-key,ci-key \
TRUST_PROXY=true RATE_LIMIT_RPS=50 ./ferrum
```

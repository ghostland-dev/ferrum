# Development

## Requirements

* Rust **1.88 or newer** (`rustup update stable`). The minimum comes from the locked dependencies and is declared as `rust-version` in `Cargo.toml`.
* For the end-to-end test: `bash`, `curl` and `python3`.
* No C toolchain beyond what Rust needs: TLS to backends uses rustls, not OpenSSL.

## Build and run

```bash
cargo run                                   # debug build, BIND=0.0.0.0:8080
cargo build --release                       # optimized build in target/release/ferrum
RUST_LOG=debug UPSTREAM_URLS=http://127.0.0.1:11434 cargo run
```

The release profile uses fat LTO, one codegen unit, `panic = "abort"` and symbol stripping. A release build takes a few minutes;
use debug builds while developing.

## Tests

```bash
cargo test                                   # unit tests
cargo build --release && ./scripts/smoke.sh  # end-to-end tests against the release binary
```

`scripts/smoke.sh` starts two fake backends (`scripts/fake_backend.py`, which streams three SSE tokens prefixed with its name),
starts Ferrum on port 18080, and checks:

* health, readiness, home page, dashboard, logo, security headers, `x-request-id`, `--healthcheck`;
* `401` without a key and with a wrong key, `200` with a second key, protected `/metrics`;
* round-robin: both backends serve requests;
* streaming: tokens arrive more than 50 ms apart instead of in one block;
* failover: after killing backend A, 6 requests in a row are all served by B, stats show a failover and A as down, `/metrics` agrees;
* rate limiting: a burst of 60 requests produces `429`s.

Set `BIN=path/to/ferrum` to test another binary.

## Continuous integration

`.github/workflows/ci.yml` runs on every push to `main` and on pull requests:

1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`
4. `cargo build --release --locked`
5. `./scripts/smoke.sh`

`.github/workflows/pages.yml` publishes the documentation site when `site/`, `docs/` or the logos change.

## Code tour

All the server code is in `src/main.rs` (about 700 lines), in this order:

| Section | What it contains |
|---|---|
| Shared state | `Backend` (URL + `down_until` atomic), `Metrics` (atomic counters), `AppState` (cloned into every handler) |
| Configuration | `env_or`, `env_first`, `env_parse`, `split_list` |
| `main` | CLI flags, config parsing, limiter purge task, router and middleware stack, graceful shutdown |
| Middlewares | `track` (counters, `x-request-id`), `auth` + `key_ok`, `rate_limit` + `client_ip`, `security_headers` |
| AI gateway | `proxy` (selection, failover, streaming), `ready` |
| Observability | `stats` (JSON), `metrics` + `prom` (Prometheus text), `json_escape` |
| Utilities | `healthcheck` (raw TCP probe), `shutdown_signal` |
| Tests | unit tests for keys, client IP, escaping and list parsing |

Other folders:

| Path | Purpose |
|---|---|
| `assets/` | Dashboard HTML/JS and logos, embedded with `include_str!` |
| `public/` | Default home page served from `PUBLIC_DIR` |
| `scripts/` | End-to-end test and fake backend |
| `deploy/` | systemd unit and Caddyfile |
| `docs/` | This documentation (also rendered on the website) |
| `site/` | The documentation website: plain HTML/CSS/JS, no build step |

### Design rules

* **Hot path without locks**: counters and backend state are atomics with `Relaxed` ordering.
* **No `unsafe`.**
* **Few dependencies**: metrics and JSON are formatted by hand. A new crate needs a good reason.
* **Every new setting** goes in `docs/CONFIGURATION.md`, `.env.example` and the configuration generator in `site/app.js`.

## Working on the documentation site

```bash
python3 -m http.server -d site 8000     # open http://localhost:8000
```

The docs viewer (`site/docs.html`) loads Markdown from `site/docs/`. That folder is filled by the Pages workflow
from `docs/` at deploy time, so to preview it locally run:

```bash
mkdir -p site/docs && cp docs/*.md site/docs/
```

`site/docs/` is git-ignored.

## Releasing

1. Update `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` follows.
2. Move the `Unreleased` entries in `CHANGELOG.md` under the new version with today's date.
3. Commit as `chore(release): X.Y.Z`, tag `vX.Y.Z`, push the tag.
4. Create the GitHub release from the changelog entry.

## Commit messages

[Conventional Commits](https://www.conventionalcommits.org/): `feat`, `fix`, `docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`,
with an optional scope such as `gateway`, `auth`, `metrics`, `site`.

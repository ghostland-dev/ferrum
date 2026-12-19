# Contributing to Ferrum

Thanks for taking the time to contribute. Bug reports, documentation fixes and pull requests are all welcome.

## Before you start

* For a bug, open an issue with the steps to reproduce, your Ferrum version (`ferrum --version`) and the backend you use.
* For a new feature, open an issue first so we can agree on the design. Ferrum tries hard to stay **one small binary with few dependencies**, so new crates need a good reason.
* The [project status table](README.md#project-status) lists what is planned. Comment on the matching issue if you want to take one.

## Development

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release && ./scripts/smoke.sh
cargo deny check            # optional locally, enforced in CI
```

You need Rust 1.88 or newer, a C compiler, `curl`, `python3` and `openssl`. Install `redis-server` to run the
cluster tests too. CI runs the same commands, plus a check with Rust 1.88 and a lint of the files in `deploy/`; a pull
request must pass all of them.

The documentation site lives in `site/` and is plain HTML/CSS/JS with no build step. Open `site/index.html`
in a browser, or run `python3 -m http.server -d site` and visit <http://localhost:8000>.

## Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org/):

```
feat(proxy): retry on 429 from upstream
fix(auth): reject empty bearer token
docs: explain TRUST_PROXY behind Cloudflare
```

Common types: `feat`, `fix`, `docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`.

## Code style

* Keep the hot path free of locks (atomics and `arc-swap`, no mutex).
* No `unsafe`.
* Any new environment variable must be validated in `src/config.rs` and documented in `docs/CONFIGURATION.md`,
  `.env.example` and the site's configuration generator (and the Helm chart when relevant).
* Never log a key or any other secret. Use key names.
* New behaviour needs a unit test, and an end-to-end check in `scripts/smoke.sh` when it involves the network.
* Behaviour visible over HTTP (routes, headers, status codes) must be reflected in `docs/API.md`.

See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for the code tour and release process.

By contributing, you agree that your contributions are licensed under the MIT license.

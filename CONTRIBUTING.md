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
```

CI runs the same commands; a pull request must pass all of them.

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

* Keep the hot path lock-free (atomics, no mutex).
* No `unsafe`.
* Any new environment variable must be documented in `docs/CONFIGURATION.md`, `.env.example` and the site's configuration generator.
* Behaviour visible over HTTP (routes, headers, status codes) must be reflected in `docs/API.md`.

See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for the code tour and release process.

By contributing, you agree that your contributions are licensed under the MIT license.

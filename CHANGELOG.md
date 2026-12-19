# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- Interactive documentation site published on GitHub Pages (configuration generator, failover simulator, endpoint explorer).
- Contribution guide, security policy, issue and pull request templates.
- Technical documentation: HTTP API reference, observability guide, troubleshooting guide and development guide.
- Documentation viewer with search on the website, rendered from `docs/`.
- `rust-version = "1.88"` declared in `Cargo.toml`.

### Changed
- Documentation, logs, dashboard and test output are now in English.

### Fixed
- The configuration guide now states that the 300 s `/v1/*` timeout applies until response headers, not to the whole stream.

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

[Unreleased]: https://github.com/ghostland-dev/ferrum/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/ghostland-dev/ferrum/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ghostland-dev/ferrum/releases/tag/v0.1.0

<p align="center"><img src="assets/logo-wordmark.svg" alt="Ferrum" width="480"></p>

# Ferrum

A fast, secure and lightweight Rust web server with a built-in AI inference gateway.

* Static files with SPA fallback and gzip / brotli / zstd compression
* Streaming reverse proxy on `/v1/*` for Ollama, vLLM, llama.cpp or TGI, with no response buffering
* Bearer API key, per-IP rate limiting, body and time limits, load shedding
* Round-robin load balancing with automatic failover across several backends
* Multiple API keys, checked in constant time
* Hardened security headers on every response
* Prometheus metrics, live dashboard at `/_ferrum`, `--healthcheck` for distroless images

## Quick start

```bash
cargo build --release
API_KEYS=my-secret-key UPSTREAM_URLS=http://127.0.0.1:11434 ./target/release/ferrum
```

```bash
curl -N http://localhost:8080/v1/chat/completions -H "Authorization: Bearer my-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"model":"llama3","stream":true,"messages":[{"role":"user","content":"Hi"}]}'
```

Run `cargo test` and `./scripts/smoke.sh` for the end-to-end tests.
No TLS built in: run it behind Caddy or nginx.

See [docs/](docs/) for configuration, architecture, deployment and security.

## License

MIT

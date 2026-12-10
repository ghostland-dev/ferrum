# Deployment

## 1. Docker

```bash
docker build -t ferrum .
docker run -d --name ferrum -p 8080:8080 \
  -e API_KEYS=$(openssl rand -hex 32) \
  -e UPSTREAM_URLS=http://host.docker.internal:11434 \
  -v $PWD/public:/public:ro ferrum
```

The final image is `distroless` (no shell), runs as non-root and ships a `HEALTHCHECK` based on
`ferrum --healthcheck`.

## 2. Docker Compose (Ferrum + Ollama)

```bash
export API_KEYS=$(openssl rand -hex 32)
docker compose up -d --build
docker compose exec ollama ollama pull llama3
```

Only Ferrum publishes a port; Ollama stays on the internal network.
For an NVIDIA GPU, add a device reservation to `ollama` (see the Docker Compose "gpus" documentation).

## 3. systemd (bare binary)

```bash
sudo install -m 755 target/release/ferrum /usr/local/bin/ferrum
sudo useradd --system --no-create-home ferrum
sudo mkdir -p /var/www/ferrum /etc/ferrum
sudo cp deploy/ferrum.service /etc/systemd/system/
sudo cp .env.example /etc/ferrum/ferrum.env   # then edit the values
sudo systemctl enable --now ferrum
```

The unit applies systemd hardening (`NoNewPrivileges`, `ProtectSystem=strict`, and so on).

## 4. TLS with Caddy (recommended)

See `deploy/Caddyfile`: automatic HTTPS (Let's Encrypt) and `flush_interval -1` so streaming is not buffered.
With this setup, run Ferrum with `BIND=127.0.0.1:8080` and `TRUST_PROXY=true`.

### nginx

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_buffering off;          # required for token streaming
    proxy_read_timeout 300s;
    proxy_set_header X-Forwarded-For $remote_addr;
}
```

## 5. Kubernetes (excerpt)

```yaml
containers:
  - name: ferrum
    image: registry.example.com/ferrum:0.2.0
    env:
      - { name: UPSTREAM_URLS, value: "http://vllm:8000" }
      - { name: TRUST_PROXY,   value: "true" }
      - name: API_KEYS
        valueFrom: { secretKeyRef: { name: ferrum, key: api-keys } }
    ports: [{ containerPort: 8080 }]
    livenessProbe:  { httpGet: { path: /healthz, port: 8080 } }
    readinessProbe: { httpGet: { path: /readyz,  port: 8080 } }
    securityContext: { readOnlyRootFilesystem: true, runAsNonRoot: true, allowPrivilegeEscalation: false }
```

## 6. Monitoring

Prometheus:

```yaml
scrape_configs:
  - job_name: ferrum
    metrics_path: /metrics
    authorization: { type: Bearer, credentials: "<one of your API_KEYS>" }
    static_configs: [{ targets: ["ferrum:8080"] }]
```

Useful alerts: `ferrum_backend_up == 0`, `rate(ferrum_failovers_total[5m]) > 0`,
an unusually high `rate(ferrum_unauthorized_total[5m])`.

## 7. System tuning

* Open files: `LimitNOFILE=65536` (already in the systemd unit) or `ulimit -n 65536`.
* Build for your CPU: `RUSTFLAGS="-C target-cpu=native" cargo build --release`.
* Static musl binary: `rustup target add x86_64-unknown-linux-musl && cargo build --release --target x86_64-unknown-linux-musl`.

# Deployment

Ferrum ships as one binary or one container image. Pick the setup that matches your infrastructure; every file
mentioned here is in the [`deploy`](../deploy) folder and was checked with its own tool (`kubectl kustomize`,
`helm lint`, `promtool`, `caddy validate`, `systemd-analyze`).

Before any deployment, validate the configuration:

```bash
ferrum --check-config
```

## Release binaries

Each [release](https://github.com/ghostland-dev/ferrum/releases) has Linux binaries for x86_64 and aarch64, statically
linked with musl so they run on any distribution, plus a `SHA256SUMS` file.

```bash
curl -LO https://github.com/ghostland-dev/ferrum/releases/download/v0.6.0/ferrum-0.6.0-x86_64-linux.tar.gz
curl -LO https://github.com/ghostland-dev/ferrum/releases/download/v0.6.0/SHA256SUMS
sha256sum -c SHA256SUMS --ignore-missing
tar xzf ferrum-0.6.0-x86_64-linux.tar.gz
./ferrum --version
```

## Docker

```bash
docker run -d --name ferrum -p 8080:8080 \
  -e API_KEYS=$(openssl rand -hex 32) \
  -e UPSTREAM_URLS=http://host.docker.internal:11434 \
  --add-host host.docker.internal:host-gateway \
  --read-only --cap-drop ALL \
  ghcr.io/ghostland-dev/ferrum:0.6.0
```

The image is built on distroless (no shell, no package manager), runs as a non-root user, logs in JSON and has a
`HEALTHCHECK` based on `ferrum --healthcheck`. It is published for `linux/amd64` and `linux/arm64`. To serve your own
site, mount it on `/public`.

To build it yourself: `docker build -t ferrum .`

For Claude or Gemini behind the same endpoint, add the routes and provider keys, and prices if you want spend:

```bash
  -e MODEL_ROUTES="claude-* anthropic+https://api.anthropic.com" \
  -e ANTHROPIC_API_KEY=sk-ant-... \
  -e MODEL_PRICES="claude-sonnet-* 3 15; llama* 0 0" \
```

## Docker Compose

```bash
export API_KEYS=$(openssl rand -hex 32)
docker compose up -d --build
docker compose exec ollama ollama pull llama3
```

Only Ferrum publishes a port; Ollama is reachable only through it. Start with `--profile cluster` to add Redis, then
set `REDIS_URL=redis://redis:6379` and scale with `docker compose up -d --scale ferrum=3` behind your load balancer.
For an NVIDIA GPU, add a device reservation to the `ollama` service. The Compose file also passes `MODEL_ROUTES`,
`ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `MODEL_PRICES` and `KEY_SPEND_BUDGET` from your shell or a `.env` file, so
cloud models and spend tracking need no edit to it.

## systemd

```bash
sudo install -m 755 ferrum /usr/local/bin/ferrum
sudo useradd --system --no-create-home ferrum
sudo mkdir -p /var/www/ferrum /etc/ferrum
sudo cp deploy/ferrum.service /etc/systemd/system/
sudo cp .env.example /etc/ferrum/ferrum.env     # then edit it
sudo chmod 640 /etc/ferrum/ferrum.env && sudo chgrp ferrum /etc/ferrum/ferrum.env
sudo systemctl enable --now ferrum
```

The unit validates the configuration before starting (`ExecStartPre=ferrum --check-config`), applies systemd's
sandboxing options, and maps `systemctl reload ferrum` to `SIGHUP`, which reloads the keys, the backend list, the
model routes, the price table and the certificate without dropping connections. Put `ANTHROPIC_API_KEY` and
`GEMINI_API_KEY` in `/etc/ferrum/ferrum.env`, which only root and the `ferrum` group can read.

## Kubernetes

Plain manifests with kustomize:

```bash
# 1. Your backends
$EDITOR deploy/kubernetes/backends.txt
# 2. Your keys (see deploy/kubernetes/secret.example.yaml)
kubectl create secret generic ferrum-keys \
  --from-file=keys=./keys \
  --from-literal=admin-keys="$(openssl rand -hex 32)" \
  --from-literal=redis-url="redis://:password@redis:6379"
#    optional, for anthropic+ and gemini+ backends:
#    --from-literal=anthropic-api-key=sk-ant-... --from-literal=gemini-api-key=...
# 3. Deploy
kubectl apply -k deploy/kubernetes
```

This creates a Deployment with 3 replicas spread across nodes, a Service, a PodDisruptionBudget (at least 2 pods
available) and a HorizontalPodAutoscaler (3 to 12 pods on CPU). Pods run read-only, non-root, with every capability
dropped and the default seccomp profile. The keys file and the backend list are mounted from the Secret and the
ConfigMap, so `kubectl apply` of a new list reaches running pods without a restart.

Or with Helm:

```bash
helm install ferrum deploy/helm/ferrum \
  --set keys.existingSecret=ferrum-keys \
  --set backends='{http://vllm-0:8000,http://vllm-1:8000}' \
  --set autoscaling.enabled=true
```

Cloud models and prices go in the values too; prices are quoted so YAML keeps them as written:

```yaml
modelRoutes:
  - { pattern: "claude-*", backends: [anthropic+https://api.anthropic.com] }
modelPrices:
  - { pattern: "claude-sonnet-*", input: "3", output: "15" }
env:
  KEY_SPEND_BUDGET: 50/month
keys:
  existingSecret: ferrum-keys   # with an anthropic-api-key entry
```

If your cluster restricts egress, allow the pods to reach `api.anthropic.com` and
`generativelanguage.googleapis.com` on port 443.

See [`values.yaml`](../deploy/helm/ferrum/values.yaml) for every option, including the Prometheus Operator
`ServiceMonitor`. For behaviour across replicas (shared limits, rolling updates, readiness), read
[Clustering](CLUSTERING.md).

## HTTPS

### Automatic certificates in Ferrum

For a single server with a public name, Ferrum can get and renew its own certificates from Let's Encrypt:

```bash
ACME_DOMAINS=ai.example.com ACME_CONTACT=ops@example.com ACME_CACHE_DIR=/var/lib/ferrum/acme \
BIND=0.0.0.0:443 ferrum
```

1. Point the DNS record of each domain to the server and open port 443. Port 80 is not used.
2. Start once with `ACME_DIRECTORY=letsencrypt-staging` and check the logs for `certificate issued for …`.
3. Remove `ACME_DIRECTORY` and restart to get a trusted certificate. Staging and production files live side by side in the cache.

Keep `ACME_CACHE_DIR` on persistent storage: in Docker, a volume (`-v ferrum-acme:/var/lib/ferrum/acme`); with the
systemd unit, `StateDirectory=ferrum` gives you `/var/lib/ferrum`. Renewal happens in the background about 30 days
before expiry, with no restart. Behind a cloud load balancer or an ingress that terminates TLS, this mode can't work:
use the load balancer's certificates or cert-manager instead.

### Wildcard certificates, private servers and clusters (DNS-01)

With `ACME_CHALLENGE=dns-01`, Ferrum proves control of the domain with a TXT record instead of a connection on port
443. The server doesn't need to be reachable from the internet, wildcard names work, and with `ACME_STORE=redis`
several instances share one certificate (see [Clustering](CLUSTERING.md#https-in-a-cluster)).

```bash
# Cloudflare: token with Zone:Read and DNS:Edit
ACME_DOMAINS='*.ai.example.com,ai.example.com' ACME_CHALLENGE=dns-01 \
ACME_DNS_PROVIDER=cloudflare CLOUDFLARE_API_TOKEN=... ACME_CONTACT=ops@example.com ferrum

# Any other DNS: your own program
ACME_DOMAINS=ai.internal.example.com ACME_CHALLENGE=dns-01 \
ACME_DNS_PROVIDER=exec ACME_DNS_HOOK=/etc/ferrum/dns-hook.sh ferrum
```

The hook is called as `dns-hook.sh set _acme-challenge.ai.internal.example.com <value>` and later with `unset` and the
same arguments. For a wildcard and its base name, `set` is called twice for the same name with two values; both
records must exist at the same time. An example with `nsupdate` (RFC 2136):

```sh
#!/bin/sh
# dns-hook.sh: set|unset NAME VALUE
case "$1" in
  set)   op="update add $2. 60 IN TXT \"$3\"" ;;
  unset) op="update delete $2. 60 IN TXT \"$3\"" ;;
esac
printf 'server ns1.example.com\n%s\nsend\n' "$op" | nsupdate -k /etc/ferrum/tsig.key
```

`ACME_DNS_WAIT_SECS` (20 s) is the pause between setting the records and asking the certificate authority to check
them; raise it if your DNS takes longer to publish changes.

### Your own certificate in Ferrum

```bash
TLS_CERT_FILE=/etc/ferrum/fullchain.pem TLS_KEY_FILE=/etc/ferrum/privkey.pem BIND=0.0.0.0:443 ferrum
```

HTTP/2 is negotiated automatically. When certbot or cert-manager renews the files, Ferrum loads the new certificate
within `RELOAD_INTERVAL_SECS`, without dropping connections. To bind port 443 as a non-root user, uncomment
`AmbientCapabilities=CAP_NET_BIND_SERVICE` in the systemd unit.

### Behind Caddy

[`deploy/Caddyfile`](../deploy/Caddyfile) gets certificates from Let's Encrypt automatically and disables buffering
so tokens stream through. Run Ferrum with `BIND=127.0.0.1:8080 TRUST_PROXY=true`.

### Behind nginx

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_buffering off;          # required for token streaming
    proxy_read_timeout 300s;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Request-Id $request_id;
}
```

### Behind a cloud load balancer

Set `TRUST_PROXY=true` and make sure the instances are reachable only from the load balancer (security group or
network policy). Configure the health check on `/readyz` and raise the idle timeout above your longest generation
(AWS ALB defaults to 60 seconds, which can cut long streams).

## Monitoring

Scrape `/metrics` with an admin key and load the alert rules from
[`deploy/prometheus/alerts.yml`](../deploy/prometheus/alerts.yml). For traces, set
`OTEL_EXPORTER_OTLP_ENDPOINT` to your OpenTelemetry collector (for example `http://otel-collector.observability:4318`
in Kubernetes). With prices set, `ferrum_key_spend_total` and `ferrum_route_spend_total` give spend per key and
route, and the `FerrumUnpricedResponses` alert tells you when a model has no price. Details in
[Observability](OBSERVABILITY.md).

## System tuning

* Open files: `LimitNOFILE=65536` is set in the systemd unit; raise it for many thousands of concurrent streams.
* Build for your CPU: `RUSTFLAGS="-C target-cpu=native" cargo build --release`.
* Keep `MAX_CONCURRENCY` in line with what your backends can actually queue.

## Upgrading

Read the [changelog](../CHANGELOG.md) before upgrading: breaking changes are listed under each version. With 2 or more
replicas and the drain settings above, a rolling update drops no request.

### From 0.5 to 0.6

No breaking change; spend tracking and translation stay off until configured. Things to know:

* `/_ferrum/stats` and `/_ferrum/usage` have new fields (`spend`, `currency`, `spend_budget`, `provider`…), added
  after the existing ones. Parsers that read JSON by key are unaffected.
* The Helm chart now always sets `MODEL_PRICES_FILE` (empty unless `modelPrices` is set) and reads the optional
  `anthropic-api-key` and `gemini-api-key` entries of the keys Secret.
* Give every replica the same price table, or spend budgets shared through Redis are charged at different prices.

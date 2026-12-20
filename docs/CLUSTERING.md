# Running Ferrum as a cluster

Ferrum instances don't talk to each other and keep no state on disk, so you scale by running more of them behind a
load balancer. This page covers what is shared, what isn't, and how to roll out changes without dropping requests.

```mermaid
flowchart LR
    clients(["Clients"]) --> lb["Load balancer<br/>checks /readyz"]
    lb --> f1["Ferrum 1"] & f2["Ferrum 2"] & f3["Ferrum 3"]
    subgraph shared ["Shared by all instances"]
        redis[("Redis<br/>limits, budgets,<br/>usage, certificates")]
        files[/"ConfigMap and Secret<br/>keys, backends,<br/>routes, prices"/]
    end
    subgraph upstream ["Backends"]
        gpus["GPU servers<br/>vLLM, Ollama..."]
        cloud["Anthropic, Gemini<br/>(anthropic+, gemini+)"]
    end
    f1 & f2 & f3 <--> shared
    f1 & f2 & f3 --> upstream
```

Prometheus scrapes `/metrics` on every instance, and each exports its own traces and metrics over OTLP.

## What each instance does on its own

| Concern | Without Redis | With `REDIS_URL` |
|---|---|---|
| Per-IP rate limit | Enforced per instance: with N instances a client can get up to N × `RATE_LIMIT_RPS` | Shared: the limit applies to the whole cluster |
| Per-key quota (`rpm`) | Per instance | Shared |
| Backend health | Each instance tracks its own view (passive failures and active checks) | Same, by design: an instance that can't reach a backend shouldn't use it, even if others can |
| Response cache | Per instance | Per instance |
| Metrics | Per instance, labelled with `instance` in `ferrum_build_info` | Same; aggregate them in Prometheus |
| Keys, backends, model routes | Read from the environment and files on each instance | Same; distribute the files with a ConfigMap, Secret or config management |
| Token counters | Per instance | Prometheus counters per instance; `/_ferrum/usage` shows cluster totals kept in Redis |
| Token budgets (`tokens=`) | Per instance: with N instances a key can use up to N × its budget | Shared: the budget applies to the whole cluster |
| Spend and spend budgets (`spend=`) | Per instance, like token budgets | Shared: totals in Redis, budgets apply to the whole cluster |
| Automatic certificates | One instance only (TLS-ALPN-01), or each instance orders its own (DNS-01) | With `ACME_CHALLENGE=dns-01` and `ACME_STORE=redis`: one certificate for the cluster |
| Traces | Each instance exports its own spans | Same; spans of one request share a trace id across instances and backends |

## Shared limits with Redis

```bash
REDIS_URL=redis://redis.internal:6379 RATE_LIMIT_RPS=20 KEY_RATE_LIMIT_RPM=600 ./ferrum
```

* Each request costs one round trip to Redis (an atomic `INCR` and `EXPIRE`), with a 250 ms timeout.
* Limits use fixed windows: one second for IPs, one minute for keys. At the boundary between two windows a client can
  briefly get up to twice the limit; set the values with that in mind.
* Redis keys look like `ferrum:ip:<ip>:<window>` and `ferrum:key:<name>:<window>` and expire on their own. Change
  `REDIS_PREFIX` to share one Redis between environments.
* Use `rediss://` for TLS and put the password in the URL (`redis://:password@host:6379`). Keep the URL in a secret.
* If Redis is down or slow, `REDIS_FAIL_OPEN=true` (default) switches each instance to its local limits and keeps
  serving; `REDIS_FAIL_OPEN=false` answers `503 rate limiter unavailable` instead. Watch `ferrum_redis_errors_total`
  and `ferrum_shared_limits`.
* Ferrum reconnects automatically, with a backoff of up to 10 seconds.
* Token budgets read the key's window counter (`ferrum:tokens:<name>:<period>:<id>`) before each request and add the
  tokens of each response to it afterwards, in the background. Counts kept in Redis are therefore slightly behind
  during bursts, and a key can go a little over its budget across the cluster. Totals per key are kept in the hash
  `ferrum:usage:<name>`.
* Spend budgets work the same way with `ferrum:spend:<name>:<period>:<id>`, counted in 10⁻⁹ of the currency, and the
  spend total is the `spend` field of the same hash. Give every instance the same `MODEL_PRICES` (or the same
  `MODEL_PRICES_FILE`), otherwise they price the same answers differently.

Any Redis-compatible server works (Redis, Valkey, KeyDB, managed services such as ElastiCache or Memorystore).

### What Ferrum keeps in Redis

Every key starts with `REDIS_PREFIX` (`ferrum:` by default). Nothing else is stored, and every counter expires on its
own except the usage totals and the certificate store.

```mermaid
erDiagram
    direction LR
    IP_WINDOW {
        key name "ip:IP:SECOND"
        int value "requests in that second"
        ttl expiry "2 s"
    }
    KEY_WINDOW {
        key name "key:NAME:MINUTE"
        int value "requests in that minute"
        ttl expiry "120 s"
    }
    TOKEN_WINDOW {
        key name "tokens:NAME:PERIOD:ID"
        int value "tokens in the budget window"
        ttl expiry "end of window + 1 day"
    }
    SPEND_WINDOW {
        key name "spend:NAME:PERIOD:ID"
        int value "nanos of currency in the window"
        ttl expiry "end of window + 1 day"
    }
    USAGE {
        key name "usage:NAME (hash)"
        int prompt "since counting started"
        int completion "since counting started"
        int spend "nanos of currency"
    }
    ACME_LOCK {
        key name "acme:lock:ID"
        string owner "instance holding the order"
        ttl expiry "10 min"
    }
    ACME_STORE {
        key name "acme:FILE"
        bytes value "certificate, private key, ACME account"
    }
    CLIENT_IP ||--o{ IP_WINDOW : "IP limit"
    API_KEY ||--o{ KEY_WINDOW : "quota"
    API_KEY ||--o{ TOKEN_WINDOW : "token budget"
    API_KEY ||--o{ SPEND_WINDOW : "spend budget"
    API_KEY ||--|| USAGE : "totals"
    CERTIFICATE ||--o| ACME_LOCK : "while ordering"
    CERTIFICATE ||--|{ ACME_STORE : "stored as"
```

`PERIOD` is `hour`, `day`, `week` or `month` and `ID` the number of the window, so a new window starts from zero
without anything being deleted. Delete `usage:NAME` to reset a key's totals.

## Health and readiness

* `/healthz` answers `200` as long as the process serves requests. Use it for liveness.
* `/readyz` answers `503` while the instance is draining, or when no backend is available. Use it for readiness.
* With `HEALTH_CHECK_INTERVAL_SECS` set, readiness follows the health checks, so a node whose GPUs are all down is taken
  out of rotation by your load balancer until one comes back.

## Rolling deployments without errors

When an instance receives `SIGTERM`:

1. `/readyz` starts answering `503` and `ferrum_draining` becomes `1`.
2. Ferrum keeps serving for `DRAIN_SECS`, which gives the load balancer time to notice and stop sending new requests.
3. It stops accepting connections and waits up to `SHUTDOWN_TIMEOUT_SECS` for requests and streams in progress.
4. It exits.

In Kubernetes, set `DRAIN_SECS` a little above `readinessProbe.periodSeconds × failureThreshold`, and
`terminationGracePeriodSeconds` above `DRAIN_SECS + SHUTDOWN_TIMEOUT_SECS`. The manifests in
[`deploy/kubernetes`](../deploy/kubernetes) use 10, 60 and 75 seconds, which suits generations of up to a minute.

## Changing keys and backends without a restart

Mount the keys file, the backend file and the routes file from a Secret or ConfigMap. Kubernetes updates mounted files in place,
Ferrum notices within `RELOAD_INTERVAL_SECS` and swaps the new version in atomically. A file with an error is
refused and the previous version stays active, so a bad edit can't lock everyone out. You can also force a reload
with `kill -HUP`.

Remember that every instance reloads on its own: for a few seconds some instances may run the old keys and others
the new ones. When you rotate a key, add the new one first, move clients over, then remove the old one.

## HTTPS in a cluster

Terminate TLS at your load balancer or ingress (with cert-manager in Kubernetes), or give each instance the same
certificate files through a Secret: Ferrum reloads them when they change.

With the default TLS-ALPN-01 challenge, automatic certificates are meant for a single instance: with several
instances behind one name, the certificate authority's validation connection can reach an instance other than the one
that placed the order, and issuance fails.

The DNS-01 challenge doesn't have this problem, because the proof is a DNS record, not a connection. With Redis, the
instances also share the certificate:

```bash
ACME_DOMAINS='*.ai.example.com,ai.example.com' ACME_CHALLENGE=dns-01 \
ACME_DNS_PROVIDER=cloudflare CLOUDFLARE_API_TOKEN=... \
ACME_STORE=redis REDIS_URL=rediss://:password@redis.internal:6380 ./ferrum
```

```mermaid
sequenceDiagram
    participant A as Ferrum A
    participant B as Ferrum B
    participant R as Redis
    participant CA as Let's Encrypt
    participant DNS as DNS provider
    A->>R: certificate in acme:*? none
    A->>R: SET acme:lock:ID NX EX 600
    R-->>A: OK, A orders
    B->>R: SET acme:lock:ID NX
    R-->>B: taken, B waits
    A->>CA: new order
    CA-->>A: DNS-01 challenge
    A->>DNS: TXT _acme-challenge record
    CA->>DNS: checks the record
    A->>CA: finalize
    CA-->>A: certificate
    A->>DNS: remove TXT record
    A->>R: release lock, store certificate and key
    B->>R: load certificate (checked every 10 s)
```

* The instance that finds no valid certificate takes a lock in Redis (`ferrum:acme:lock:<id>`, expires after 10
  minutes), orders the certificate and stores it with the ACME account in `ferrum:acme:*`. The others wait and load it.
* Every instance checks Redis at least once an hour, so a renewal made by one is picked up by all.
* Renewal starts after two thirds of the certificate's lifetime (day 60 of 90).
* An instance that starts while Redis is down retries; HTTPS connections fail until it has a certificate.
* The private key is stored in Redis unencrypted. See [Security](SECURITY.md).

## Request ids across services

Every response has an `x-request-id`. Ferrum generates ids that start with a per-instance prefix, so they are unique
across the cluster, and forwards the id to the backend in the same header. With `TRUST_PROXY=true`, an id set by your
ingress or API gateway is kept as is, so one id follows the request from the edge to the model server and appears in
every log line.

## Sizing

* Ferrum itself uses little CPU; the backends do the work. Start with 2 or 3 instances for availability, then scale on
  `ferrum_active_streams` or CPU.
* `MAX_CONCURRENCY` limits requests per instance. Set it so that instances × `MAX_CONCURRENCY` stays within what your
  backends can queue.
* Long streams keep connections open. Raise the open files limit (`LimitNOFILE`, or the container runtime default) if
  you expect thousands of concurrent streams per instance.

## Checklist

- [ ] At least 2 instances behind a load balancer, spread across nodes or zones
- [ ] `REDIS_URL` set if limits, quotas or token budgets must hold for the whole cluster
- [ ] HTTPS from your load balancer, shared certificate files, or `ACME_CHALLENGE=dns-01` with `ACME_STORE=redis`
- [ ] Liveness on `/healthz`, readiness on `/readyz`
- [ ] `DRAIN_SECS` and `terminationGracePeriodSeconds` set as above
- [ ] `HEALTH_CHECK_INTERVAL_SECS` and `HEALTH_CHECK_PATH` set for your backends
- [ ] Keys in `API_KEYS_FILE` as `sha256:` hashes, from a Secret
- [ ] `ADMIN_KEYS` separate from user keys, used by Prometheus only
- [ ] `LOG_FORMAT=json` and logs shipped to your log platform
- [ ] Prometheus scraping every instance, alerts from [Observability](OBSERVABILITY.md#suggested-alerts)
- [ ] `OTEL_EXPORTER_OTLP_ENDPOINT` pointing to a collector if you use traces, `OTEL_TRACES_SAMPLER_ARG` lowered for high traffic
- [ ] TLS at the load balancer, or the same certificate files on every instance (not `ACME_DOMAINS`)
- [ ] A PodDisruptionBudget so node maintenance never takes every instance down at once

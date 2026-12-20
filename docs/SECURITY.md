# Security model

This page lists what Ferrum protects against, what it leaves to other layers, and the settings to check before going
to production. To report a vulnerability, see the [security policy](../.github/SECURITY.md).

## Defaults

A fresh Ferrum with no configuration is closed:

* With no API key configured, `/v1/*`, `/metrics` and `/_ferrum/stats` answer `401`. Opening them requires
  `ALLOW_ANONYMOUS=true` explicitly.
* Keys shorter than 16 characters are refused at start-up.
* Every response carries a strict Content Security Policy, HSTS, `X-Frame-Options: DENY`, `nosniff`,
  `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy` and `Permissions-Policy`.
* `X-Forwarded-For`, incoming request ids and incoming trace contexts (`traceparent`) are ignored unless `TRUST_PROXY=true`.
* Request bodies are capped at 10 MiB, concurrency at 1024, and each IP at 20 requests per second on `/v1/*`.

## Threats and mitigations

| Threat | Mitigation |
|---|---|
| Unauthorized use of the models | API keys required. Keys are held as SHA-256 digests and compared in constant time with every stored digest, so timing reveals nothing. |
| Stolen keys file or config | The keys file accepts `sha256:` digests, so it can hold no secret at all. `ferrum hash-key` reads from standard input, keeping keys out of shell history. |
| Monitoring credential reused for the API | `ADMIN_KEYS` are separate: admin keys can read metrics but get `403` on `/v1/*`, user keys get `403` on metrics. |
| One client starving the others | Per-key quotas (`rpm`), per-IP rate limit and per-key token budgets (`tokens=`), shared across the cluster with Redis. |
| Runaway cost from one key | Token budgets refuse a key with `429` once it has used N tokens in an hour, day, week or month, and spend budgets (`spend=`) once it has spent an amount of money at your prices. The request that crosses the budget still completes, so set budgets with some margin. |
| Cloud provider keys | `ANTHROPIC_API_KEY` and `GEMINI_API_KEY` are sent only to backends with the matching `anthropic+` or `gemini+` prefix, never to clients, and never logged. Keep them in a secret, and give them a spending limit at the provider as a second line of defence. |
| Application-level DoS | Concurrency cap with immediate `503`, body size limit, timeouts on headers and on silent backends, unauthenticated requests rejected before rate limiting so they can't consume real users' quotas. |
| Client credentials leaking to backends | Header allow-list: the client's `Authorization`, `x-api-key` and cookies are never forwarded. A separate `UPSTREAM_API_KEY` can be sent instead. |
| Response cache leaking data between tenants | Cache entries are scoped per key name; only `200` non-streamed answers are stored; off by default. |
| Eavesdropping | Native TLS 1.2 and 1.3 with rustls (no OpenSSL), HTTP/2, post-quantum hybrid key exchange (X25519MLKEM768) offered first to clients that support it. HSTS by default. |
| Log injection or secret leakage in logs | Keys never appear in logs or metrics, only key names. Incoming request ids are validated (charset and length) before being reused. |
| Secrets or prompts leaking into traces | Spans hold the method, path, status, key name, model name, backend address and token counts. Never the key, headers, prompt or answer. Tracing is off unless you set an endpoint. |
| Forged trace context | An incoming `traceparent` is ignored unless `TRUST_PROXY=true`, so outside clients can't attach requests to your traces or force sampling. |
| Certificate private keys on disk | With `ACME_DOMAINS`, the ACME account key and certificate keys are written to `ACME_CACHE_DIR` (DNS-01 files are created with mode `600`). Give that folder to the Ferrum user only (`chmod 700`), and back it up like any private key. |
| Certificate private keys in Redis | With `ACME_STORE=redis`, the certificate key and ACME account key are stored in Redis **unencrypted**. Anyone who can read that Redis can impersonate your domains. Use a Redis reachable only by Ferrum, with a password or ACL and TLS (`rediss://`), and keep it out of shared caches. |
| DNS API token | The Cloudflare token can change DNS records. Scope it to Zone:Read and DNS:Edit on the zones Ferrum needs, and keep it in a secret. A hook (`ACME_DNS_HOOK`) is run without a shell, with the record name and value as arguments. |
| XSS, clickjacking, MIME sniffing | Strict CSP (scripts from `'self'` only), `X-Frame-Options: DENY`, `nosniff`. The dashboard builds its DOM with `textContent` only. |
| Bad configuration pushed live | Every reload is fully validated; an invalid file is refused and the previous version stays active. `--check-config` lets CI catch errors before deployment. |
| Memory corruption | Ferrum's own code contains no `unsafe` block. |
| Vulnerable dependencies | `cargo audit` and `cargo deny` run in CI on every push and every week, Dependabot proposes updates. |
| Compromised container or host | Distroless image without shell, non-root user, read-only root filesystem and dropped capabilities in the provided Compose, Kubernetes and Helm files, hardened systemd unit (`systemd-analyze security` exposure 1.9). |

## What Ferrum does not do

Be clear about these before relying on Ferrum alone:

* **DNS-01 supports Cloudflare and hooks only.** Other DNS providers need a small script (`ACME_DNS_HOOK`) that calls
  their API or a tool such as `nsupdate`.
* **No user accounts, OAuth or JWT.** Authentication is by API key. For per-user identity, put your own service or an
  identity-aware proxy in front and give each service its own key.
* **No inspection of prompts or answers.** There is no content filtering, PII redaction or prompt-injection detection.
* **No WAF.** Use your cloud provider's or a dedicated one if you need request filtering.
* **No encryption at rest.** Ferrum stores nothing on disk, except the ACME cache when automatic certificates are on.
  Certificates kept in Redis are not encrypted either.
* **Spend is an estimate.** It uses the prices you configure; it is not read from the provider's bill, and discounts
  such as cached input are not applied. Compare with your invoices and keep a limit at the provider too.
* **Token budgets are not exact.** Usage is known only when a response ends, so concurrent requests and the request
  that crosses the limit can go over it. They protect against runaway use, not as exact billing.
* **Rate limit windows are approximate.** Redis windows are fixed, so a client can briefly reach up to twice the limit
  across a window boundary.
* **No independent security audit** has been done yet. The code is small (about 8,700 lines of Rust, tests included) and open to review.

## Production checklist

- [ ] Keys generated with `openssl rand -hex 32`, stored as `sha256:` digests in `API_KEYS_FILE`, mounted from a secret
- [ ] One key per client or service, so you can revoke and monitor them separately
- [ ] `ADMIN_KEYS` set and used only by Prometheus and operators
- [ ] HTTPS on, with `TLS_CERT_FILE` / `TLS_KEY_FILE`, `ACME_DOMAINS` or a proxy in front
- [ ] `TRUST_PROXY=true` **only** if Ferrum is reachable solely through that proxy
- [ ] Backends on a private network, never reachable without going through Ferrum
- [ ] `KEY_RATE_LIMIT_RPM`, `RATE_LIMIT_RPS`, `MAX_BODY_BYTES`, `MAX_CONCURRENCY` sized for your traffic
- [ ] `REDIS_URL` set when limits must hold across instances, Redis itself protected by a password and TLS (`rediss://`)
- [ ] `CACHE_TTL_SECS` left at `0` unless your requests are deterministic
- [ ] `CONTENT_SECURITY_POLICY` adjusted if your site loads external scripts, fonts or images
- [ ] `--check-config` run in your deployment pipeline
- [ ] Alerts from `deploy/prometheus/alerts.yml` loaded, including `FerrumConfigReloadFailed`
- [ ] Image or binary updated when a release fixes a security issue (watch the repository's releases)

## API keys in browsers

A key embedded in public JavaScript is public. For a consumer web app, call `/v1/*` from your own backend. If a
browser app must call Ferrum directly (an internal tool, for example), set `CORS_ALLOWED_ORIGINS` to its exact
origin, give it a dedicated key with a low `rpm` quota, and rotate that key regularly.

## Key rotation

1. Add the new key to the keys file under a new name. Every instance picks it up within `RELOAD_INTERVAL_SECS`.
2. Move clients to the new key. `ferrum_key_requests_total{key="old-name"}` tells you when the old one is no longer used.
3. Remove the old line. It is rejected from the next reload on.

## Verifying releases

Release binaries come with a `SHA256SUMS` file, and container images on GHCR are built by GitHub Actions with
provenance attestations and an SBOM:

```bash
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify oci://ghcr.io/ghostland-dev/ferrum:0.5.0 --owner ghostland-dev
```

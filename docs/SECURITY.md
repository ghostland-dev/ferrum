# Security model

## What Ferrum does

| Threat | Mitigation |
|---|---|
| Unauthorized access to models | Bearer API keys, constant-time comparison against every key (no timing leak) |
| Abuse / application-level DoS | Per-IP rate limit, concurrency cap with 503 load shedding, body size limit, timeouts |
| Client key leaking upstream | Header allow-list; the client's `Authorization` is dropped |
| XSS / clickjacking / sniffing | CSP `default-src 'self'`, `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy`, `Permissions-Policy`, COOP |
| HTTPS downgrade | `Strict-Transport-Security` (2 years) |
| Memory corruption | Safe Rust; no `unsafe` block in Ferrum's code |
| Data leaking through the dashboard | The page is public but empty; data comes from `/_ferrum/stats`, which needs a key |
| Limiter memory growth | Expired entries are purged periodically |
| Compromised container | Distroless image, non-root user, `read_only`, `cap_drop: ALL` in the compose file |

## What Ferrum does not do

* **No TLS yet**: deploy behind Caddy, nginx or a load balancer that terminates HTTPS. Without TLS, API keys travel in clear text.
* **No per-key quotas** and no live revocation: changing `API_KEYS` needs a restart.
* **No WAF** and no inspection of prompt contents.
* **Rate limiting is local** to each instance.

## Production checklist

- [ ] `API_KEYS` set with long random keys: `openssl rand -hex 32`
- [ ] HTTPS terminated upstream (see `deploy/Caddyfile`)
- [ ] `TRUST_PROXY=true` **only** if Ferrum can be reached solely through your proxy; otherwise leave it `false`
- [ ] AI backends not publicly exposed (private network / unpublished port)
- [ ] `RATE_LIMIT_RPS`, `MAX_BODY_BYTES`, `MAX_CONCURRENCY` tuned to your load
- [ ] `/metrics` and `/_ferrum/stats` reachable only from your admin network if possible
- [ ] CSP reviewed if your site loads external scripts, fonts or images
- [ ] Regular updates: `cargo update` then `cargo audit`

## API keys and browsers

A key embedded in public JavaScript is a public key. For a consumer web app, call `/v1/*` from
**your own backend**, or put a service in front of Ferrum that issues short-lived per-user keys.

## Reporting a vulnerability

See [.github/SECURITY.md](../.github/SECURITY.md).

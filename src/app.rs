//! Shared state, middlewares, admin endpoints and the router.

use std::{
    fmt::Write as _,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
    Router,
};
use tower::{limit::GlobalConcurrencyLimitLayer, load_shed::LoadShedLayer, ServiceBuilder};
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, CorsLayer},
    limit::RequestBodyLimitLayer,
    services::{ServeDir, ServeFile},
    timeout::TimeoutLayer,
};
use tracing::{field::Empty, info, info_span, Instrument, Span};

use crate::{
    backends::Pool,
    cache::Cache,
    config::Config,
    keys::{KeyEntry, KeyStore, Registry, Role},
    limits::{BudgetState, Decision, Limits},
    metrics::{self, json_escape, label, Metrics},
    pricing::{money, Prices},
    proxy, telemetry,
};

pub struct Shared {
    pub cfg: Config,
    pub client: reqwest::Client,
    pub pool: Arc<Pool>,
    pub keys: ArcSwap<KeyStore>,
    pub registry: Registry,
    pub limits: Arc<Limits>,
    pub metrics: Arc<Metrics>,
    pub cache: Option<Cache>,
    /// The price table, reloaded live from `MODEL_PRICES_FILE`.
    pub prices: ArcSwap<Prices>,
    pub draining: AtomicBool,
    pub instance: String,
    headers: Vec<(HeaderName, HeaderValue)>,
}

pub type AppState = Arc<Shared>;

/// Request id, available to handlers through request extensions.
#[derive(Clone)]
pub struct RequestId(pub Arc<str>);

/// Client IP after `TRUST_PROXY` handling.
#[derive(Clone, Copy)]
pub struct ClientIp(pub IpAddr);

/// Authenticated caller, if any (absent with `ALLOW_ANONYMOUS`).
#[derive(Clone)]
pub struct Caller(pub KeyEntry);

/// Response extensions read by the access log.
#[derive(Clone)]
pub struct LogKey(pub Arc<str>);
#[derive(Clone)]
pub struct LogBackend(pub String);
#[derive(Clone, Copy)]
pub struct LogCache(pub &'static str);
#[derive(Clone)]
pub struct LogModel(pub Arc<str>);

impl Shared {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: Config,
        client: reqwest::Client,
        pool: Arc<Pool>,
        keys: KeyStore,
        registry: Registry,
        limits: Arc<Limits>,
        metrics: Arc<Metrics>,
        prices: Prices,
        instance: String,
    ) -> Self {
        let mut headers = vec![
            ("x-content-type-options", "nosniff".to_string()),
            ("x-frame-options", "DENY".into()),
            ("referrer-policy", "no-referrer".into()),
            ("cross-origin-opener-policy", "same-origin".into()),
            (
                "permissions-policy",
                "camera=(), microphone=(), geolocation=()".into(),
            ),
        ];
        if cfg.hsts_max_age > 0 {
            headers.push((
                "strict-transport-security",
                format!("max-age={}; includeSubDomains", cfg.hsts_max_age),
            ));
        }
        if let Some(csp) = &cfg.csp {
            headers.push(("content-security-policy", csp.clone()));
        }
        let headers = headers
            .into_iter()
            .filter_map(|(k, v)| {
                Some((HeaderName::from_static(k), HeaderValue::from_str(&v).ok()?))
            })
            .collect();
        let cache = cfg
            .cache_ttl
            .map(|ttl| Cache::new(ttl, cfg.cache_max_entries, cfg.cache_max_body));
        Self {
            client,
            pool,
            keys: ArcSwap::from_pointee(keys),
            registry,
            limits,
            metrics,
            cache,
            prices: ArcSwap::from_pointee(prices),
            draining: AtomicBool::new(false),
            instance,
            headers,
            cfg,
        }
    }
}

/// Short id that differs between instances, so request ids are unique across a cluster.
pub fn instance_id() -> String {
    let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    let seed = format!(
        "{host}{}{:?}",
        std::process::id(),
        std::time::SystemTime::now()
    );
    crate::keys::to_hex(&crate::keys::sha256(seed.as_bytes())[..3])
}

pub fn client_ip(trust_proxy: bool, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    if !trust_proxy {
        return peer;
    }
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(peer)
}

fn valid_request_id(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

fn plain(code: StatusCode, msg: &'static str) -> Response {
    (
        code,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        msg,
    )
        .into_response()
}

// ───────────────────────────── middlewares ─────────────────────────────

/// Counters, request id, latency histogram and access log.
async fn track(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let start = Instant::now();
    let m = &s.metrics;
    m.requests.inc();
    m.in_flight.fetch_add(1, Relaxed);

    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let ip = client_ip(s.cfg.trust_proxy, peer, req.headers());
    let inbound = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| s.cfg.trust_proxy && valid_request_id(v));
    let id: Arc<str> = match inbound {
        Some(v) => v.into(),
        None => format!(
            "{}-{:x}-{:x}",
            s.instance,
            m.now_ms(),
            m.next_id.fetch_add(1, Relaxed)
        )
        .into(),
    };
    req.extensions_mut().insert(RequestId(id.clone()));
    req.extensions_mut().insert(ClientIp(ip));
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    let route = route_of(&path);
    let span = if s.cfg.otel_endpoint.is_some() && path != "/healthz" && path != "/readyz" {
        let span = info_span!(
            target: telemetry::TARGET,
            "request",
            otel.name = %format!("{method} {route}"),
            otel.kind = "server",
            otel.status_code = Empty,
            http.request.method = %method,
            http.route = route,
            url.path = %path,
            http.response.status_code = Empty,
            client.address = %ip,
            ferrum.request_id = %id,
            ferrum.key = Empty,
        );
        // Like request ids, a trace context is only accepted from a trusted proxy.
        if s.cfg.trust_proxy {
            telemetry::continue_trace(&span, req.headers());
        }
        span
    } else {
        Span::none()
    };
    let trace_id = telemetry::trace_id(&span);

    let mut res = next.run(req).instrument(span.clone()).await;

    span.record("http.response.status_code", res.status().as_u16());
    if res.status().is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    if let Some(k) = res.extensions().get::<LogKey>() {
        span.record("ferrum.key", &*k.0);
    }
    m.in_flight.fetch_sub(1, Relaxed);
    let elapsed = start.elapsed();
    m.request_duration.observe(elapsed);
    telemetry::record_request(
        method.as_str(),
        route,
        res.status().as_u16(),
        elapsed.as_secs_f64(),
    );
    if let Ok(v) = HeaderValue::from_str(&id) {
        res.headers_mut()
            .insert(HeaderName::from_static("x-request-id"), v);
    }
    // Probes run every few seconds and would drown the access log; they are still counted in metrics.
    if s.cfg.access_log && path != "/healthz" && path != "/readyz" {
        let ext = res.extensions();
        info!(
            target: "ferrum::access",
            request_id = %id,
            client_ip = %ip,
            method = %method,
            path = %path,
            status = res.status().as_u16(),
            duration_ms = (elapsed.as_secs_f64() * 1000.0 * 10.0).round() / 10.0,
            key = ext.get::<LogKey>().map(|k| &*k.0).unwrap_or("-"),
            backend = ext.get::<LogBackend>().map(|b| b.0.as_str()).unwrap_or("-"),
            cache = ext.get::<LogCache>().map(|c| c.0).unwrap_or("-"),
            model = ext.get::<LogModel>().map(|m| &*m.0).unwrap_or("-"),
            trace_id = trace_id.as_deref().unwrap_or("-"),
            "request"
        );
    }
    res
}

fn bearer(headers: &HeaderMap) -> Option<&[u8]> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().as_bytes())
        .or_else(|| headers.get("x-api-key").map(|v| v.as_bytes()))
}

/// Returns the caller, or the response to send when access is refused.
fn authenticate(s: &Shared, headers: &HeaderMap, need: Role) -> Result<Option<KeyEntry>, Response> {
    let keys = s.keys.load();
    if keys.is_empty() {
        if s.cfg.allow_anonymous {
            return Ok(None);
        }
        s.metrics.unauthorized.inc();
        return Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "unauthorized: no API key is configured on this server",
        )
            .into_response());
    }
    let entry = bearer(headers).and_then(|t| keys.verify(t)).cloned();
    let Some(entry) = entry else {
        s.metrics.unauthorized.inc();
        return Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "unauthorized",
        )
            .into_response());
    };
    match (need, entry.role) {
        (Role::User, Role::Admin) => Err(plain(
            StatusCode::FORBIDDEN,
            "forbidden: admin keys cannot call /v1",
        )),
        (Role::Admin, Role::User) if keys.has_admin => Err(plain(
            StatusCode::FORBIDDEN,
            "forbidden: an admin key is required",
        )),
        _ => Ok(Some(entry)),
    }
}

async fn auth_admin(State(s): State<AppState>, req: Request, next: Next) -> Response {
    match authenticate(&s, req.headers(), Role::Admin) {
        Err(r) => r,
        Ok(k) => {
            let mut res = next.run(req).await;
            if let Some(k) = k {
                res.extensions_mut().insert(LogKey(k.name));
            }
            res
        }
    }
}

/// Authentication, per-key quota, then per-IP rate limit.
async fn auth_api(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let caller = match authenticate(&s, req.headers(), Role::User) {
        Err(r) => return r,
        Ok(c) => c,
    };
    if let Some(k) = &caller {
        k.stats.requests.fetch_add(1, Relaxed);
        match s.limits.check_key(k).await {
            Decision::Allow => {}
            Decision::Deny => {
                k.stats.rate_limited.fetch_add(1, Relaxed);
                s.metrics.rate_limited.inc();
                let mut r = (
                    StatusCode::TOO_MANY_REQUESTS,
                    [
                        (header::RETRY_AFTER, "60"),
                        (HeaderName::from_static("x-ratelimit-scope"), "key"),
                    ],
                    "rate limited: quota for this API key exceeded",
                )
                    .into_response();
                r.extensions_mut().insert(LogKey(k.name.clone()));
                return r;
            }
            Decision::Unavailable => {
                return plain(StatusCode::SERVICE_UNAVAILABLE, "rate limiter unavailable")
            }
        }
    }
    let budget = match &caller {
        None => None,
        Some(k) => match s.limits.budget(k).await {
            Err(()) => return plain(StatusCode::SERVICE_UNAVAILABLE, "rate limiter unavailable"),
            Ok(b) => b,
        },
    };
    if let (Some(k), Some(b)) = (&caller, &budget) {
        if b.exceeded() {
            k.stats.budget_exceeded.fetch_add(1, Relaxed);
            s.metrics.rate_limited.inc();
            let mut r = (
                StatusCode::TOO_MANY_REQUESTS,
                [
                    (header::CONTENT_TYPE, "application/json".to_string()),
                    (header::RETRY_AFTER, b.window.seconds_left(crate::budget::now()).to_string()),
                    (HeaderName::from_static("x-ratelimit-scope"), "tokens".into()),
                ],
                format!(
                    r#"{{"error":{{"message":"token budget of this API key used up: {} tokens used, {} allowed per {}","type":"tokens","code":"token_budget_exceeded"}}}}"#,
                    b.used,
                    b.limit,
                    b.window.period.as_str()
                ),
            )
                .into_response();
            budget_headers(r.headers_mut(), b);
            r.extensions_mut().insert(LogKey(k.name.clone()));
            return r;
        }
    }
    if let Some(k) = &caller {
        match s.limits.spend_budget(k).await {
            Err(()) => return plain(StatusCode::SERVICE_UNAVAILABLE, "rate limiter unavailable"),
            Ok(Some(b)) if b.exceeded() => {
                k.stats.spend_exceeded.fetch_add(1, Relaxed);
                s.metrics.rate_limited.inc();
                let mut r = (
                    StatusCode::TOO_MANY_REQUESTS,
                    [
                        (header::CONTENT_TYPE, "application/json".to_string()),
                        (header::RETRY_AFTER, b.window.seconds_left(crate::budget::now()).to_string()),
                        (HeaderName::from_static("x-ratelimit-scope"), "spend".into()),
                    ],
                    format!(
                        r#"{{"error":{{"message":"spend budget of this API key used up: {} {cur} spent, {} {cur} allowed per {}","type":"insufficient_quota","code":"spend_budget_exceeded"}}}}"#,
                        money(b.used),
                        money(b.limit),
                        b.window.period.as_str(),
                        cur = s.cfg.currency,
                    ),
                )
                    .into_response();
                r.extensions_mut().insert(LogKey(k.name.clone()));
                return r;
            }
            Ok(_) => {}
        }
    }
    let ip = req
        .extensions()
        .get::<ClientIp>()
        .map(|c| c.0)
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    match s.limits.check_ip(ip).await {
        Decision::Allow => {}
        Decision::Deny => {
            s.metrics.rate_limited.inc();
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [
                    (header::RETRY_AFTER, "1"),
                    (HeaderName::from_static("x-ratelimit-scope"), "ip"),
                ],
                "rate limited",
            )
                .into_response();
        }
        Decision::Unavailable => {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "rate limiter unavailable")
        }
    }
    let name = caller.as_ref().map(|k| k.name.clone());
    if let Some(k) = caller {
        req.extensions_mut().insert(Caller(k));
    }
    let mut res = next.run(req).await;
    if let Some(b) = &budget {
        budget_headers(res.headers_mut(), b);
    }
    if let Some(n) = name {
        res.extensions_mut().insert(LogKey(n));
    }
    res
}

/// A fixed set of route names, so spans and metrics never get one label per URL.
fn route_of(path: &str) -> &'static str {
    match path {
        "/healthz" => "/healthz",
        "/readyz" => "/readyz",
        "/metrics" => "/metrics",
        "/_ferrum/stats" => "/_ferrum/stats",
        "/_ferrum/usage" => "/_ferrum/usage",
        p if p.starts_with("/v1/") => "/v1/*",
        p if p.starts_with("/_ferrum") => "/_ferrum",
        _ => "static",
    }
}

/// The same header names as OpenAI, so existing clients can read them.
fn budget_headers(h: &mut HeaderMap, b: &BudgetState) {
    let reset = b.window.seconds_left(crate::budget::now());
    for (k, v) in [
        ("x-ratelimit-limit-tokens", b.limit.to_string()),
        ("x-ratelimit-remaining-tokens", b.remaining().to_string()),
        ("x-ratelimit-reset-tokens", format!("{reset}s")),
    ] {
        if let Ok(v) = HeaderValue::from_str(&v) {
            h.insert(HeaderName::from_static(k), v);
        }
    }
}

async fn security_headers(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    for (k, v) in &s.headers {
        h.insert(k.clone(), v.clone());
    }
    res
}

// ───────────────────────────── handlers ─────────────────────────────

/// Ready when not draining and at least one backend is available.
async fn ready(State(s): State<AppState>) -> Response {
    if s.draining.load(Relaxed) {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "draining");
    }
    if s.cfg.health_interval.is_some() {
        return if s.pool.any_up() {
            plain(StatusCode::OK, "ready")
        } else {
            plain(StatusCode::SERVICE_UNAVAILABLE, "no backend available")
        };
    }
    for b in s.pool.all().iter() {
        if s.client
            .get(&b.base)
            .timeout(s.cfg.health_timeout)
            .send()
            .await
            .is_ok()
        {
            return plain(StatusCode::OK, "ready");
        }
    }
    plain(StatusCode::SERVICE_UNAVAILABLE, "no backend reachable")
}

fn fmt_q(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x}"),
        Some(_) => "\"+Inf\"".into(),
        None => "null".into(),
    }
}

async fn stats(State(s): State<AppState>) -> Response {
    let m = &s.metrics;
    let backends: Vec<String> = s
        .pool
        .all()
        .iter()
        .map(|b| {
            format!(
                r#"{{"url":"{}","up":{},"active":{},"requests":{},"errors":{},"ttfb_p50":{},"ttfb_p95":{},"prompt_tokens":{},"completion_tokens":{},"provider":"{}"}}"#,
                json_escape(&b.url),
                s.pool.is_up(b),
                b.active.load(Relaxed).max(0),
                b.requests.get(),
                b.errors.get(),
                fmt_q(b.ttfb.quantile(0.5)),
                fmt_q(b.ttfb.quantile(0.95)),
                b.tokens.prompt.get(),
                b.tokens.completion.get(),
                b.provider.as_str(),
            )
        })
        .collect();
    let keys: Vec<String> = s
        .registry
        .snapshot()
        .iter()
        .map(|(n, st)| {
            format!(
                r#"{{"name":"{}","requests":{},"rate_limited":{},"budget_exceeded":{},"prompt_tokens":{},"completion_tokens":{},"spend":{},"spend_exceeded":{}}}"#,
                json_escape(n),
                st.requests.load(Relaxed),
                st.rate_limited.load(Relaxed),
                st.budget_exceeded.load(Relaxed),
                st.prompt_tokens.load(Relaxed),
                st.completion_tokens.load(Relaxed),
                money(st.spend.load(Relaxed)),
                st.spend_exceeded.load(Relaxed)
            )
        })
        .collect();
    let groups = s.pool.groups();
    let routes: Vec<String> = groups
        .iter()
        .map(|g| {
            format!(
                r#"{{"name":"{}","requests":{},"prompt_tokens":{},"completion_tokens":{},"spend":{},"backends":[{}]}}"#,
                json_escape(&g.name),
                g.stats.requests.get(),
                g.stats.tokens.prompt.get(),
                g.stats.tokens.completion.get(),
                money(g.stats.spend.get()),
                g.backends
                    .iter()
                    .map(|b| format!("\"{}\"", json_escape(&b.url)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .collect();
    let (prompt, completion, spend) = groups.iter().fold((0, 0, 0), |(p, c, m), g| {
        (
            p + g.stats.tokens.prompt.get(),
            c + g.stats.tokens.completion.get(),
            m + g.stats.spend.get(),
        )
    });
    let body = format!(
        r#"{{"version":"{}","instance":"{}","uptime_secs":{},"draining":{},"requests":{},"in_flight":{},"active_streams":{},"proxied":{},"upstream_errors":{},"failovers":{},"rate_limited":{},"unauthorized":{},"cache_hits":{},"cache_misses":{},"shared_limits":{},"tracing":{},"prompt_tokens":{},"completion_tokens":{},"spend":{},"currency":"{}","unpriced":{},"backends":[{}],"routes":[{}],"keys":[{}]}}"#,
        env!("CARGO_PKG_VERSION"),
        s.instance,
        m.now_ms() / 1000,
        s.draining.load(Relaxed),
        m.requests.get(),
        m.in_flight.load(Relaxed).max(0),
        m.active_streams.load(Relaxed).max(0),
        m.proxied.get(),
        m.upstream_errors.get(),
        m.failovers.get(),
        m.rate_limited.get(),
        m.unauthorized.get(),
        m.cache_hits.get(),
        m.cache_misses.get(),
        s.limits.shared(),
        s.cfg.otel_endpoint.is_some(),
        prompt,
        completion,
        money(spend),
        s.cfg.currency,
        m.unpriced.get(),
        backends.join(","),
        routes.join(","),
        keys.join(",")
    );
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// Token usage and budgets of every user key. With Redis the numbers cover the whole
/// cluster; otherwise they are this instance's.
async fn usage(State(s): State<AppState>) -> Response {
    let keys: Vec<KeyEntry> = s
        .keys
        .load()
        .entries
        .iter()
        .filter(|k| k.role == Role::User)
        .cloned()
        .collect();
    let cluster = s.limits.cluster_usage(&keys).await;
    let now = crate::budget::now();
    let rows: Vec<String> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let window = k.budget.map(|b| b.period.window(now));
            let spend_window = k.spend_budget.map(|b| b.period.window(now));
            let (prompt, completion, used, spend, spend_used) = match &cluster {
                Some(c) => (
                    c[i].prompt,
                    c[i].completion,
                    c[i].window_used,
                    c[i].spend,
                    c[i].spend_window_used,
                ),
                None => (
                    k.stats.prompt_tokens.load(Relaxed),
                    k.stats.completion_tokens.load(Relaxed),
                    window.map(|w| k.stats.budget_used.get(&w)),
                    k.stats.spend.load(Relaxed),
                    spend_window.map(|w| k.stats.spend_used.get(&w)),
                ),
            };
            let spend_budget = match (k.spend_budget, spend_window, spend_used) {
                (Some(b), Some(w), Some(used)) => format!(
                    r#"{{"amount":{},"period":"{}","used":{},"remaining":{},"resets_at":{}}}"#,
                    money(b.nanos),
                    b.period.as_str(),
                    money(used),
                    money(b.nanos.saturating_sub(used)),
                    w.end
                ),
                _ => "null".into(),
            };
            let budget = match (k.budget, window, used) {
                (Some(b), Some(w), Some(used)) => format!(
                    r#"{{"tokens":{},"period":"{}","used":{},"remaining":{},"resets_at":{}}}"#,
                    b.tokens,
                    b.period.as_str(),
                    used,
                    b.tokens.saturating_sub(used),
                    w.end
                ),
                _ => "null".into(),
            };
            format!(
                r#"{{"name":"{}","prompt_tokens":{},"completion_tokens":{},"spend":{},"budget":{},"spend_budget":{}}}"#,
                json_escape(&k.name),
                prompt,
                completion,
                money(spend),
                budget,
                spend_budget
            )
        })
        .collect();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!(
            r#"{{"scope":"{}","currency":"{}","keys":[{}]}}"#,
            if cluster.is_some() {
                "cluster"
            } else {
                "instance"
            },
            s.cfg.currency,
            rows.join(",")
        ),
    )
        .into_response()
}

async fn prometheus(State(s): State<AppState>) -> Response {
    let m = &s.metrics;
    let mut o = String::with_capacity(8 * 1024);
    let _ = writeln!(o, "# HELP ferrum_build_info Build information\n# TYPE ferrum_build_info gauge\nferrum_build_info{{version=\"{}\",instance=\"{}\"}} 1", env!("CARGO_PKG_VERSION"), s.instance);
    metrics::single(
        &mut o,
        "ferrum_requests_total",
        "HTTP requests received",
        "counter",
        m.requests.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_in_flight_requests",
        "Requests being processed, until response headers",
        "gauge",
        m.in_flight.load(Relaxed).max(0),
    );
    metrics::single(
        &mut o,
        "ferrum_active_streams",
        "Proxied responses still streaming",
        "gauge",
        m.active_streams.load(Relaxed).max(0),
    );
    metrics::single(
        &mut o,
        "ferrum_proxied_total",
        "Requests sent to the AI gateway",
        "counter",
        m.proxied.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_upstream_errors_total",
        "Backend connection failures",
        "counter",
        m.upstream_errors.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_failovers_total",
        "Failovers to another backend",
        "counter",
        m.failovers.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_rate_limited_total",
        "Requests rejected with 429",
        "counter",
        m.rate_limited.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_unauthorized_total",
        "Requests rejected with 401",
        "counter",
        m.unauthorized.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_cache_hits_total",
        "Responses served from the cache",
        "counter",
        m.cache_hits.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_cache_misses_total",
        "Cacheable requests not found in the cache",
        "counter",
        m.cache_misses.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_cache_entries",
        "Entries in the response cache",
        "gauge",
        s.cache.as_ref().map(|c| c.len()).unwrap_or(0),
    );
    metrics::single(
        &mut o,
        "ferrum_redis_errors_total",
        "Failed Redis operations",
        "counter",
        m.redis_errors.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_shared_limits",
        "1 if rate limits are currently shared through Redis",
        "gauge",
        s.limits.shared() as u8,
    );
    metrics::single(
        &mut o,
        "ferrum_health_check_failures_total",
        "Failed active health checks",
        "counter",
        m.health_check_failures.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_config_reloads_total",
        "Successful configuration reloads",
        "counter",
        m.reloads.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_config_reload_errors_total",
        "Rejected configuration reloads",
        "counter",
        m.reload_errors.get(),
    );
    metrics::single(
        &mut o,
        "ferrum_draining",
        "1 while the instance is shutting down",
        "gauge",
        s.draining.load(Relaxed) as u8,
    );
    metrics::single(
        &mut o,
        "ferrum_uptime_seconds",
        "Uptime",
        "gauge",
        m.now_ms() / 1000,
    );
    metrics::header(
        &mut o,
        "ferrum_request_duration_seconds",
        "Time until response headers, all routes",
        "histogram",
    );
    m.request_duration
        .render(&mut o, "ferrum_request_duration_seconds", "");

    let backends = s.pool.all();
    type Series = (&'static str, &'static str, &'static str);
    let per_backend: [Series; 4] = [
        (
            "ferrum_backend_up",
            "1 if the backend is available",
            "gauge",
        ),
        (
            "ferrum_backend_active_requests",
            "Requests using the backend, streams included",
            "gauge",
        ),
        (
            "ferrum_backend_requests_total",
            "Requests sent to the backend",
            "counter",
        ),
        (
            "ferrum_backend_errors_total",
            "Failed requests (connection errors, 502/503/504, broken streams)",
            "counter",
        ),
    ];
    for (i, (name, help, kind)) in per_backend.iter().enumerate() {
        metrics::header(&mut o, name, help, kind);
        for b in backends.iter() {
            let v = match i {
                0 => s.pool.is_up(b) as i64,
                1 => b.active.load(Relaxed).max(0),
                2 => b.requests.get() as i64,
                _ => b.errors.get() as i64,
            };
            let _ = writeln!(o, "{name}{{backend=\"{}\"}} {v}", label(&b.url));
        }
    }
    metrics::header(
        &mut o,
        "ferrum_backend_ttfb_seconds",
        "Time until the backend's response headers",
        "histogram",
    );
    for b in backends.iter() {
        b.ttfb.render(
            &mut o,
            "ferrum_backend_ttfb_seconds",
            &format!("backend=\"{}\"", label(&b.url)),
        );
    }
    metrics::header(
        &mut o,
        "ferrum_backend_response_seconds",
        "Time until the last byte of the backend's response",
        "histogram",
    );
    for b in backends.iter() {
        b.duration.render(
            &mut o,
            "ferrum_backend_response_seconds",
            &format!("backend=\"{}\"", label(&b.url)),
        );
    }
    for (kind, help) in [
        ("prompt", "Prompt (input) tokens reported by the backend"),
        (
            "completion",
            "Completion (output) tokens reported by the backend",
        ),
    ] {
        let name = format!("ferrum_backend_{kind}_tokens_total");
        metrics::header(&mut o, &name, help, "counter");
        for b in backends.iter() {
            let v = if kind == "prompt" {
                b.tokens.prompt.get()
            } else {
                b.tokens.completion.get()
            };
            let _ = writeln!(o, "{name}{{backend=\"{}\"}} {v}", label(&b.url));
        }
    }
    let groups = s.pool.groups();
    metrics::header(
        &mut o,
        "ferrum_route_requests_total",
        "Requests per model route (default = UPSTREAM_URLS)",
        "counter",
    );
    for g in &groups {
        let _ = writeln!(
            o,
            "ferrum_route_requests_total{{route=\"{}\"}} {}",
            label(&g.name),
            g.stats.requests.get()
        );
    }
    for kind in ["prompt", "completion"] {
        let name = format!("ferrum_route_{kind}_tokens_total");
        metrics::header(
            &mut o,
            &name,
            &format!(
                "{} tokens per model route",
                if kind == "prompt" {
                    "Prompt"
                } else {
                    "Completion"
                }
            ),
            "counter",
        );
        for g in &groups {
            let v = if kind == "prompt" {
                g.stats.tokens.prompt.get()
            } else {
                g.stats.tokens.completion.get()
            };
            let _ = writeln!(o, "{name}{{route=\"{}\"}} {v}", label(&g.name));
        }
    }
    let keys = s.registry.snapshot();
    for kind in ["prompt", "completion"] {
        let name = format!("ferrum_key_{kind}_tokens_total");
        metrics::header(
            &mut o,
            &name,
            &format!(
                "{} tokens per API key name",
                if kind == "prompt" {
                    "Prompt"
                } else {
                    "Completion"
                }
            ),
            "counter",
        );
        for (n, st) in &keys {
            let v = if kind == "prompt" {
                st.prompt_tokens.load(Relaxed)
            } else {
                st.completion_tokens.load(Relaxed)
            };
            let _ = writeln!(o, "{name}{{key=\"{}\"}} {v}", label(n));
        }
    }
    metrics::header(
        &mut o,
        "ferrum_key_requests_total",
        "Authenticated /v1 requests per API key name",
        "counter",
    );
    for (n, st) in &keys {
        let _ = writeln!(
            o,
            "ferrum_key_requests_total{{key=\"{}\"}} {}",
            label(n),
            st.requests.load(Relaxed)
        );
    }
    metrics::header(
        &mut o,
        "ferrum_key_rate_limited_total",
        "Requests rejected by the per-key quota",
        "counter",
    );
    for (n, st) in &keys {
        let _ = writeln!(
            o,
            "ferrum_key_rate_limited_total{{key=\"{}\"}} {}",
            label(n),
            st.rate_limited.load(Relaxed)
        );
    }
    let cur = label(&s.cfg.currency);
    metrics::header(
        &mut o,
        "ferrum_key_spend_total",
        "Money spent per API key name, from MODEL_PRICES, in the price currency",
        "counter",
    );
    for (n, st) in &keys {
        let _ = writeln!(
            o,
            "ferrum_key_spend_total{{key=\"{}\",currency=\"{cur}\"}} {}",
            label(n),
            money(st.spend.load(Relaxed))
        );
    }
    metrics::header(
        &mut o,
        "ferrum_route_spend_total",
        "Money spent per model route, from MODEL_PRICES, in the price currency",
        "counter",
    );
    for g in &groups {
        let _ = writeln!(
            o,
            "ferrum_route_spend_total{{route=\"{}\",currency=\"{cur}\"}} {}",
            label(&g.name),
            money(g.stats.spend.get())
        );
    }
    metrics::single(
        &mut o,
        "ferrum_unpriced_responses_total",
        "Responses with token usage whose model has no price in MODEL_PRICES",
        "counter",
        m.unpriced.get(),
    );
    metrics::header(
        &mut o,
        "ferrum_key_spend_budget_exceeded_total",
        "Requests rejected because the key's spend budget was used up",
        "counter",
    );
    for (n, st) in &keys {
        let _ = writeln!(
            o,
            "ferrum_key_spend_budget_exceeded_total{{key=\"{}\"}} {}",
            label(n),
            st.spend_exceeded.load(Relaxed)
        );
    }
    metrics::header(
        &mut o,
        "ferrum_key_token_budget_exceeded_total",
        "Requests rejected because the key's token budget was used up",
        "counter",
    );
    for (n, st) in &keys {
        let _ = writeln!(
            o,
            "ferrum_key_token_budget_exceeded_total{{key=\"{}\"}} {}",
            label(n),
            st.budget_exceeded.load(Relaxed)
        );
    }
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        o,
    )
        .into_response()
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

fn cors(origins: &[String]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let allow = if origins.iter().any(|o| o == "*") {
        AllowOrigin::any()
    } else {
        AllowOrigin::list(origins.iter().filter_map(|o| HeaderValue::from_str(o).ok()))
    };
    Some(
        CorsLayer::new()
            .allow_origin(allow)
            .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
            .allow_headers([
                header::AUTHORIZATION,
                header::CONTENT_TYPE,
                header::ACCEPT,
                HeaderName::from_static("x-api-key"),
                HeaderName::from_static("x-request-id"),
            ])
            .expose_headers([
                HeaderName::from_static("x-request-id"),
                HeaderName::from_static("x-ferrum-cache"),
            ])
            .max_age(Duration::from_secs(600)),
    )
}

pub fn router(state: AppState) -> Router {
    let cfg = &state.cfg;

    let admin = Router::new()
        .route("/metrics", get(prometheus))
        .route("/_ferrum/stats", get(stats))
        .route("/_ferrum/usage", get(usage))
        .layer(middleware::from_fn_with_state(state.clone(), auth_admin));

    let mut api = Router::new()
        .route("/v1/{*path}", any(proxy::proxy))
        .layer(middleware::from_fn_with_state(state.clone(), auth_api))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            cfg.request_timeout,
        ));
    // CORS sits outside authentication so preflight requests are answered without a key.
    if let Some(c) = cors(&cfg.cors_origins) {
        api = api.layer(c);
    }

    let static_files = ServeDir::new(&cfg.public_dir)
        .precompressed_gzip()
        .precompressed_br()
        .fallback(ServeFile::new(format!("{}/index.html", cfg.public_dir)));

    let mut app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready));
    if cfg.dashboard {
        app = app
            .route(
                "/_ferrum",
                get(|| async {
                    asset(
                        "text/html; charset=utf-8",
                        include_str!("../assets/dashboard.html"),
                    )
                }),
            )
            .route(
                "/_ferrum/dashboard.js",
                get(|| async {
                    asset(
                        "text/javascript; charset=utf-8",
                        include_str!("../assets/dashboard.js"),
                    )
                }),
            )
            .route(
                "/_ferrum/logo.svg",
                get(|| async { asset("image/svg+xml", include_str!("../assets/logo.svg")) }),
            )
            .route(
                "/_ferrum/logo-wordmark.svg",
                get(|| async {
                    asset("image/svg+xml", include_str!("../assets/logo-wordmark.svg"))
                }),
            );
    }

    app.merge(admin)
        .merge(api)
        .fallback_service(static_files)
        .layer(middleware::from_fn_with_state(state.clone(), track))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers,
        ))
        .layer(
            ServiceBuilder::new()
                .layer(axum::error_handling::HandleErrorLayer::new(|_| async {
                    StatusCode::SERVICE_UNAVAILABLE
                }))
                .layer(LoadShedLayer::new())
                .layer(GlobalConcurrencyLimitLayer::new(cfg.max_concurrency))
                .layer(RequestBodyLimitLayer::new(cfg.max_body))
                .layer(CompressionLayer::new()),
        )
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ip_forwarded_only_when_trusted() {
        let peer: IpAddr = "10.0.0.1".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.7, 10.0.0.2"),
        );
        assert_eq!(client_ip(false, peer, &h), peer);
        assert_eq!(
            client_ip(true, peer, &h),
            "203.0.113.7".parse::<IpAddr>().unwrap()
        );
        h.insert("x-forwarded-for", HeaderValue::from_static("garbage"));
        assert_eq!(client_ip(true, peer, &h), peer);
    }

    #[test]
    fn request_id_validation() {
        assert!(valid_request_id("abc-123_x.y:z"));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("a b"));
        assert!(!valid_request_id(&"a".repeat(129)));
    }

    #[test]
    fn bearer_or_x_api_key() {
        let mut h = HeaderMap::new();
        h.insert("x-api-key", HeaderValue::from_static("k"));
        assert_eq!(bearer(&h), Some(&b"k"[..]));
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer t"));
        assert_eq!(bearer(&h), Some(&b"t"[..]));
    }
}

//! Ferrum: a fast, secure and lightweight Rust web server with a built-in AI inference gateway.
//!
//! * Static files with SPA fallback (gzip / brotli / zstd)
//! * `/v1/*`: streaming AI reverse proxy with round-robin load balancing
//!   and **automatic failover** across several backends
//! * Multiple API keys, checked in constant time
//! * Per-IP rate limiting, size/time limits, load shedding
//! * Graceful shutdown

use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
    Router,
};
use governor::{clock::DefaultClock, state::keyed::DefaultKeyedStateStore, Quota, RateLimiter};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, signal};
use tower::{limit::GlobalConcurrencyLimitLayer, load_shed::LoadShedLayer, ServiceBuilder};
use tower_http::{
    compression::CompressionLayer,
    limit::RequestBodyLimitLayer,
    services::{ServeDir, ServeFile},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};
use tracing::{error, info, warn};

type IpLimiter = RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock>;

// ───────────────────────────── Shared state ────────────────────────────

struct Backend {
    url: String,
    /// Time (ms since start-up) until which the backend is paused.
    down_until: AtomicU64,
}

#[derive(Clone)]
struct AppState {
    client: reqwest::Client,
    backends: Arc<Vec<Backend>>,
    rr: Arc<AtomicUsize>,
    keys: Arc<Vec<Vec<u8>>>,
    upstream_key: Option<Arc<str>>,
    limiter: Arc<IpLimiter>,
    started: Instant,
    trust_proxy: bool,
    cooldown_ms: u64,
    max_body: usize,
}

impl AppState {
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    fn mark_down(&self, i: usize) {
        let until = self.now_ms() + self.cooldown_ms;
        self.backends[i].down_until.store(until, Relaxed);
    }
}

// ───────────────────────────── Configuration ────────────────────────────

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// First non-empty variable among `keys`, otherwise `default`.
fn env_first(keys: &[&str], default: &str) -> String {
    keys.iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_parse<T: std::str::FromStr>(key: &str, default: &str) -> T {
    env_or(key, default)
        .parse()
        .unwrap_or_else(|_| panic!("invalid value for {key}"))
}

fn split_list(s: &str) -> impl Iterator<Item = &str> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty())
}

// ───────────────────────────────── main ─────────────────────────────────

#[tokio::main]
async fn main() {
    let addr: SocketAddr = env_or("BIND", "0.0.0.0:8080")
        .parse()
        .expect("invalid BIND");

    tracing_subscriber::fmt()
        .with_env_filter(env_or("RUST_LOG", "info"))
        .init();

    let public_dir = env_or("PUBLIC_DIR", "public");
    let rps: u32 = env_parse("RATE_LIMIT_RPS", "20");
    let max_conns: usize = env_parse("MAX_CONCURRENCY", "1024");
    let max_body: usize = env_parse("MAX_BODY_BYTES", "10485760");
    let cooldown: u64 = env_parse("BACKEND_COOLDOWN_SECS", "10");
    let trust_proxy = env_or("TRUST_PROXY", "false") == "true";

    let backends: Vec<Backend> = split_list(&env_first(
        &["UPSTREAM_URLS", "UPSTREAM_URL"],
        "http://127.0.0.1:11434",
    ))
    .map(|u| Backend {
        url: u.trim_end_matches('/').to_string(),
        down_until: AtomicU64::new(0),
    })
    .collect();
    assert!(!backends.is_empty(), "no backend configured");

    let keys: Vec<Vec<u8>> = split_list(&env_first(&["API_KEYS", "API_KEY"], ""))
        .map(|k| k.as_bytes().to_vec())
        .collect();
    if keys.is_empty() {
        warn!("API_KEYS is not set: /v1/* is OPEN. Set it in production.");
    }

    let state = AppState {
        client: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .expect("HTTP client"),
        backends: Arc::new(backends),
        rr: Arc::new(AtomicUsize::new(0)),
        keys: Arc::new(keys),
        upstream_key: std::env::var("UPSTREAM_API_KEY")
            .ok()
            .filter(|k| !k.is_empty())
            .map(Arc::from),
        limiter: Arc::new(RateLimiter::keyed(Quota::per_second(
            NonZeroU32::new(rps.max(1)).unwrap(),
        ))),
        started: Instant::now(),
        trust_proxy,
        cooldown_ms: cooldown * 1000,
        max_body,
    };

    // Periodically purge the limiter table so memory does not grow.
    {
        let l = state.limiter.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(60));
            loop {
                t.tick().await;
                l.retain_recent();
                l.shrink_to_fit();
            }
        });
    }

    // AI gateway: API key + rate limit + long timeout (streamed generation).
    let api = Router::new()
        .route("/v1/*path", any(proxy))
        .layer(middleware::from_fn_with_state(state.clone(), rate_limit))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .layer(TimeoutLayer::new(Duration::from_secs(300)));

    let index = format!("{public_dir}/index.html");
    let static_files = ServeDir::new(&public_dir)
        .precompressed_gzip()
        .precompressed_br()
        .fallback(ServeFile::new(index));

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .merge(api)
        .fallback_service(static_files)
        .layer(middleware::from_fn(security_headers))
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                // Load shedding: answer 503 right away instead of queueing forever.
                .layer(axum::error_handling::HandleErrorLayer::new(|_| async {
                    StatusCode::SERVICE_UNAVAILABLE
                }))
                .layer(LoadShedLayer::new())
                .layer(GlobalConcurrencyLimitLayer::new(max_conns))
                .layer(RequestBodyLimitLayer::new(max_body))
                .layer(CompressionLayer::new()),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind(addr).await.expect("cannot bind address");
    info!(
        "Ferrum {} listening on http://{addr} · {} backend(s)",
        env!("CARGO_PKG_VERSION"),
        state.backends.len()
    );

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("server error");
    info!("shutdown complete");
}

// ──────────────────────────────── Middlewares ───────────────────────────

fn key_ok(keys: &[Vec<u8>], token: &[u8]) -> bool {
    // Check every key, without short-circuiting.
    let mut ok = 0u8;
    for k in keys {
        ok |= k.as_slice().ct_eq(token).unwrap_u8();
    }
    ok == 1
}

/// Bearer authentication (several keys, constant time).
async fn auth(State(s): State<AppState>, req: Request, next: Next) -> Response {
    if !s.keys.is_empty() {
        let ok = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| key_ok(&s.keys, t.as_bytes()))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
                "unauthorized",
            )
                .into_response();
        }
    }
    next.run(req).await
}

fn client_ip(trust_proxy: bool, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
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

/// Per-IP rate limiting (token bucket).
async fn rate_limit(
    State(s): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let ip = client_ip(s.trust_proxy, peer.ip(), req.headers());
    if s.limiter.check_key(&ip).is_err() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "1")],
            "rate limited",
        )
            .into_response();
    }
    next.run(req).await
}

/// Security headers on every response.
async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    set(h, "x-content-type-options", "nosniff");
    set(h, "x-frame-options", "DENY");
    set(h, "referrer-policy", "no-referrer");
    set(h, "cross-origin-opener-policy", "same-origin");
    set(
        h,
        "permissions-policy",
        "camera=(), microphone=(), geolocation=()",
    );
    set(
        h,
        "strict-transport-security",
        "max-age=63072000; includeSubDomains",
    );
    set(
        h,
        "content-security-policy",
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
    );
    res
}

// ───────────────────────────── AI gateway ───────────────────────────────

/// Reverse proxy. The request (a small JSON body) is held in memory so it can be
/// replayed on failover; the **response is never buffered** (SSE / live tokens).
async fn proxy(State(s): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, s.max_body).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response(),
    };
    let path_q = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");

    // Try order: round-robin, healthy backends first.
    let n = s.backends.len();
    let start = s.rr.fetch_add(1, Relaxed);
    let now = s.now_ms();
    let mut order: Vec<usize> = (0..n).map(|i| (start + i) % n).collect();
    order.sort_by_key(|&i| s.backends[i].down_until.load(Relaxed) > now);
    for (pos, &i) in order.iter().enumerate() {
        let last = pos + 1 == order.len();
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::POST);
        let mut rb = s
            .client
            .request(method, format!("{}{}", s.backends[i].url, path_q));

        // Header allow-list: the client's Authorization is never forwarded.
        for name in [header::CONTENT_TYPE, header::ACCEPT] {
            if let Some(v) = parts.headers.get(&name) {
                rb = rb.header(name.as_str(), v.as_bytes());
            }
        }
        if parts.method != Method::GET && parts.method != Method::HEAD {
            rb = rb.body(bytes.clone());
        }
        if let Some(k) = &s.upstream_key {
            rb = rb.bearer_auth(&**k);
        }

        match rb.send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if matches!(code, 502..=504) && !last {
                    warn!(
                        "backend {} returned {code}, failing over to the next one",
                        s.backends[i].url
                    );
                    s.mark_down(i);
                    continue;
                }
                let mut out = Response::builder().status(code);
                for name in [header::CONTENT_TYPE, header::CACHE_CONTROL] {
                    if let Some(v) = resp.headers().get(name.as_str()) {
                        out = out.header(name, v.as_bytes());
                    }
                }
                // Stop nginx and friends from buffering tokens.
                out = out.header("x-accel-buffering", "no");
                return out
                    .body(Body::from_stream(resp.bytes_stream()))
                    .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
            }
            Err(e) => {
                error!("backend {} unreachable: {e}", s.backends[i].url);
                s.mark_down(i);
            }
        }
    }
    (StatusCode::BAD_GATEWAY, "upstream unavailable").into_response()
}

/// Ready when at least one backend answers.
async fn ready(State(s): State<AppState>) -> StatusCode {
    for b in s.backends.iter() {
        if s.client
            .get(&b.url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .is_ok()
        {
            return StatusCode::OK;
        }
    }
    StatusCode::SERVICE_UNAVAILABLE
}

// ───────────────────────────── Utilities ────────────────────────────────

async fn shutdown_signal() {
    let ctrl_c = async { signal::ctrl_c().await.expect("ctrl-c handler") };
    #[cfg(unix)]
    let term = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    info!("graceful shutdown in progress…");
}

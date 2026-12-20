//! Ferrum: a fast, secure and lightweight Rust web server with a built-in AI inference gateway.
//!
//! * Static files with SPA fallback (gzip / brotli / zstd)
//! * `/v1/*`: streaming AI reverse proxy with round-robin or least-connections balancing,
//!   automatic failover, active health checks and routing by model name
//! * API keys (hashed, named, per-key quotas, admin role), reloaded without restart
//! * Per-IP rate limiting, shared across instances through Redis when configured
//! * Native HTTPS (rustls) with certificate reload or automatic certificates (ACME), HTTP/2
//! * Prometheus metrics with latency histograms and token usage, JSON access logs,
//!   OpenTelemetry traces, built-in dashboard
//! * Graceful draining for rolling deployments, built-in `--healthcheck`

mod app;
mod backends;
mod budget;
mod cache;
mod certs;
mod config;
mod keys;
mod limits;
mod metrics;
mod pricing;
mod proxy;
mod telemetry;
mod translate;
mod usage;

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{atomic::Ordering::Relaxed, Arc},
    time::{Duration, SystemTime},
};

use axum_server::tls_rustls::RustlsConfig;
use tokio::signal;
use tracing::{error, info, warn};

use crate::{
    app::{AppState, Shared},
    backends::{parse_routes, Pool, RouteDef},
    config::{split_list, validate_upstream, Challenge, Config},
    keys::{KeyStore, Registry, Role},
    limits::Limits,
    metrics::Metrics,
    pricing::{parse_prices, Prices},
};

const USAGE: &str = "\
Ferrum: web server and AI gateway

Usage:
  ferrum                  start the server (configured with environment variables)
  ferrum --check-config   validate the configuration and print a summary, then exit
  ferrum --healthcheck    exit 0 if the local server answers /healthz, 1 otherwise
  ferrum hash-key [KEY]   print the sha256: form of a key for API_KEYS_FILE (reads stdin without KEY)
  ferrum --version        print the version

Documentation: https://ghostland-dev.github.io/ferrum/docs.html";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--version" | "-V" | "version") => {
            println!("ferrum {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("hash-key") => hash_key(std::env::args().nth(2)),
        Some("--check-config") => check_config(),
        Some("--healthcheck") => runtime().block_on(healthcheck()),
        None => runtime().block_on(serve()),
        Some(other) => {
            eprintln!("unknown argument {other:?}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn hash_key(arg: Option<String>) -> ExitCode {
    let key = match arg {
        Some(k) => k,
        None => {
            let mut s = String::new();
            if std::io::stdin().read_line(&mut s).is_err() {
                eprintln!("could not read the key from standard input");
                return ExitCode::FAILURE;
            }
            s.trim().to_string()
        }
    };
    if key.len() < 16 {
        eprintln!("keys must be at least 16 characters; generate one with: openssl rand -hex 32");
        return ExitCode::FAILURE;
    }
    println!("sha256:{}", keys::to_hex(&keys::sha256(key.as_bytes())));
    ExitCode::SUCCESS
}

/// Builds the key store from the environment and the optional keys file.
fn load_keys(cfg: &Config, registry: &Registry) -> Result<KeyStore, Vec<String>> {
    let mut defs = keys::env_defs(&cfg.api_keys, &cfg.admin_keys)?;
    if let Some(path) = &cfg.api_keys_file {
        let text = std::fs::read_to_string(path)
            .map_err(|e| vec![format!("API_KEYS_FILE {}: {e}", path.display())])?;
        let file = keys::parse_file(&text).map_err(|errs| {
            errs.into_iter()
                .map(|e| format!("API_KEYS_FILE {}: {e}", path.display()))
                .collect::<Vec<_>>()
        })?;
        for d in file {
            if defs.iter().any(|x| x.name == d.name) {
                return Err(vec![format!(
                    "API_KEYS_FILE: name {:?} is already used by an environment key",
                    d.name
                )]);
            }
            defs.push(d);
        }
    }
    for (i, d) in defs.iter().enumerate() {
        if let Some(other) = defs[..i].iter().find(|x| x.digest == d.digest) {
            return Err(vec![format!(
                "the same key is configured twice, as {:?} and {:?}: use one secret per key",
                other.name, d.name
            )]);
        }
    }
    Ok(registry.build(defs, cfg.key_rpm, cfg.key_budget, cfg.key_spend_budget))
}

fn load_upstreams(cfg: &Config) -> Result<Vec<String>, Vec<String>> {
    let Some(path) = &cfg.upstreams_file else {
        return Ok(cfg.upstreams.clone());
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| vec![format!("UPSTREAM_URLS_FILE {}: {e}", path.display())])?;
    let mut urls = Vec::new();
    let mut errors = Vec::new();
    for line in split_list(&text) {
        match validate_upstream(line) {
            Ok(u) => urls.push(u),
            Err(e) => errors.push(format!("UPSTREAM_URLS_FILE: {e}")),
        }
    }
    if errors.is_empty() && urls.is_empty() {
        errors.push(format!(
            "UPSTREAM_URLS_FILE {}: no backend listed",
            path.display()
        ));
    }
    if errors.is_empty() {
        Ok(urls)
    } else {
        Err(errors)
    }
}

fn load_routes(cfg: &Config) -> Result<Vec<RouteDef>, Vec<String>> {
    let Some(path) = &cfg.model_routes_file else {
        return Ok(cfg.model_routes.clone());
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| vec![format!("MODEL_ROUTES_FILE {}: {e}", path.display())])?;
    parse_routes(&text).map_err(|errs| {
        errs.into_iter()
            .map(|e| format!("MODEL_ROUTES_FILE: {e}"))
            .collect()
    })
}

fn load_prices(cfg: &Config) -> Result<Prices, Vec<String>> {
    let Some(path) = &cfg.prices_file else {
        return Ok(Prices::new(cfg.prices.clone()));
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| vec![format!("MODEL_PRICES_FILE {}: {e}", path.display())])?;
    parse_prices(&text).map(Prices::new).map_err(|errs| {
        errs.into_iter()
            .map(|e| format!("MODEL_PRICES_FILE: {e}"))
            .collect()
    })
}

fn check_config() -> ExitCode {
    let mut errors = Vec::new();
    match Config::from_env() {
        Err(e) => errors.extend(e),
        Ok(cfg) => {
            let keys = load_keys(&cfg, &Registry::default());
            if let Err(e) = &keys {
                errors.extend(e.clone());
            }
            let upstreams = load_upstreams(&cfg).unwrap_or_else(|e| {
                errors.extend(e);
                Vec::new()
            });
            let routes = load_routes(&cfg).unwrap_or_else(|e| {
                errors.extend(e);
                Vec::new()
            });
            let prices = load_prices(&cfg).unwrap_or_else(|e| {
                errors.extend(e);
                Prices::default()
            });
            let urls: Vec<&str> = upstreams
                .iter()
                .chain(routes.iter().flat_map(|r| r.urls.iter()))
                .map(String::as_str)
                .collect();
            if let Some(p) = &cfg.acme_ca_file {
                if let Err(e) = acme_client_config(p) {
                    errors.push(e);
                }
            }
            for p in [&cfg.tls_cert, &cfg.tls_key].into_iter().flatten() {
                if let Err(e) = std::fs::metadata(p) {
                    errors.push(format!("{}: {e}", p.display()));
                }
            }
            if let (true, Ok(k)) = (errors.is_empty(), &keys) {
                println!("{}", cfg.summary(k.count(Role::User), k.count(Role::Admin)));
                for w in warnings(&cfg, k)
                    .into_iter()
                    .chain(spend_warnings(&cfg, k, &prices, &urls))
                {
                    println!("warning: {w}");
                }
                println!("configuration OK");
                return ExitCode::SUCCESS;
            }
        }
    }
    for e in &errors {
        eprintln!("error: {e}");
    }
    eprintln!("configuration has {} error(s)", errors.len());
    ExitCode::FAILURE
}

fn warnings(cfg: &Config, keys: &KeyStore) -> Vec<String> {
    let mut w = Vec::new();
    if keys.is_empty() && cfg.allow_anonymous {
        w.push("ALLOW_ANONYMOUS=true and no API key: /v1/*, /metrics and /_ferrum/stats are open to anyone".into());
    } else if keys.is_empty() {
        w.push("no API key configured: /v1/*, /metrics and /_ferrum/stats will answer 401".into());
    }
    if cfg.trust_proxy && cfg.bind.ip().is_unspecified() {
        w.push("TRUST_PROXY=true while listening on all interfaces: make sure only your proxy can reach this port".into());
    }
    if !keys.has_admin && !keys.is_empty() {
        w.push("no admin key: every API key can read /metrics and /_ferrum/stats (set ADMIN_KEYS to separate them)".into());
    }
    if cfg.model_routes_strict && cfg.model_routes.is_empty() && cfg.model_routes_file.is_none() {
        w.push("MODEL_ROUTES_STRICT=true without model routes: every request that names a model will get 404".into());
    }
    if cfg.acme() && cfg.bind.port() != 443 {
        w.push(format!(
            "ACME_DOMAINS is set but Ferrum listens on port {}: the certificate authority connects to port 443, so forward 443 to this port",
            cfg.bind.port()
        ));
    }
    if cfg.acme() && cfg.acme_directory.contains("letsencrypt.org") && cfg.acme_contact.is_empty() {
        w.push("ACME_CONTACT is empty: Let's Encrypt can't warn you about expiring certificates or problems".into());
    }
    if cfg.cors_origins.iter().any(|o| o == "*") {
        w.push(
            "CORS_ALLOWED_ORIGINS=* lets any website call /v1/* from a browser that holds a key"
                .into(),
        );
    }
    w
}

/// Warnings about spend tracking and translated backends.
fn spend_warnings(cfg: &Config, keys: &KeyStore, prices: &Prices, urls: &[&str]) -> Vec<String> {
    let mut w = Vec::new();
    let spend_budget =
        cfg.key_spend_budget.is_some() || keys.entries.iter().any(|k| k.spend_budget.is_some());
    if spend_budget && prices.is_empty() {
        w.push("a spend budget is set but MODEL_PRICES is empty: nothing has a price, so spend budgets never fill up".into());
    }
    for (prefix, key, var) in [
        ("anthropic+", &cfg.anthropic_api_key, "ANTHROPIC_API_KEY"),
        ("gemini+", &cfg.gemini_api_key, "GEMINI_API_KEY"),
    ] {
        if urls.iter().any(|u| u.starts_with(prefix))
            && key.is_none()
            && cfg.upstream_api_key.is_none()
        {
            w.push(format!(
                "{var} and UPSTREAM_API_KEY are both unset: requests to {prefix} backends carry no API key"
            ));
        }
    }
    w
}

async fn serve() -> ExitCode {
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(errs) => {
            for e in errs {
                eprintln!("error: {e}");
            }
            eprintln!("fix the configuration above, or run `ferrum --check-config`");
            return ExitCode::FAILURE;
        }
    };
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let instance = app::instance_id();
    let tracer = match telemetry::init(&cfg, &instance) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = run(cfg, instance).await;
    telemetry::shutdown(tracer);
    code
}

async fn run(cfg: Config, instance: String) -> ExitCode {
    let registry = Registry::default();
    let (keys, upstreams, routes, prices) = match (
        load_keys(&cfg, &registry),
        load_upstreams(&cfg),
        load_routes(&cfg),
        load_prices(&cfg),
    ) {
        (Ok(k), Ok(u), Ok(r), Ok(p)) => (k, u, r, p),
        (k, u, r, p) => {
            for e in k
                .err()
                .into_iter()
                .chain(u.err())
                .chain(r.err())
                .chain(p.err())
                .flatten()
            {
                error!("{e}");
            }
            return ExitCode::FAILURE;
        }
    };
    let backend_urls: Vec<&str> = upstreams
        .iter()
        .chain(routes.iter().flat_map(|r| r.urls.iter()))
        .map(String::as_str)
        .collect();
    for w in
        warnings(&cfg, &keys)
            .into_iter()
            .chain(spend_warnings(&cfg, &keys, &prices, &backend_urls))
    {
        warn!("{w}");
    }

    let metrics = Arc::new(Metrics::default());
    let client = match reqwest::Client::builder()
        .connect_timeout(cfg.connect_timeout)
        .read_timeout(cfg.read_timeout)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            error!("cannot build the HTTP client: {e}");
            return ExitCode::FAILURE;
        }
    };
    let pool = Arc::new(Pool::new(
        upstreams,
        routes,
        cfg.lb,
        cfg.cooldown,
        metrics.started,
        cfg.model_routes_strict,
    ));
    let limits = Arc::new(Limits::new(
        cfg.rate_limit_rps,
        cfg.redis_prefix.clone(),
        cfg.redis_fail_open,
        cfg.redis_url.is_some(),
        metrics.clone(),
    ));
    if let Some(url) = &cfg.redis_url {
        limits.connect_redis(url.clone());
    }
    if let Some(interval) = cfg.health_interval {
        backends::spawn_health_checks(
            pool.clone(),
            client.clone(),
            interval,
            cfg.health_path.clone(),
            cfg.health_timeout,
            metrics.clone(),
        );
    }
    {
        let l = limits.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(60));
            loop {
                t.tick().await;
                l.purge();
            }
        });
    }

    let mut dns01 = None;
    let tls = match (&cfg.tls_cert, &cfg.tls_key) {
        (Some(c), Some(k)) => match RustlsConfig::from_pem_file(c, k).await {
            Ok(t) => Some(t),
            Err(e) => {
                error!("cannot load TLS certificate or key: {e}");
                return ExitCode::FAILURE;
            }
        },
        _ if cfg.acme() && cfg.acme_challenge == Challenge::Dns01 => {
            match certs::Manager::new(&cfg, limits.clone(), app::instance_id()) {
                Ok((manager, resolver)) => {
                    dns01 = Some(manager);
                    match rustls::ServerConfig::builder_with_provider(Arc::new(
                        rustls::crypto::aws_lc_rs::default_provider(),
                    ))
                    .with_protocol_versions(rustls::DEFAULT_VERSIONS)
                    {
                        Ok(b) => {
                            let mut sc = b.with_no_client_auth().with_cert_resolver(resolver);
                            sc.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
                            Some(RustlsConfig::from_config(Arc::new(sc)))
                        }
                        Err(e) => {
                            error!("{e}");
                            return ExitCode::FAILURE;
                        }
                    }
                }
                Err(e) => {
                    error!("{e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        _ => None,
    };

    let acme = if cfg.acme() && cfg.acme_challenge == Challenge::TlsAlpn01 {
        match acme_acceptor(&cfg) {
            Ok(a) => Some(a),
            Err(e) => {
                error!("{e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let state: AppState = Arc::new(Shared::new(
        cfg.clone(),
        client,
        pool,
        keys,
        registry,
        limits,
        metrics,
        prices,
        instance,
    ));
    spawn_reloader(state.clone(), tls.clone());
    if let Some(m) = dns01 {
        tokio::spawn(m.run());
    }
    let meters = match telemetry::init_metrics(&cfg, &state.instance, &state) {
        Ok(m) => m,
        Err(e) => {
            error!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let handle = axum_server::Handle::new();
    tokio::spawn(shutdown(state.clone(), handle.clone()));

    info!(
        "Ferrum {} listening on {}://{} with {} backend(s), {} model route(s), {} key(s), dashboard {}{}",
        env!("CARGO_PKG_VERSION"),
        if cfg.tls() { "https" } else { "http" },
        cfg.bind,
        state.pool.all().len(),
        state.pool.groups().len() - 1,
        state.keys.load().entries.len(),
        if cfg.dashboard { "at /_ferrum" } else { "off" },
        if cfg.otel_endpoint.is_some() {
            ", OpenTelemetry tracing on"
        } else {
            ""
        }
    );

    let svc = app::router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let result = match (tls, acme) {
        (Some(t), _) => {
            axum_server::bind_rustls(cfg.bind, t)
                .handle(handle)
                .serve(svc)
                .await
        }
        (None, Some(a)) => {
            axum_server::bind(cfg.bind)
                .acceptor(a)
                .handle(handle)
                .serve(svc)
                .await
        }
        (None, None) => axum_server::bind(cfg.bind).handle(handle).serve(svc).await,
    };
    telemetry::shutdown_metrics(meters);
    match result {
        Ok(()) => {
            info!("shutdown complete");
            ExitCode::SUCCESS
        }
        Err(e) => {
            error!("cannot serve on {}: {e}", cfg.bind);
            ExitCode::FAILURE
        }
    }
}

/// Rustls client configuration that trusts only the CA in `path`, for private ACME servers
/// (step-ca, an internal Boulder, Pebble in tests).
fn acme_client_config(path: &Path) -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut roots = rustls::RootCertStore::empty();
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("ACME_CA_FILE {}: {e}", path.display()))?;
    for c in certs {
        let c = c.map_err(|e| format!("ACME_CA_FILE {}: {e}", path.display()))?;
        roots
            .add(c)
            .map_err(|e| format!("ACME_CA_FILE {}: {e}", path.display()))?;
    }
    if roots.is_empty() {
        return Err(format!(
            "ACME_CA_FILE {}: no certificate found",
            path.display()
        ));
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::DEFAULT_VERSIONS)
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// Automatic certificates: answers the TLS-ALPN-01 challenge on the HTTPS port itself, keeps
/// the account and certificates in `ACME_CACHE_DIR`, and renews them before they expire.
fn acme_acceptor(cfg: &Config) -> Result<tokio_rustls_acme::axum::AxumAcceptor, String> {
    use tokio_rustls_acme::{caches::DirCache, AcmeConfig};
    std::fs::create_dir_all(&cfg.acme_cache).map_err(|e| {
        format!(
            "ACME_CACHE_DIR {}: {e} (it must be writable and persistent)",
            cfg.acme_cache.display()
        )
    })?;
    let base = match &cfg.acme_ca_file {
        Some(p) => {
            AcmeConfig::new_with_client_tls_config(&cfg.acme_domains, acme_client_config(p)?)
        }
        None => AcmeConfig::new_with_crypto_provider(
            &cfg.acme_domains,
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        ),
    };
    let mut state = base
        .contact(&cfg.acme_contact)
        .cache(DirCache::new(cfg.acme_cache.clone()))
        .directory(&cfg.acme_directory)
        .state();
    let mut server = rustls::ServerConfig::builder_with_provider(state.crypto_provider())
        .with_protocol_versions(rustls::DEFAULT_VERSIONS)
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(state.resolver());
    server.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = state.axum_acceptor(Arc::new(server));
    let domains = cfg.acme_domains.join(", ");
    tokio::spawn(async move {
        use futures_util::StreamExt;
        use tokio_rustls_acme::EventOk;
        while let Some(event) = state.next().await {
            match event {
                Ok(EventOk::DeployedNewCert) => info!("certificate issued for {domains}"),
                Ok(EventOk::DeployedCachedCert) => {
                    info!("certificate for {domains} loaded from the cache")
                }
                Ok(_) => {}
                Err(e) => error!("automatic certificate for {domains}: {e}"),
            }
        }
    });
    Ok(acceptor)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Reloads keys, backends and TLS certificates on SIGHUP, and whenever one of the files changes.
fn spawn_reloader(s: AppState, tls: Option<RustlsConfig>) {
    let files: Vec<PathBuf> = [
        &s.cfg.api_keys_file,
        &s.cfg.upstreams_file,
        &s.cfg.model_routes_file,
        &s.cfg.prices_file,
        &s.cfg.tls_cert,
        &s.cfg.tls_key,
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect();
    if files.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let mut stamps: Vec<_> = files.iter().map(|p| mtime(p)).collect();
        #[cfg(unix)]
        let mut hup = signal::unix::signal(signal::unix::SignalKind::hangup()).ok();
        let mut tick = tokio::time::interval(s.cfg.reload_interval.max(Duration::from_secs(1)));
        loop {
            #[cfg(unix)]
            let forced = tokio::select! {
                _ = tick.tick() => false,
                Some(_) = async {
                    match hup.as_mut() {
                        Some(h) => h.recv().await,
                        None => std::future::pending().await,
                    }
                } => true,
            };
            #[cfg(not(unix))]
            let forced = {
                tick.tick().await;
                false
            };

            let now: Vec<_> = files.iter().map(|p| mtime(p)).collect();
            if !forced && now == stamps {
                continue;
            }
            stamps = now;
            reload(&s, tls.as_ref()).await;
        }
    });
}

async fn reload(s: &Shared, tls: Option<&RustlsConfig>) {
    let mut ok = true;
    if s.cfg.api_keys_file.is_some() {
        match load_keys(&s.cfg, &s.registry) {
            Ok(k) => {
                info!(
                    "API keys reloaded: {} user, {} admin",
                    k.count(Role::User),
                    k.count(Role::Admin)
                );
                s.keys.store(Arc::new(k));
            }
            Err(errs) => {
                ok = false;
                for e in errs {
                    error!("keys not reloaded, keeping the previous ones: {e}");
                }
            }
        }
    }
    if s.cfg.upstreams_file.is_some() {
        match load_upstreams(&s.cfg) {
            Ok(u) => {
                s.pool.reload(u);
            }
            Err(errs) => {
                ok = false;
                for e in errs {
                    error!("backends not reloaded, keeping the previous ones: {e}");
                }
            }
        }
    }
    if s.cfg.model_routes_file.is_some() {
        match load_routes(&s.cfg) {
            Ok(r) => {
                s.pool.reload_routes(r);
            }
            Err(errs) => {
                ok = false;
                for e in errs {
                    error!("model routes not reloaded, keeping the previous ones: {e}");
                }
            }
        }
    }
    if s.cfg.prices_file.is_some() {
        match load_prices(&s.cfg) {
            Ok(p) => {
                info!("model prices reloaded: {} pattern(s)", p.defs().len());
                s.prices.store(Arc::new(p));
            }
            Err(errs) => {
                ok = false;
                for e in errs {
                    error!("model prices not reloaded, keeping the previous ones: {e}");
                }
            }
        }
    }
    if let (Some(t), Some(c), Some(k)) = (tls, &s.cfg.tls_cert, &s.cfg.tls_key) {
        match t.reload_from_pem_file(c, k).await {
            Ok(()) => info!("TLS certificate reloaded"),
            Err(e) => {
                ok = false;
                error!("TLS certificate not reloaded, keeping the previous one: {e}");
            }
        }
    }
    if ok {
        s.metrics.reloads.inc()
    } else {
        s.metrics.reload_errors.inc()
    }
}

/// On SIGTERM or Ctrl-C: report not ready, wait `DRAIN_SECS` so load balancers stop sending
/// traffic, then stop accepting connections and give in-flight requests `SHUTDOWN_TIMEOUT_SECS`.
async fn shutdown(s: AppState, handle: axum_server::Handle<SocketAddr>) {
    let ctrl_c = async {
        let _ = signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut t) => {
                t.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }

    s.draining.store(true, Relaxed);
    if !s.cfg.drain.is_zero() {
        info!(
            "draining: /readyz now answers 503, waiting {}s before closing",
            s.cfg.drain.as_secs()
        );
        tokio::time::sleep(s.cfg.drain).await;
    }
    info!(
        "graceful shutdown: {} request(s) and {} stream(s) in flight, waiting up to {}s",
        s.metrics.in_flight.load(Relaxed).max(0),
        s.metrics.active_streams.load(Relaxed).max(0),
        s.cfg.shutdown_timeout.as_secs()
    );
    handle.graceful_shutdown(Some(s.cfg.shutdown_timeout));
}

/// `ferrum --healthcheck`: local probe for Docker HEALTHCHECK (distroless, no curl).
async fn healthcheck() -> ExitCode {
    let Ok(cfg) = Config::from_env() else {
        return ExitCode::FAILURE;
    };
    let ip = match cfg.bind.ip() {
        IpAddr::V4(v) if v.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v) if v.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let scheme = if cfg.tls() { "https" } else { "http" };
    let addr = SocketAddr::new(ip, cfg.bind.port());
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // Local probe of our own server: its certificate is issued for the public name, not 127.0.0.1.
    let mut client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(3));
    // With automatic certificates the server picks the certificate by name (SNI), so call it by
    // its domain name, resolved to the local address.
    let host = match cfg.acme_domains.first() {
        Some(d) => {
            // A wildcard isn't a name you can connect to; its base name is.
            let d = d.trim_start_matches("*.");
            client = client.resolve(d, addr);
            format!("{d}:{}", addr.port())
        }
        None => addr.to_string(),
    };
    let url = format!("{scheme}://{host}/healthz");
    let client = client.build();
    match client {
        Ok(c) => match c.get(url).send().await {
            Ok(r) if r.status().is_success() => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        },
        Err(_) => ExitCode::FAILURE,
    }
}

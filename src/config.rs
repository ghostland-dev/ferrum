//! Configuration from environment variables.
//!
//! Every value is validated at start-up and all problems are reported at once,
//! so `ferrum --check-config` can be used in CI before a deployment.

use std::{fmt::Write as _, net::SocketAddr, path::PathBuf, str::FromStr, time::Duration};

use crate::{
    backends::{parse_routes, RouteDef},
    budget::{Budget, SpendBudget},
    pricing::{parse_prices, PriceDef},
    translate::Provider,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LbStrategy {
    RoundRobin,
    LeastConn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub public_dir: String,
    pub dashboard: bool,

    // AI backends
    pub upstreams: Vec<String>,
    pub upstreams_file: Option<PathBuf>,
    pub upstream_api_key: Option<String>,
    pub lb: LbStrategy,
    pub cooldown: Duration,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub request_timeout: Duration,
    pub health_interval: Option<Duration>,
    pub health_path: String,
    pub health_timeout: Duration,
    pub model_routes: Vec<RouteDef>,
    pub model_routes_file: Option<PathBuf>,
    pub model_routes_strict: bool,

    // Translation to other provider APIs
    pub anthropic_api_key: Option<String>,
    pub gemini_api_key: Option<String>,
    /// `max_tokens` sent to Anthropic when the client sets none (Anthropic requires one).
    pub translate_max_tokens: u64,

    // Spend
    pub prices: Vec<PriceDef>,
    pub prices_file: Option<PathBuf>,
    pub currency: String,

    // Access control
    pub api_keys: Vec<String>,
    pub admin_keys: Vec<String>,
    pub api_keys_file: Option<PathBuf>,
    pub allow_anonymous: bool,
    pub key_rpm: u32,
    pub key_budget: Option<Budget>,
    pub key_spend_budget: Option<SpendBudget>,
    pub rate_limit_rps: u32,
    pub trust_proxy: bool,
    pub cors_origins: Vec<String>,

    // Cluster
    pub redis_url: Option<String>,
    pub redis_prefix: String,
    pub redis_fail_open: bool,

    // Limits
    pub max_concurrency: usize,
    pub max_body: usize,

    // Cache
    pub cache_ttl: Option<Duration>,
    pub cache_max_entries: usize,
    pub cache_max_body: usize,

    // TLS and headers
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub csp: Option<String>,
    pub hsts_max_age: u64,

    // Automatic certificates
    pub acme_domains: Vec<String>,
    pub acme_contact: Vec<String>,
    pub acme_cache: PathBuf,
    pub acme_directory: String,
    pub acme_ca_file: Option<PathBuf>,
    pub acme_challenge: Challenge,
    pub acme_dns: Option<DnsProvider>,
    pub acme_dns_wait: Duration,
    pub acme_store: AcmeStore,

    // OpenTelemetry
    /// Traces are exported when this is set.
    pub otel_endpoint: Option<String>,
    pub otel_protocol: Protocol,
    /// Metrics are exported when `OTEL_METRICS_EXPORTER=otlp`.
    pub otel_metrics: bool,
    pub otel_metrics_endpoint: Option<String>,
    pub otel_metrics_protocol: Protocol,
    pub otel_service_name: String,
    pub otel_sample_ratio: f64,

    // Operations
    pub log_format: LogFormat,
    pub access_log: bool,
    pub drain: Duration,
    pub shutdown_timeout: Duration,
    pub reload_interval: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Challenge {
    TlsAlpn01,
    Dns01,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DnsProvider {
    /// Cloudflare API with a token that can edit DNS records of the zone.
    Cloudflare { token: String, api: String },
    /// A program called as `HOOK set|unset NAME VALUE`.
    Exec(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcmeStore {
    Dir,
    Redis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    HttpProtobuf,
    Grpc,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::HttpProtobuf => "http/protobuf",
            Protocol::Grpc => "grpc",
        }
    }
}

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";

pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";
pub const LETS_ENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";

pub const DEFAULT_CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

/// Reads configuration through a lookup function so tests don't touch the process environment.
struct Env<'a> {
    get: &'a dyn Fn(&str) -> Option<String>,
    errors: Vec<String>,
}

impl Env<'_> {
    fn raw(&self, key: &str) -> Option<String> {
        (self.get)(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
    fn str(&self, key: &str, default: &str) -> String {
        self.raw(key).unwrap_or_else(|| default.to_string())
    }
    fn first(&self, keys: &[&str]) -> Option<String> {
        keys.iter().find_map(|k| self.raw(k))
    }
    fn parse<T: FromStr>(&mut self, key: &str, default: T) -> T {
        match self.raw(key) {
            None => default,
            Some(v) => v.parse().unwrap_or_else(|_| {
                self.errors.push(format!("{key}: invalid value {v:?}"));
                default
            }),
        }
    }
    fn bool(&mut self, key: &str, default: bool) -> bool {
        match self.raw(key).map(|v| v.to_ascii_lowercase()) {
            None => default,
            Some(v) if matches!(v.as_str(), "1" | "true" | "yes" | "on") => true,
            Some(v) if matches!(v.as_str(), "0" | "false" | "no" | "off") => false,
            Some(v) => {
                self.errors
                    .push(format!("{key}: expected true or false, got {v:?}"));
                default
            }
        }
    }
    fn secs(&mut self, key: &str, default: u64) -> Duration {
        Duration::from_secs(self.parse(key, default))
    }
    fn path(&self, key: &str) -> Option<PathBuf> {
        self.raw(key).map(PathBuf::from)
    }
}

pub fn split_list(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty() && !x.starts_with('#'))
}

/// Checks that a backend URL is absolute http(s) with a host. A provider prefix
/// (`anthropic+https://…`, `gemini+https://…`) asks for translation from the OpenAI format;
/// `openai+` is the same as no prefix.
pub fn validate_upstream(u: &str) -> Result<String, String> {
    let (provider, rest) = Provider::split(u);
    let url = reqwest::Url::parse(rest).map_err(|e| format!("invalid backend URL {u:?}: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!(
            "backend URL {u:?} must start with http:// or https://, optionally after anthropic+ or gemini+"
        ));
    }
    let rest = rest.trim_end_matches('/');
    Ok(match provider {
        Provider::OpenAi => rest.to_string(),
        p => format!("{}+{rest}", p.as_str()),
    })
}

impl Config {
    pub fn from_env() -> Result<Self, Vec<String>> {
        Self::from_lookup(&|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, Vec<String>> {
        let mut e = Env {
            get,
            errors: Vec::new(),
        };

        let bind_s = e.str("BIND", "0.0.0.0:8080");
        let bind = bind_s.parse().unwrap_or_else(|_| {
            e.errors
                .push(format!("BIND: expected host:port, got {bind_s:?}"));
            SocketAddr::from(([0, 0, 0, 0], 8080))
        });

        let upstreams_file = e.path("UPSTREAM_URLS_FILE");
        let upstream_src = e.first(&["UPSTREAM_URLS", "UPSTREAM_URL"]);
        let mut upstreams = Vec::new();
        if upstreams_file.is_none() {
            let src = upstream_src.unwrap_or_else(|| "http://127.0.0.1:11434".into());
            for u in split_list(&src) {
                match validate_upstream(u) {
                    Ok(u) => upstreams.push(u),
                    Err(err) => e.errors.push(format!("UPSTREAM_URLS: {err}")),
                }
            }
            if upstreams.is_empty() {
                e.errors
                    .push("UPSTREAM_URLS: at least one backend is required".into());
            }
        } else if upstream_src.is_some() {
            e.errors
                .push("set either UPSTREAM_URLS or UPSTREAM_URLS_FILE, not both".into());
        }

        let lb = match e.str("LB_STRATEGY", "round_robin").as_str() {
            "round_robin" | "round-robin" | "rr" => LbStrategy::RoundRobin,
            "least_conn" | "least-conn" | "least_connections" => LbStrategy::LeastConn,
            other => {
                e.errors.push(format!(
                    "LB_STRATEGY: expected round_robin or least_conn, got {other:?}"
                ));
                LbStrategy::RoundRobin
            }
        };

        let log_format = match e.str("LOG_FORMAT", "text").as_str() {
            "text" => LogFormat::Text,
            "json" => LogFormat::Json,
            other => {
                e.errors
                    .push(format!("LOG_FORMAT: expected text or json, got {other:?}"));
                LogFormat::Text
            }
        };

        let list = |e: &Env, keys: &[&str]| -> Vec<String> {
            e.first(keys)
                .map(|s| split_list(&s).map(String::from).collect())
                .unwrap_or_default()
        };
        let api_keys = list(&e, &["API_KEYS", "API_KEY"]);
        let admin_keys = list(&e, &["ADMIN_KEYS"]);
        let cors_origins = list(&e, &["CORS_ALLOWED_ORIGINS"]);
        for o in &cors_origins {
            if o != "*" && !(o.starts_with("http://") || o.starts_with("https://")) {
                e.errors.push(format!(
                    "CORS_ALLOWED_ORIGINS: {o:?} must be * or start with http:// or https://"
                ));
            }
        }

        let tls_cert = e.path("TLS_CERT_FILE");
        let tls_key = e.path("TLS_KEY_FILE");
        if tls_cert.is_some() != tls_key.is_some() {
            e.errors
                .push("TLS_CERT_FILE and TLS_KEY_FILE must be set together".into());
        }

        let health = e.parse("HEALTH_CHECK_INTERVAL_SECS", 0u64);
        let cache_ttl = e.parse("CACHE_TTL_SECS", 0u64);
        let rate_limit_rps = e.parse("RATE_LIMIT_RPS", 20u32);
        if rate_limit_rps == 0 {
            e.errors.push("RATE_LIMIT_RPS must be at least 1".into());
        }
        let max_concurrency = e.parse("MAX_CONCURRENCY", 1024usize);
        if max_concurrency == 0 {
            e.errors.push("MAX_CONCURRENCY must be at least 1".into());
        }

        let mut health_path = e.str("HEALTH_CHECK_PATH", "/");
        if !health_path.starts_with('/') {
            health_path.insert(0, '/');
        }

        let model_routes_file = e.path("MODEL_ROUTES_FILE");
        let model_routes = match e.raw("MODEL_ROUTES") {
            Some(_) if model_routes_file.is_some() => {
                e.errors
                    .push("set either MODEL_ROUTES or MODEL_ROUTES_FILE, not both".into());
                Vec::new()
            }
            Some(text) => parse_routes(&text).unwrap_or_else(|errs| {
                e.errors
                    .extend(errs.into_iter().map(|x| format!("MODEL_ROUTES: {x}")));
                Vec::new()
            }),
            None => Vec::new(),
        };

        let prices_file = e.path("MODEL_PRICES_FILE");
        let prices = match e.raw("MODEL_PRICES") {
            Some(_) if prices_file.is_some() => {
                e.errors
                    .push("set either MODEL_PRICES or MODEL_PRICES_FILE, not both".into());
                Vec::new()
            }
            Some(text) => parse_prices(&text).unwrap_or_else(|errs| {
                e.errors
                    .extend(errs.into_iter().map(|x| format!("MODEL_PRICES: {x}")));
                Vec::new()
            }),
            None => Vec::new(),
        };
        let currency = e.str("PRICE_CURRENCY", "USD").to_ascii_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
            e.errors.push(format!(
                "PRICE_CURRENCY: expected a 3-letter currency code such as USD or EUR, got {currency:?}"
            ));
        }
        let translate_max_tokens = e.parse("TRANSLATE_MAX_TOKENS", 4096u64);
        if translate_max_tokens == 0 {
            e.errors
                .push("TRANSLATE_MAX_TOKENS must be at least 1".into());
        }

        let acme_domains = list(&e, &["ACME_DOMAINS"]);
        let acme_challenge = match e.str("ACME_CHALLENGE", "tls-alpn-01").as_str() {
            "tls-alpn-01" => Challenge::TlsAlpn01,
            "dns-01" => Challenge::Dns01,
            other => {
                e.errors.push(format!(
                    "ACME_CHALLENGE: expected tls-alpn-01 or dns-01, got {other:?}"
                ));
                Challenge::TlsAlpn01
            }
        };
        for d in &acme_domains {
            let (wild, d) = match d.strip_prefix("*.") {
                Some(rest) => (true, rest),
                None => (false, d.as_str()),
            };
            if wild && acme_challenge != Challenge::Dns01 {
                e.errors.push(format!(
                    "ACME_DOMAINS: the wildcard *.{d} needs ACME_CHALLENGE=dns-01"
                ));
                continue;
            }
            let ok = d.len() <= 253
                && d.contains('.')
                && d.split('.').all(|l| {
                    !l.is_empty()
                        && l.len() <= 63
                        && !l.starts_with('-')
                        && !l.ends_with('-')
                        && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                });
            if !ok {
                e.errors
                    .push(format!("ACME_DOMAINS: {d:?} is not a valid domain name"));
            }
        }
        if !acme_domains.is_empty() && tls_cert.is_some() {
            e.errors
                .push("set either ACME_DOMAINS or TLS_CERT_FILE / TLS_KEY_FILE, not both".into());
        }
        let acme_directory = match e.str("ACME_DIRECTORY", "letsencrypt").as_str() {
            "letsencrypt" | "production" => LETS_ENCRYPT.to_string(),
            "letsencrypt-staging" | "staging" => LETS_ENCRYPT_STAGING.to_string(),
            url if url.starts_with("https://") => url.to_string(),
            other => {
                e.errors.push(format!(
                    "ACME_DIRECTORY: expected letsencrypt, letsencrypt-staging or an https:// URL, got {other:?}"
                ));
                LETS_ENCRYPT.to_string()
            }
        };
        let acme_dns = match (acme_challenge, e.raw("ACME_DNS_PROVIDER").as_deref()) {
            (Challenge::TlsAlpn01, None) => None,
            (Challenge::TlsAlpn01, Some(_)) => {
                e.errors
                    .push("ACME_DNS_PROVIDER needs ACME_CHALLENGE=dns-01".into());
                None
            }
            (Challenge::Dns01, Some("cloudflare")) => match e.raw("CLOUDFLARE_API_TOKEN") {
                Some(token) => Some(DnsProvider::Cloudflare {
                    token,
                    api: e
                        .str("CLOUDFLARE_API_URL", CLOUDFLARE_API)
                        .trim_end_matches('/')
                        .to_string(),
                }),
                None => {
                    e.errors
                        .push("ACME_DNS_PROVIDER=cloudflare needs CLOUDFLARE_API_TOKEN".into());
                    None
                }
            },
            (Challenge::Dns01, Some("exec")) => match e.path("ACME_DNS_HOOK") {
                Some(p) => Some(DnsProvider::Exec(p)),
                None => {
                    e.errors.push(
                        "ACME_DNS_PROVIDER=exec needs ACME_DNS_HOOK, the program that sets the TXT records".into(),
                    );
                    None
                }
            },
            (Challenge::Dns01, Some(other)) => {
                e.errors.push(format!(
                    "ACME_DNS_PROVIDER: expected cloudflare or exec, got {other:?}"
                ));
                None
            }
            (Challenge::Dns01, None) => {
                if !acme_domains.is_empty() {
                    e.errors.push(
                        "ACME_CHALLENGE=dns-01 needs ACME_DNS_PROVIDER (cloudflare or exec)".into(),
                    );
                }
                None
            }
        };
        let acme_store = match e.str("ACME_STORE", "dir").as_str() {
            "dir" => AcmeStore::Dir,
            "redis" => AcmeStore::Redis,
            other => {
                e.errors
                    .push(format!("ACME_STORE: expected dir or redis, got {other:?}"));
                AcmeStore::Dir
            }
        };
        if acme_store == AcmeStore::Redis {
            if acme_challenge != Challenge::Dns01 {
                e.errors
                    .push("ACME_STORE=redis needs ACME_CHALLENGE=dns-01".into());
            }
            if e.raw("REDIS_URL").is_none() {
                e.errors.push("ACME_STORE=redis needs REDIS_URL".into());
            }
        }
        let acme_contact = list(&e, &["ACME_CONTACT"])
            .into_iter()
            .map(|c| {
                if c.contains(':') {
                    c
                } else {
                    format!("mailto:{c}")
                }
            })
            .collect();

        let otel_off = e.bool("OTEL_SDK_DISABLED", false);
        let protocol = |e: &mut Env, signal: &str| {
            let key = format!("OTEL_EXPORTER_OTLP_{signal}_PROTOCOL");
            match e.first(&[&key, "OTEL_EXPORTER_OTLP_PROTOCOL"]).as_deref() {
                None | Some("http/protobuf") => Protocol::HttpProtobuf,
                Some("grpc") => Protocol::Grpc,
                Some(other) => {
                    e.errors.push(format!(
                        "{key}: expected http/protobuf or grpc, got {other:?} (http/json is not supported)"
                    ));
                    Protocol::HttpProtobuf
                }
            }
        };
        let otel_protocol = protocol(&mut e, "TRACES");
        let otel_metrics_protocol = protocol(&mut e, "METRICS");
        let traces_on = match e.str("OTEL_TRACES_EXPORTER", "otlp").as_str() {
            "otlp" => true,
            "none" => false,
            other => {
                e.errors.push(format!(
                    "OTEL_TRACES_EXPORTER: expected otlp or none, got {other:?}"
                ));
                false
            }
        };
        let otel_metrics = match e.str("OTEL_METRICS_EXPORTER", "none").as_str() {
            "otlp" => !otel_off,
            "none" | "prometheus" => false,
            other => {
                e.errors.push(format!(
                    "OTEL_METRICS_EXPORTER: expected otlp or none, got {other:?}"
                ));
                false
            }
        };
        let otel_endpoint = if otel_off || !traces_on {
            None
        } else {
            e.first(&[
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "OTEL_EXPORTER_OTLP_ENDPOINT",
            ])
        };
        let otel_metrics_endpoint = e.first(&[
            "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
        ]);
        for u in otel_endpoint.iter().chain(otel_metrics_endpoint.iter()) {
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                e.errors.push(format!(
                    "OTEL_EXPORTER_OTLP_ENDPOINT: {u:?} must start with http:// or https://"
                ));
                break;
            }
        }
        let otel_sample_ratio = e.parse("OTEL_TRACES_SAMPLER_ARG", 1.0f64);
        if !(0.0..=1.0).contains(&otel_sample_ratio) {
            e.errors
                .push("OTEL_TRACES_SAMPLER_ARG must be between 0 and 1".into());
        }

        let csp = match (e.get)("CONTENT_SECURITY_POLICY") {
            None => Some(DEFAULT_CSP.to_string()),
            Some(v) if v.trim().is_empty() || v.trim() == "off" => None,
            Some(v) => Some(v.trim().to_string()),
        };

        let cfg = Config {
            bind,
            public_dir: e.str("PUBLIC_DIR", "public"),
            dashboard: e.bool("DASHBOARD", true),
            upstreams,
            upstreams_file,
            upstream_api_key: e.raw("UPSTREAM_API_KEY"),
            lb,
            cooldown: e.secs("BACKEND_COOLDOWN_SECS", 10),
            connect_timeout: e.secs("UPSTREAM_CONNECT_TIMEOUT_SECS", 5),
            read_timeout: e.secs("UPSTREAM_READ_TIMEOUT_SECS", 300),
            request_timeout: e.secs("REQUEST_TIMEOUT_SECS", 300),
            health_interval: (health > 0).then(|| Duration::from_secs(health)),
            health_path,
            health_timeout: e.secs("HEALTH_CHECK_TIMEOUT_SECS", 2),
            model_routes,
            model_routes_file,
            model_routes_strict: e.bool("MODEL_ROUTES_STRICT", false),
            anthropic_api_key: e.raw("ANTHROPIC_API_KEY"),
            gemini_api_key: e.raw("GEMINI_API_KEY"),
            translate_max_tokens,
            prices,
            prices_file,
            currency,
            api_keys,
            admin_keys,
            api_keys_file: e.path("API_KEYS_FILE"),
            allow_anonymous: e.bool("ALLOW_ANONYMOUS", false),
            key_rpm: e.parse("KEY_RATE_LIMIT_RPM", 0u32),
            key_budget: match e.raw("KEY_TOKEN_BUDGET") {
                None => None,
                Some(v) if v == "none" || v == "0" => None,
                Some(v) => Budget::parse(&v)
                    .map_err(|err| e.errors.push(format!("KEY_TOKEN_BUDGET: {err}")))
                    .ok(),
            },
            key_spend_budget: match e.raw("KEY_SPEND_BUDGET") {
                None => None,
                Some(v) if v == "none" || v == "0" => None,
                Some(v) => SpendBudget::parse(&v)
                    .map_err(|err| e.errors.push(format!("KEY_SPEND_BUDGET: {err}")))
                    .ok(),
            },
            rate_limit_rps,
            trust_proxy: e.bool("TRUST_PROXY", false),
            cors_origins,
            redis_url: e.raw("REDIS_URL"),
            redis_prefix: e.str("REDIS_PREFIX", "ferrum:"),
            redis_fail_open: e.bool("REDIS_FAIL_OPEN", true),
            max_concurrency,
            max_body: e.parse("MAX_BODY_BYTES", 10 * 1024 * 1024usize),
            cache_ttl: (cache_ttl > 0).then(|| Duration::from_secs(cache_ttl)),
            cache_max_entries: e.parse("CACHE_MAX_ENTRIES", 1000usize),
            cache_max_body: e.parse("CACHE_MAX_BODY_BYTES", 1024 * 1024usize),
            tls_cert,
            tls_key,
            csp,
            hsts_max_age: e.parse("HSTS_MAX_AGE", 63_072_000u64),
            acme_domains,
            acme_contact,
            acme_cache: e
                .path("ACME_CACHE_DIR")
                .unwrap_or_else(|| PathBuf::from("acme-cache")),
            acme_directory,
            acme_ca_file: e.path("ACME_CA_FILE"),
            acme_challenge,
            acme_dns,
            acme_dns_wait: e.secs("ACME_DNS_WAIT_SECS", 20),
            acme_store,
            otel_endpoint,
            otel_protocol,
            otel_metrics,
            otel_metrics_endpoint,
            otel_metrics_protocol,
            otel_service_name: e.str("OTEL_SERVICE_NAME", "ferrum"),
            otel_sample_ratio,
            log_format,
            access_log: e.bool("ACCESS_LOG", true),
            drain: e.secs("DRAIN_SECS", 0),
            shutdown_timeout: e.secs("SHUTDOWN_TIMEOUT_SECS", 30),
            reload_interval: e.secs("RELOAD_INTERVAL_SECS", 5),
        };

        if cfg.redis_url.as_deref().is_some_and(|u| {
            !(u.starts_with("redis://") || u.starts_with("rediss://") || u.starts_with("unix://"))
        }) {
            e.errors
                .push("REDIS_URL must start with redis://, rediss:// or unix://".into());
        }

        if e.errors.is_empty() {
            Ok(cfg)
        } else {
            Err(e.errors)
        }
    }

    /// HTTPS is on, with a certificate file or with automatic certificates.
    pub fn tls(&self) -> bool {
        self.tls_cert.is_some() || self.acme()
    }

    pub fn acme(&self) -> bool {
        !self.acme_domains.is_empty()
    }

    /// Human-readable summary for `--check-config`. Secrets are never printed.
    pub fn summary(&self, keys: usize, admin: usize) -> String {
        let mut s = String::new();
        let on = |b: bool| if b { "on" } else { "off" };
        let _ = writeln!(
            s,
            "listen            {} ({})",
            self.bind,
            if self.tls() { "https" } else { "http" }
        );
        let _ = writeln!(s, "static files      {}", self.public_dir);
        match &self.upstreams_file {
            Some(p) => {
                let _ = writeln!(s, "backends          from {} (reloaded live)", p.display());
            }
            None => {
                let _ = writeln!(s, "backends          {}", self.upstreams.join(", "));
            }
        }
        match (&self.model_routes_file, self.model_routes.len()) {
            (Some(p), _) => {
                let _ = writeln!(s, "model routes      from {} (reloaded live)", p.display());
            }
            (None, 0) => {
                let _ = writeln!(
                    s,
                    "model routes      none, every model uses the backends above"
                );
            }
            (None, n) => {
                let _ = writeln!(
                    s,
                    "model routes      {n}: {}{}",
                    self.model_routes
                        .iter()
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    if self.model_routes_strict {
                        ", unknown models refused"
                    } else {
                        ""
                    }
                );
            }
        }
        let _ = writeln!(
            s,
            "load balancing    {}, cooldown {}s",
            match self.lb {
                LbStrategy::RoundRobin => "round_robin",
                LbStrategy::LeastConn => "least_conn",
            },
            self.cooldown.as_secs()
        );
        let _ = writeln!(
            s,
            "health checks     {}",
            self.health_interval
                .map(|d| format!("every {}s on {}", d.as_secs(), self.health_path))
                .unwrap_or_else(|| "passive only".into())
        );
        let _ = writeln!(
            s,
            "API keys          {keys} user, {admin} admin{}",
            if self.api_keys_file.is_some() {
                " (file reloaded live)"
            } else {
                ""
            }
        );
        let _ = writeln!(s, "anonymous access  {}", on(self.allow_anonymous));
        let _ = writeln!(
            s,
            "rate limit        {} req/s per IP{}",
            self.rate_limit_rps,
            if self.key_rpm > 0 {
                format!(", {} req/min per key", self.key_rpm)
            } else {
                String::new()
            }
        );
        let _ = writeln!(
            s,
            "token budget      {}",
            match self.key_budget {
                Some(b) => format!(
                    "{} tokens per {} per key by default{}",
                    b.tokens,
                    b.period.as_str(),
                    if self.redis_url.is_some() {
                        ", counted across the cluster in Redis"
                    } else {
                        ", counted by each instance"
                    }
                ),
                None => "none by default (tokens= in the keys file sets one per key)".into(),
            }
        );
        let _ = writeln!(
            s,
            "prices            {}",
            match (&self.prices_file, self.prices.len()) {
                (Some(p), _) => format!("from {} (reloaded live), {}", p.display(), self.currency),
                (None, 0) => "none, spend is not tracked".into(),
                (None, n) => format!("{n} model pattern(s), {}", self.currency),
            }
        );
        let _ = writeln!(
            s,
            "spend budget      {}",
            match self.key_spend_budget {
                Some(b) => format!(
                    "{} {} per {} per key by default",
                    crate::pricing::money(b.nanos),
                    self.currency,
                    b.period.as_str()
                ),
                None => "none by default (spend= in the keys file sets one per key)".into(),
            }
        );
        let _ = writeln!(
            s,
            "translation       Anthropic key {}, Gemini key {}",
            if self.anthropic_api_key.is_some() {
                "set"
            } else {
                "not set"
            },
            if self.gemini_api_key.is_some() {
                "set"
            } else {
                "not set"
            }
        );
        let _ = writeln!(
            s,
            "shared limits     {}",
            if self.redis_url.is_some() {
                format!(
                    "redis (fail {})",
                    if self.redis_fail_open {
                        "open"
                    } else {
                        "closed"
                    }
                )
            } else {
                "local to this instance".into()
            }
        );
        let _ = writeln!(
            s,
            "response cache    {}",
            self.cache_ttl
                .map(|d| format!("{}s, {} entries max", d.as_secs(), self.cache_max_entries))
                .unwrap_or_else(|| "off".into())
        );
        let _ = writeln!(
            s,
            "CORS              {}",
            if self.cors_origins.is_empty() {
                "off".into()
            } else {
                self.cors_origins.join(", ")
            }
        );
        let _ = writeln!(s, "trust proxy       {}", on(self.trust_proxy));
        if self.acme() {
            let challenge = match (&self.acme_challenge, &self.acme_dns) {
                (Challenge::Dns01, Some(DnsProvider::Cloudflare { .. })) => {
                    "DNS-01 through Cloudflare"
                }
                (Challenge::Dns01, Some(DnsProvider::Exec(_))) => "DNS-01 through ACME_DNS_HOOK",
                _ => "TLS-ALPN-01 on port 443",
            };
            let _ = writeln!(
                s,
                "certificates      automatic for {} from {}, {challenge}, stored in {}",
                self.acme_domains.join(", "),
                self.acme_directory,
                match self.acme_store {
                    AcmeStore::Redis => "Redis, shared by the cluster".to_string(),
                    AcmeStore::Dir => self.acme_cache.display().to_string(),
                }
            );
        }
        let _ = writeln!(
            s,
            "tracing           {}",
            match &self.otel_endpoint {
                Some(u) => format!(
                    "OpenTelemetry to {u} over {} as {:?}, {}% of traces sampled",
                    self.otel_protocol.as_str(),
                    self.otel_service_name,
                    self.otel_sample_ratio * 100.0
                ),
                None => "off".into(),
            }
        );
        let _ = writeln!(
            s,
            "OTLP metrics      {}",
            if self.otel_metrics {
                format!(
                    "to {} over {}",
                    self.otel_metrics_endpoint.as_deref().unwrap_or(
                        if self.otel_metrics_protocol == Protocol::Grpc {
                            "http://localhost:4317 (default)"
                        } else {
                            "http://localhost:4318 (default)"
                        }
                    ),
                    self.otel_metrics_protocol.as_str()
                )
            } else {
                "off".into()
            }
        );
        let _ = writeln!(
            s,
            "logs              {:?}, access log {}",
            self.log_format,
            on(self.access_log)
        );
        let _ = write!(
            s,
            "shutdown          drain {}s, timeout {}s",
            self.drain.as_secs(),
            self.shutdown_timeout.as_secs()
        );
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(vars: &[(&str, &str)]) -> Result<Config, Vec<String>> {
        let m: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(&move |k| m.get(k).cloned())
    }

    #[test]
    fn defaults_are_valid() {
        let c = cfg(&[]).unwrap();
        assert_eq!(c.upstreams, ["http://127.0.0.1:11434"]);
        assert_eq!(c.lb, LbStrategy::RoundRobin);
        assert!(!c.allow_anonymous);
        assert!(c.csp.is_some());
    }

    #[test]
    fn collects_every_error() {
        let errs = cfg(&[
            ("BIND", "nope"),
            ("RATE_LIMIT_RPS", "x"),
            ("UPSTREAM_URLS", "ftp://a"),
            ("TLS_CERT_FILE", "/c.pem"),
            ("LB_STRATEGY", "random"),
        ])
        .unwrap_err();
        assert!(errs.len() >= 5, "{errs:?}");
    }

    #[test]
    fn lists_and_urls() {
        let c = cfg(&[
            ("UPSTREAM_URLS", "http://a:1/, https://b:2 ,,"),
            ("API_KEYS", "k1, k2"),
        ])
        .unwrap();
        assert_eq!(c.upstreams, ["http://a:1", "https://b:2"]);
        assert_eq!(c.api_keys, ["k1", "k2"]);
    }

    #[test]
    fn csp_can_be_disabled() {
        assert!(cfg(&[("CONTENT_SECURITY_POLICY", "off")])
            .unwrap()
            .csp
            .is_none());
    }

    #[test]
    fn routes_acme_and_otel() {
        let c = cfg(&[
            (
                "MODEL_ROUTES",
                "llama3* http://gpu1:8000,http://gpu2:8000; embed http://cpu:8000",
            ),
            ("ACME_DOMAINS", "ai.example.com, api.example.com"),
            ("ACME_CONTACT", "ops@example.com"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
            ("OTEL_TRACES_SAMPLER_ARG", "0.25"),
        ])
        .unwrap();
        assert_eq!(c.model_routes.len(), 2);
        assert!(c.tls() && c.acme());
        assert_eq!(c.acme_contact, ["mailto:ops@example.com"]);
        assert_eq!(c.acme_directory, LETS_ENCRYPT);
        assert_eq!(c.otel_sample_ratio, 0.25);
        let errs = cfg(&[
            ("ACME_DOMAINS", "*.example.com"),
            ("TLS_CERT_FILE", "/c"),
            ("TLS_KEY_FILE", "/k"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "collector:4318"),
            ("OTEL_TRACES_SAMPLER_ARG", "2"),
            ("MODEL_ROUTES", "x"),
        ])
        .unwrap_err();
        assert_eq!(errs.len(), 5, "{errs:?}");
        assert!(cfg(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"),
            ("OTEL_SDK_DISABLED", "true")
        ])
        .unwrap()
        .otel_endpoint
        .is_none());
    }

    #[test]
    fn prices_spend_budget_and_providers() {
        let c = cfg(&[
            (
                "UPSTREAM_URLS",
                "anthropic+https://api.anthropic.com/,openai+http://vllm:8000,http://ollama:11434",
            ),
            (
                "MODEL_ROUTES",
                "gemini-* gemini+https://generativelanguage.googleapis.com",
            ),
            ("MODEL_PRICES", "gpt-4o 2.5 10; claude-* 3 15"),
            ("PRICE_CURRENCY", "eur"),
            ("KEY_SPEND_BUDGET", "25/month"),
        ])
        .unwrap();
        assert_eq!(
            c.upstreams,
            [
                "anthropic+https://api.anthropic.com",
                "http://vllm:8000",
                "http://ollama:11434"
            ]
        );
        assert_eq!(
            c.model_routes[0].urls,
            ["gemini+https://generativelanguage.googleapis.com"]
        );
        assert_eq!(c.prices.len(), 2);
        assert_eq!(c.currency, "EUR");
        assert_eq!(c.key_spend_budget.unwrap().nanos, 25_000_000_000);
        assert_eq!(c.translate_max_tokens, 4096);
        let errs = cfg(&[
            ("UPSTREAM_URLS", "mistral+https://api.mistral.ai"),
            ("MODEL_PRICES", "gpt-4o 2.5"),
            ("PRICE_CURRENCY", "dollars"),
            ("KEY_SPEND_BUDGET", "lots/month"),
            ("TRANSLATE_MAX_TOKENS", "0"),
        ])
        .unwrap_err();
        // the unknown provider also leaves no backend
        assert_eq!(errs.len(), 6, "{errs:?}");
        assert!(cfg(&[("MODEL_PRICES", "a 1 1"), ("MODEL_PRICES_FILE", "/p")]).is_err());
    }

    #[test]
    fn budgets_dns01_and_otlp_protocols() {
        let c = cfg(&[
            ("KEY_TOKEN_BUDGET", "2m/month"),
            ("ACME_DOMAINS", "*.example.com,example.com"),
            ("ACME_CHALLENGE", "dns-01"),
            ("ACME_DNS_PROVIDER", "cloudflare"),
            ("CLOUDFLARE_API_TOKEN", "t"),
            ("ACME_STORE", "redis"),
            ("REDIS_URL", "redis://r:6379"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4317"),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
            ("OTEL_EXPORTER_OTLP_METRICS_PROTOCOL", "http/protobuf"),
            ("OTEL_METRICS_EXPORTER", "otlp"),
        ])
        .unwrap();
        assert_eq!(c.key_budget.unwrap().tokens, 2_000_000);
        assert_eq!(c.acme_challenge, Challenge::Dns01);
        assert!(matches!(c.acme_dns, Some(DnsProvider::Cloudflare { .. })));
        assert_eq!(c.otel_protocol, Protocol::Grpc);
        assert_eq!(c.otel_metrics_protocol, Protocol::HttpProtobuf);
        assert!(c.otel_metrics);
        let errs = cfg(&[
            ("KEY_TOKEN_BUDGET", "5/year"),
            ("ACME_DOMAINS", "*.example.com"),
            ("ACME_STORE", "redis"),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
        ])
        .unwrap_err();
        // budget, wildcard without dns-01, store without dns-01, store without Redis, protocol x2
        assert_eq!(errs.len(), 6, "{errs:?}");
        let errs = cfg(&[
            ("ACME_DOMAINS", "a.example.com"),
            ("ACME_CHALLENGE", "dns-01"),
        ])
        .unwrap_err();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(cfg(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"),
            ("OTEL_TRACES_EXPORTER", "none")
        ])
        .unwrap()
        .otel_endpoint
        .is_none());
    }

    #[test]
    fn list_parsing() {
        let v: Vec<_> = split_list(" a, b ,,c \n# comment\nd").collect();
        assert_eq!(v, ["a", "b", "c", "d"]);
    }
}

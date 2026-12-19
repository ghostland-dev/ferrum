//! Configuration from environment variables.
//!
//! Every value is validated at start-up and all problems are reported at once,
//! so `ferrum --check-config` can be used in CI before a deployment.

use std::{fmt::Write as _, net::SocketAddr, path::PathBuf, str::FromStr, time::Duration};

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

    // Access control
    pub api_keys: Vec<String>,
    pub admin_keys: Vec<String>,
    pub api_keys_file: Option<PathBuf>,
    pub allow_anonymous: bool,
    pub key_rpm: u32,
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

    // Operations
    pub log_format: LogFormat,
    pub access_log: bool,
    pub drain: Duration,
    pub shutdown_timeout: Duration,
    pub reload_interval: Duration,
}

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

/// Checks that a backend URL is absolute http(s) with a host.
pub fn validate_upstream(u: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(u).map_err(|e| format!("invalid backend URL {u:?}: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!(
            "backend URL {u:?} must start with http:// or https://"
        ));
    }
    Ok(u.trim_end_matches('/').to_string())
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
            api_keys,
            admin_keys,
            api_keys_file: e.path("API_KEYS_FILE"),
            allow_anonymous: e.bool("ALLOW_ANONYMOUS", false),
            key_rpm: e.parse("KEY_RATE_LIMIT_RPM", 0u32),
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

    pub fn tls(&self) -> bool {
        self.tls_cert.is_some()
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
    fn list_parsing() {
        let v: Vec<_> = split_list(" a, b ,,c \n# comment\nd").collect();
        assert_eq!(v, ["a", "b", "c", "d"]);
    }
}

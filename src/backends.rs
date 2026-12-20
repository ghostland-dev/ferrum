//! The pool of AI backends: selection, passive failure tracking, active health checks,
//! routing by model name and live reload of the backend lists.
//!
//! Backends are grouped: the default group comes from `UPSTREAM_URLS`, and each model route
//! (`MODEL_ROUTES`) is a group of its own. A URL that appears in several groups is one
//! `Backend`, so its health, load and counters are shared.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use tracing::{info, warn};

use crate::{
    config::LbStrategy,
    metrics::{Counter, Histogram},
    translate::Provider,
};

pub struct Backend {
    /// The URL as configured, provider prefix included: the backend's name in metrics.
    pub url: String,
    /// The URL requests are sent to, without the provider prefix.
    pub base: String,
    /// The API the backend speaks.
    pub provider: Provider,
    /// Milliseconds since start-up until which the backend is paused.
    pub down_until: AtomicU64,
    /// Requests currently using this backend, streams included.
    pub active: AtomicI64,
    pub requests: Counter,
    pub errors: Counter,
    /// Time until the backend's response headers (time to first byte).
    pub ttfb: Histogram,
    /// Full response time, until the last byte of the stream.
    pub duration: Histogram,
    pub tokens: Tokens,
}

/// Token counters read from backend responses.
#[derive(Default)]
pub struct Tokens {
    pub prompt: Counter,
    pub completion: Counter,
}

impl Tokens {
    pub fn add(&self, prompt: u64, completion: u64) {
        self.prompt.add(prompt);
        self.completion.add(completion);
    }
}

impl Backend {
    pub fn new(url: String) -> Self {
        let (provider, base) = Provider::split(&url);
        Self {
            base: base.to_string(),
            provider,
            url,
            down_until: AtomicU64::new(0),
            active: AtomicI64::new(0),
            requests: Counter::default(),
            errors: Counter::default(),
            ttfb: Histogram::default(),
            duration: Histogram::default(),
            tokens: Tokens::default(),
        }
    }
}

/// How a model route matches the `model` field of a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pattern {
    Exact(String),
    Prefix(String),
}

impl Pattern {
    pub fn parse(p: &str) -> Result<Self, String> {
        match p.strip_suffix('*') {
            Some(prefix) if prefix.contains('*') => Err(format!(
                "model pattern {p:?}: '*' is only allowed at the end"
            )),
            Some(prefix) => Ok(Pattern::Prefix(prefix.to_string())),
            None if p.contains('*') => Err(format!(
                "model pattern {p:?}: '*' is only allowed at the end"
            )),
            None if p.is_empty() => Err("empty model pattern".into()),
            None => Ok(Pattern::Exact(p.to_string())),
        }
    }
}

/// One route of `MODEL_ROUTES`: a model pattern and the backends that serve it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDef {
    pub name: String,
    pub pattern: Pattern,
    pub urls: Vec<String>,
}

/// Counters per group, kept across reloads as long as the group name doesn't change.
#[derive(Default)]
pub struct GroupStats {
    pub requests: Counter,
    pub tokens: Tokens,
    /// Spend of the route's responses, in nanos of the price currency.
    pub spend: Counter,
}

pub struct Group {
    pub name: Arc<str>,
    pattern: Option<Pattern>,
    pub backends: Vec<Arc<Backend>>,
    rr: AtomicUsize,
    pub stats: Arc<GroupStats>,
}

struct Groups {
    default: Arc<Group>,
    routes: Vec<Arc<Group>>,
    /// Every backend once, in a stable order, for metrics and health checks.
    all: Vec<Arc<Backend>>,
}

pub const DEFAULT_GROUP: &str = "default";

pub struct Pool {
    groups: ArcSwap<Groups>,
    strategy: LbStrategy,
    cooldown_ms: u64,
    started: Instant,
    /// Answer 404 for a model that matches no route instead of using the default group.
    pub strict: bool,
}

impl Pool {
    pub fn new(
        urls: Vec<String>,
        routes: Vec<RouteDef>,
        strategy: LbStrategy,
        cooldown: Duration,
        started: Instant,
        strict: bool,
    ) -> Self {
        let groups = build(None, urls, routes);
        Self {
            groups: ArcSwap::from_pointee(groups),
            strategy,
            cooldown_ms: cooldown.as_millis() as u64,
            started,
            strict,
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Every backend once, across the default group and the model routes.
    pub fn all(&self) -> Vec<Arc<Backend>> {
        self.groups.load().all.clone()
    }

    /// The default group followed by the model routes.
    pub fn groups(&self) -> Vec<Arc<Group>> {
        let g = self.groups.load();
        std::iter::once(g.default.clone())
            .chain(g.routes.iter().cloned())
            .collect()
    }

    pub fn is_up(&self, b: &Backend) -> bool {
        b.down_until.load(Relaxed) <= self.now_ms()
    }

    pub fn any_up(&self) -> bool {
        self.groups.load().all.iter().any(|b| self.is_up(b))
    }

    /// Pauses a backend for the cooldown (or longer, for active health checks).
    pub fn mark_down(&self, b: &Backend, extra: Duration) {
        let until = self.now_ms() + self.cooldown_ms + extra.as_millis() as u64;
        b.down_until.fetch_max(until, Relaxed);
    }

    pub fn mark_up(&self, b: &Backend) {
        b.down_until.store(0, Relaxed);
    }

    /// Group that serves `model`: an exact route first, then the longest matching prefix,
    /// then the default group. `None` when the model matches nothing and `strict` is set.
    pub fn select(&self, model: Option<&str>) -> Option<Arc<Group>> {
        let g = self.groups.load();
        let Some(model) = model else {
            return Some(g.default.clone());
        };
        let exact = g
            .routes
            .iter()
            .find(|r| matches!(&r.pattern, Some(Pattern::Exact(p)) if p == model));
        let prefix = || {
            g.routes
                .iter()
                .filter_map(|r| match &r.pattern {
                    Some(Pattern::Prefix(p)) if model.starts_with(p.as_str()) => Some((p.len(), r)),
                    _ => None,
                })
                .max_by_key(|(len, _)| *len)
                .map(|(_, r)| r)
        };
        match exact.or_else(prefix) {
            Some(r) => Some(r.clone()),
            None if self.strict => None,
            None => Some(g.default.clone()),
        }
    }

    /// Order in which the default group's backends are tried.
    #[cfg(test)]
    pub fn order(&self) -> Vec<Arc<Backend>> {
        self.order_in(&self.groups.load().default)
    }

    /// Order in which a group's backends are tried for one request: available backends first,
    /// then paused ones as a last resort, so a request is never refused while any backend
    /// could still answer.
    pub fn order_in(&self, group: &Group) -> Vec<Arc<Backend>> {
        let list = &group.backends;
        let n = list.len();
        if n == 0 {
            return Vec::new();
        }
        let start = group.rr.fetch_add(1, Relaxed);
        let now = self.now_ms();
        let mut v: Vec<Arc<Backend>> = (0..n).map(|i| list[(start + i) % n].clone()).collect();
        match self.strategy {
            // Stable sorts keep the round-robin rotation as the tie-breaker.
            LbStrategy::RoundRobin => v.sort_by_key(|b| b.down_until.load(Relaxed) > now),
            LbStrategy::LeastConn => {
                v.sort_by_key(|b| (b.down_until.load(Relaxed) > now, b.active.load(Relaxed)))
            }
        }
        v
    }

    /// Replaces the default backend list. Backends whose URL is unchanged keep their state.
    pub fn reload(&self, urls: Vec<String>) -> bool {
        let old = self.groups.load_full();
        if old.default.backends.iter().map(|b| &b.url).eq(urls.iter()) {
            return false;
        }
        let routes = defs_of(&old);
        self.groups.store(Arc::new(build(Some(&old), urls, routes)));
        info!(
            "backend list reloaded: {}",
            self.groups
                .load()
                .default
                .backends
                .iter()
                .map(|b| b.url.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        true
    }

    /// Replaces the model routes. Backends and route counters that still exist are kept.
    pub fn reload_routes(&self, routes: Vec<RouteDef>) -> bool {
        let old = self.groups.load_full();
        if defs_of(&old) == routes {
            return false;
        }
        let urls = old.default.backends.iter().map(|b| b.url.clone()).collect();
        let n = routes.len();
        self.groups.store(Arc::new(build(Some(&old), urls, routes)));
        info!("model routes reloaded: {n} route(s)");
        true
    }
}

fn defs_of(g: &Groups) -> Vec<RouteDef> {
    g.routes
        .iter()
        .filter_map(|r| {
            Some(RouteDef {
                name: r.name.to_string(),
                pattern: r.pattern.clone()?,
                urls: r.backends.iter().map(|b| b.url.clone()).collect(),
            })
        })
        .collect()
}

/// Builds the groups, reusing backends (by URL) and group counters (by name) from `old`.
fn build(old: Option<&Groups>, urls: Vec<String>, routes: Vec<RouteDef>) -> Groups {
    let mut known: HashMap<String, Arc<Backend>> = old
        .map(|g| g.all.iter().map(|b| (b.url.clone(), b.clone())).collect())
        .unwrap_or_default();
    let old_stats: HashMap<Arc<str>, Arc<GroupStats>> = old
        .map(|g| {
            std::iter::once(&g.default)
                .chain(g.routes.iter())
                .map(|r| (r.name.clone(), r.stats.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut all: Vec<Arc<Backend>> = Vec::new();
    let mut backend = |u: String| -> Arc<Backend> {
        let b = known
            .entry(u.clone())
            .or_insert_with(|| Arc::new(Backend::new(u)))
            .clone();
        if !all.iter().any(|x| Arc::ptr_eq(x, &b)) {
            all.push(b.clone());
        }
        b
    };
    let mut group = |name: &str, pattern: Option<Pattern>, urls: Vec<String>| -> Arc<Group> {
        let name: Arc<str> = name.into();
        Arc::new(Group {
            stats: old_stats.get(&name).cloned().unwrap_or_default(),
            name,
            pattern,
            backends: urls.into_iter().map(&mut backend).collect(),
            rr: AtomicUsize::new(0),
        })
    };
    let default = group(DEFAULT_GROUP, None, urls);
    let routes = routes
        .into_iter()
        .map(|r| group(&r.name, Some(r.pattern), r.urls))
        .collect();
    Groups {
        default,
        routes,
        all,
    }
}

/// Parses `MODEL_ROUTES` or the routes file: one route per line (or separated by `;`),
/// `pattern url[,url...]`. A pattern is a model name, or a prefix ending with `*`.
pub fn parse_routes(text: &str) -> Result<Vec<RouteDef>, Vec<String>> {
    let mut routes: Vec<RouteDef> = Vec::new();
    let mut errors = Vec::new();
    for (n, line) in text.split(['\n', ';']).enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pat = parts.next().unwrap_or_default();
        let rest: Vec<&str> = parts
            .flat_map(|p| p.split(','))
            .filter(|p| !p.is_empty())
            .collect();
        let pattern = match Pattern::parse(pat) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("route {}: {e}", n + 1));
                continue;
            }
        };
        if pat == DEFAULT_GROUP {
            errors.push(format!(
                "route {}: \"default\" is reserved for UPSTREAM_URLS",
                n + 1
            ));
            continue;
        }
        if rest.is_empty() {
            errors.push(format!("route {} ({pat}): no backend URL", n + 1));
            continue;
        }
        let mut urls = Vec::new();
        for u in rest {
            match crate::config::validate_upstream(u) {
                Ok(u) => urls.push(u),
                Err(e) => errors.push(format!("route {} ({pat}): {e}", n + 1)),
            }
        }
        if routes.iter().any(|r| r.pattern == pattern) {
            errors.push(format!("route {} ({pat}): pattern listed twice", n + 1));
            continue;
        }
        routes.push(RouteDef {
            name: pat.to_string(),
            pattern,
            urls,
        });
    }
    if errors.is_empty() {
        Ok(routes)
    } else {
        Err(errors)
    }
}

/// Probes every backend at a fixed interval. A failed probe pauses the backend until the
/// next successful one; a successful probe makes it available again immediately.
pub fn spawn_health_checks(
    pool: Arc<Pool>,
    client: reqwest::Client,
    interval: Duration,
    path: String,
    timeout: Duration,
    failures: Arc<crate::metrics::Metrics>,
) {
    tokio::spawn(async move {
        let mut t = tokio::time::interval(interval);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            t.tick().await;
            let list = pool.all();
            let probes = list.iter().map(|b| {
                let url = format!("{}{}", b.base, path);
                let req = client.get(url).timeout(timeout).send();
                async move { (b.clone(), req.await) }
            });
            for (b, res) in futures_util::future::join_all(probes).await {
                let ok = matches!(&res, Ok(r) if !r.status().is_server_error());
                if ok {
                    if !pool.is_up(&b) {
                        info!("health check: backend {} is back", b.url);
                    }
                    pool.mark_up(&b);
                } else {
                    failures.health_check_failures.inc();
                    if pool.is_up(&b) {
                        match res {
                            Ok(r) => {
                                warn!("health check: backend {} answered {}", b.url, r.status())
                            }
                            Err(e) => warn!("health check: backend {} unreachable: {e}", b.url),
                        }
                    }
                    pool.mark_down(&b, interval);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(s: LbStrategy) -> Pool {
        Pool::new(
            vec!["http://a".into(), "http://b".into(), "http://c".into()],
            Vec::new(),
            s,
            Duration::from_secs(10),
            Instant::now(),
            false,
        )
    }

    fn routed(strict: bool) -> Pool {
        let routes = parse_routes(
            "llama3:70b http://big1,http://big2\nllama3* http://small\n# comment\nemb* http://a ; mistral* http://m",
        )
        .unwrap();
        Pool::new(
            vec!["http://a".into()],
            routes,
            LbStrategy::RoundRobin,
            Duration::from_secs(10),
            Instant::now(),
            strict,
        )
    }

    #[test]
    fn routes_pick_exact_then_longest_prefix_then_default() {
        let p = routed(false);
        assert_eq!(&*p.select(Some("llama3:70b")).unwrap().name, "llama3:70b");
        assert_eq!(&*p.select(Some("llama3:8b")).unwrap().name, "llama3*");
        assert_eq!(&*p.select(Some("mistral-7b")).unwrap().name, "mistral*");
        assert_eq!(&*p.select(Some("gpt-4o")).unwrap().name, DEFAULT_GROUP);
        assert_eq!(&*p.select(None).unwrap().name, DEFAULT_GROUP);
        assert!(routed(true).select(Some("gpt-4o")).is_none());
        assert_eq!(&*routed(true).select(None).unwrap().name, DEFAULT_GROUP);
    }

    #[test]
    fn a_url_in_two_groups_is_one_backend() {
        let p = routed(false);
        assert_eq!(p.all().len(), 5, "a, big1, big2, small, m");
        let emb = p.select(Some("emb-small")).unwrap();
        let def = p.select(None).unwrap();
        assert!(Arc::ptr_eq(&emb.backends[0], &def.backends[0]));
    }

    #[test]
    fn route_errors_are_collected() {
        let errs = parse_routes(
            "a*b http://x\nnobackend\nok ftp://y\ndefault http://z\nx http://a\nx http://b",
        )
        .unwrap_err();
        assert_eq!(errs.len(), 5, "{errs:?}");
    }

    #[test]
    fn reload_routes_keeps_counters() {
        let p = routed(false);
        p.select(Some("llama3:8b")).unwrap().stats.requests.inc();
        let mut defs = parse_routes("llama3* http://small\nnew* http://n").unwrap();
        assert!(p.reload_routes(defs.clone()));
        assert_eq!(p.select(Some("llama3:8b")).unwrap().stats.requests.get(), 1);
        assert!(!p.reload_routes(std::mem::take(&mut defs)));
    }

    #[test]
    fn round_robin_rotates_and_skips_paused() {
        let p = pool(LbStrategy::RoundRobin);
        let firsts: Vec<_> = (0..3).map(|_| p.order()[0].url.clone()).collect();
        assert_eq!(firsts, ["http://a", "http://b", "http://c"]);
        let b = p.all()[1].clone();
        p.mark_down(&b, Duration::ZERO);
        let o = p.order();
        assert_eq!(
            o.last().unwrap().url,
            "http://b",
            "paused backend is tried last"
        );
        assert_eq!(o.len(), 3);
        p.mark_up(&b);
        assert!(p.is_up(&b));
    }

    #[test]
    fn least_conn_prefers_idle_backends() {
        let p = pool(LbStrategy::LeastConn);
        let all = p.all();
        all[0].active.store(5, Relaxed);
        all[1].active.store(1, Relaxed);
        all[2].active.store(3, Relaxed);
        assert_eq!(p.order()[0].url, "http://b");
    }

    #[test]
    fn reload_keeps_state_of_unchanged_backends() {
        let p = pool(LbStrategy::RoundRobin);
        p.all()[0].requests.inc();
        assert!(p.reload(vec!["http://a".into(), "http://d".into()]));
        let all = p.all();
        assert_eq!(all[0].requests.get(), 1);
        assert_eq!(all[1].url, "http://d");
        assert!(!p.reload(vec!["http://a".into(), "http://d".into()]));
    }
}

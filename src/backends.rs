//! The pool of AI backends: selection, passive failure tracking, active health checks
//! and live reload of the backend list.

use std::{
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
};

pub struct Backend {
    pub url: String,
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
}

impl Backend {
    pub fn new(url: String) -> Self {
        Self {
            url,
            down_until: AtomicU64::new(0),
            active: AtomicI64::new(0),
            requests: Counter::default(),
            errors: Counter::default(),
            ttfb: Histogram::default(),
            duration: Histogram::default(),
        }
    }
}

pub struct Pool {
    list: ArcSwap<Vec<Arc<Backend>>>,
    rr: AtomicUsize,
    strategy: LbStrategy,
    cooldown_ms: u64,
    started: Instant,
}

impl Pool {
    pub fn new(
        urls: Vec<String>,
        strategy: LbStrategy,
        cooldown: Duration,
        started: Instant,
    ) -> Self {
        Self {
            list: ArcSwap::from_pointee(
                urls.into_iter()
                    .map(|u| Arc::new(Backend::new(u)))
                    .collect(),
            ),
            rr: AtomicUsize::new(0),
            strategy,
            cooldown_ms: cooldown.as_millis() as u64,
            started,
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn all(&self) -> Arc<Vec<Arc<Backend>>> {
        self.list.load_full()
    }

    pub fn is_up(&self, b: &Backend) -> bool {
        b.down_until.load(Relaxed) <= self.now_ms()
    }

    pub fn any_up(&self) -> bool {
        self.list.load().iter().any(|b| self.is_up(b))
    }

    /// Pauses a backend for the cooldown (or longer, for active health checks).
    pub fn mark_down(&self, b: &Backend, extra: Duration) {
        let until = self.now_ms() + self.cooldown_ms + extra.as_millis() as u64;
        b.down_until.fetch_max(until, Relaxed);
    }

    pub fn mark_up(&self, b: &Backend) {
        b.down_until.store(0, Relaxed);
    }

    /// Order in which backends are tried for one request: available backends first,
    /// then paused ones as a last resort, so a request is never refused while any
    /// backend could still answer.
    pub fn order(&self) -> Vec<Arc<Backend>> {
        let list = self.list.load();
        let n = list.len();
        if n == 0 {
            return Vec::new();
        }
        let start = self.rr.fetch_add(1, Relaxed);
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

    /// Replaces the backend list. Backends whose URL is unchanged keep their state and counters.
    pub fn reload(&self, urls: Vec<String>) -> bool {
        let old = self.list.load_full();
        if old.iter().map(|b| &b.url).eq(urls.iter()) {
            return false;
        }
        let new: Vec<Arc<Backend>> = urls
            .into_iter()
            .map(|u| {
                old.iter()
                    .find(|b| b.url == u)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(Backend::new(u)))
            })
            .collect();
        info!(
            "backend list reloaded: {}",
            new.iter()
                .map(|b| b.url.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        self.list.store(Arc::new(new));
        true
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
                let url = format!("{}{}", b.url, path);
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
            s,
            Duration::from_secs(10),
            Instant::now(),
        )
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

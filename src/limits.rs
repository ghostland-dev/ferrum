//! Rate limiting per client IP and quotas per API key.
//!
//! Without Redis, each instance enforces its own limits with in-memory token buckets.
//! With `REDIS_URL`, limits are shared by every instance through fixed windows in Redis
//! (one second for IPs, one minute for keys). If Redis is unreachable, Ferrum either
//! falls back to the local limiters (`REDIS_FAIL_OPEN=true`, the default) or rejects
//! requests with 503 (`REDIS_FAIL_OPEN=false`).
//!
//! The same Redis also holds token usage: a total per key since counting started, and the
//! usage of the current budget window, so budgets hold for the whole cluster.

use std::{
    net::IpAddr,
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use arc_swap::ArcSwapOption;
use governor::{clock::DefaultClock, state::keyed::DefaultKeyedStateStore, Quota, RateLimiter};
use redis::aio::ConnectionManager;
use tracing::{info, warn};

use crate::{
    budget::{self, Window},
    keys::KeyEntry,
    metrics::Metrics,
};

type IpLimiter = RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock>;

/// Where a key stands against its token budget.
#[derive(Clone, Copy, Debug)]
pub struct BudgetState {
    pub limit: u64,
    pub used: u64,
    pub window: Window,
}

impl BudgetState {
    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }
    pub fn exceeded(&self) -> bool {
        self.used >= self.limit
    }
}

/// Token totals of a key: prompt, completion, and usage in the current budget window.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyUsage {
    pub prompt: u64,
    pub completion: u64,
    pub window_used: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    /// The shared store is down and the configuration says to fail closed.
    Unavailable,
}

pub struct Limits {
    ip: IpLimiter,
    rps: u32,
    redis: ArcSwapOption<ConnectionManager>,
    redis_configured: bool,
    prefix: String,
    fail_open: bool,
    metrics: Arc<Metrics>,
}

const REDIS_TIMEOUT: Duration = Duration::from_millis(250);

fn window(secs: u64) -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / secs)
        .unwrap_or(0)
}

impl Limits {
    pub fn new(
        rps: u32,
        prefix: String,
        fail_open: bool,
        redis_configured: bool,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            ip: RateLimiter::keyed(Quota::per_second(NonZeroU32::new(rps.max(1)).unwrap())),
            rps: rps.max(1),
            redis: ArcSwapOption::empty(),
            redis_configured,
            prefix,
            fail_open,
            metrics,
        }
    }

    /// Connects to Redis in the background and keeps retrying until it succeeds.
    pub fn connect_redis(self: &Arc<Self>, url: String) {
        let me = self.clone();
        tokio::spawn(async move {
            let client = match redis::Client::open(url) {
                Ok(c) => c,
                Err(e) => {
                    warn!("invalid REDIS_URL: {e}");
                    return;
                }
            };
            let mut delay = Duration::from_millis(500);
            loop {
                match tokio::time::timeout(Duration::from_secs(5), client.get_connection_manager())
                    .await
                {
                    Ok(Ok(c)) => {
                        info!("connected to Redis, rate limits are shared across instances");
                        me.redis.store(Some(Arc::new(c)));
                        return;
                    }
                    Ok(Err(e)) => warn!(
                        "Redis unavailable ({e}), retrying in {}s",
                        delay.as_secs_f32()
                    ),
                    Err(_) => warn!(
                        "Redis connection timed out, retrying in {}s",
                        delay.as_secs_f32()
                    ),
                }
                me.metrics.redis_errors.inc();
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        });
    }

    pub fn shared(&self) -> bool {
        self.redis.load().is_some()
    }

    /// Increments a fixed-window counter in Redis and returns the new value.
    async fn incr(&self, key: String, ttl: u64) -> Option<u64> {
        let conn = self.redis.load_full()?;
        let mut conn = (*conn).clone();
        let mut pipe = redis::pipe();
        pipe.atomic()
            .incr(&key, 1u64)
            .expire(&key, ttl as i64)
            .ignore();
        let fut = pipe.query_async::<(u64,)>(&mut conn);
        match tokio::time::timeout(REDIS_TIMEOUT, fut).await {
            Ok(Ok((n,))) => Some(n),
            Ok(Err(e)) => {
                self.metrics.redis_errors.inc();
                warn!("Redis error, using fallback: {e}");
                None
            }
            Err(_) => {
                self.metrics.redis_errors.inc();
                warn!("Redis timed out, using fallback");
                None
            }
        }
    }

    fn fallback(&self, local: bool) -> Decision {
        if self.redis_configured && !self.fail_open {
            Decision::Unavailable
        } else if local {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }

    pub async fn check_ip(&self, ip: IpAddr) -> Decision {
        if self.redis_configured {
            let k = format!("{}ip:{ip}:{}", self.prefix, window(1));
            if let Some(n) = self.incr(k, 2).await {
                return if n <= self.rps as u64 {
                    Decision::Allow
                } else {
                    Decision::Deny
                };
            }
        }
        self.fallback(self.ip.check_key(&ip).is_ok())
    }

    pub async fn check_key(&self, key: &KeyEntry) -> Decision {
        let Some(local) = &key.limiter else {
            return Decision::Allow;
        };
        if self.redis_configured {
            let k = format!("{}key:{}:{}", self.prefix, key.name, window(60));
            if let Some(n) = self.incr(k, 120).await {
                return if n <= key.rpm as u64 {
                    Decision::Allow
                } else {
                    Decision::Deny
                };
            }
        }
        self.fallback(local.check().is_ok())
    }

    /// The shared connection, for other features that keep state in Redis.
    pub fn redis(&self) -> Option<ConnectionManager> {
        self.redis.load_full().map(|c| (*c).clone())
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    fn report(&self, what: &str, e: Option<redis::RedisError>) {
        self.metrics.redis_errors.inc();
        match e {
            Some(e) => warn!("Redis error ({what}): {e}"),
            None => warn!("Redis timed out ({what})"),
        }
    }

    fn window_key(&self, key: &str, w: &Window) -> String {
        format!("{}tokens:{key}:{}", self.prefix, w.redis_suffix())
    }

    fn usage_key(&self, key: &str) -> String {
        format!("{}usage:{key}", self.prefix)
    }

    /// The key's token budget and how much of it is used. `Err` when Redis is down and
    /// the configuration says to fail closed.
    pub async fn budget(&self, key: &KeyEntry) -> Result<Option<BudgetState>, ()> {
        let Some(b) = key.budget else {
            return Ok(None);
        };
        let window = b.period.window(budget::now());
        let state = |used| BudgetState {
            limit: b.tokens,
            used,
            window,
        };
        if self.redis_configured {
            if let Some(mut conn) = self.redis() {
                let k = self.window_key(&key.name, &window);
                let mut cmd = redis::cmd("GET");
                cmd.arg(&k);
                let get = cmd.query_async::<Option<u64>>(&mut conn);
                match tokio::time::timeout(REDIS_TIMEOUT, get).await {
                    Ok(Ok(n)) => return Ok(Some(state(n.unwrap_or(0)))),
                    Ok(Err(e)) => self.report("token budget", Some(e)),
                    Err(_) => self.report("token budget", None),
                }
            }
            if !self.fail_open {
                return Err(());
            }
        }
        Ok(Some(state(key.stats.budget_used.get(&window))))
    }

    /// Adds the tokens of a finished response to the key's budget window, locally and in
    /// Redis, and to its cluster-wide totals. Never waits for Redis.
    pub fn record_tokens(self: &Arc<Self>, key: &KeyEntry, prompt: u64, completion: u64) {
        let total = prompt + completion;
        if total == 0 {
            return;
        }
        let now = budget::now();
        let window = key.budget.map(|b| b.period.window(now));
        if let Some(w) = &window {
            key.stats.budget_used.add(w, total);
        }
        if !self.redis_configured {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let me = self.clone();
        let name = key.name.clone();
        rt.spawn(async move {
            let Some(mut conn) = me.redis() else {
                return;
            };
            let usage = me.usage_key(&name);
            let mut pipe = redis::pipe();
            pipe.hincr(&usage, "prompt", prompt)
                .ignore()
                .hincr(&usage, "completion", completion)
                .ignore();
            if let Some(w) = window {
                let k = me.window_key(&name, &w);
                // Keep the window a day past its end so late readers still see it.
                pipe.incr(&k, total)
                    .ignore()
                    .expire(&k, (w.end.saturating_sub(now) + 86_400) as i64)
                    .ignore();
            }
            match tokio::time::timeout(Duration::from_secs(2), pipe.query_async::<()>(&mut conn))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => me.report("token usage", Some(e)),
                Err(_) => me.report("token usage", None),
            }
        });
    }

    /// Cluster-wide token totals of these keys, from Redis. `None` when Redis isn't used or
    /// can't be reached.
    pub async fn cluster_usage(&self, keys: &[KeyEntry]) -> Option<Vec<KeyUsage>> {
        if !self.redis_configured || keys.is_empty() {
            return None;
        }
        let mut conn = self.redis()?;
        let now = budget::now();
        let mut pipe = redis::pipe();
        for k in keys {
            pipe.cmd("HMGET")
                .arg(self.usage_key(&k.name))
                .arg("prompt")
                .arg("completion");
            match k.budget {
                Some(b) => pipe
                    .cmd("GET")
                    .arg(self.window_key(&k.name, &b.period.window(now))),
                None => pipe.cmd("EXISTS").arg(format!("{}none", self.prefix)),
            };
        }
        let fut = pipe.query_async::<Vec<redis::Value>>(&mut conn);
        let values = match tokio::time::timeout(Duration::from_secs(1), fut).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                self.report("token usage", Some(e));
                return None;
            }
            Err(_) => {
                self.report("token usage", None);
                return None;
            }
        };
        let num =
            |v: &redis::Value| -> Option<u64> { redis::from_redis_value_ref(v).ok().flatten() };
        let mut out = Vec::with_capacity(keys.len());
        for (k, pair) in keys.iter().zip(values.chunks(2)) {
            let (prompt, completion) = match &pair[0] {
                redis::Value::Array(a) if a.len() == 2 => (num(&a[0]), num(&a[1])),
                _ => (None, None),
            };
            out.push(KeyUsage {
                prompt: prompt.unwrap_or(0),
                completion: completion.unwrap_or(0),
                window_used: k.budget.map(|_| num(&pair[1]).unwrap_or(0)),
            });
        }
        Some(out)
    }

    /// Drops expired entries from the local IP table.
    pub fn purge(&self) {
        self.ip.retain_recent();
        self.ip.shrink_to_fit();
    }
}

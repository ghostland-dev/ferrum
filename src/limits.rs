//! Rate limiting per client IP and quotas per API key.
//!
//! Without Redis, each instance enforces its own limits with in-memory token buckets.
//! With `REDIS_URL`, limits are shared by every instance through fixed windows in Redis
//! (one second for IPs, one minute for keys). If Redis is unreachable, Ferrum either
//! falls back to the local limiters (`REDIS_FAIL_OPEN=true`, the default) or rejects
//! requests with 503 (`REDIS_FAIL_OPEN=false`).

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

use crate::{keys::KeyEntry, metrics::Metrics};

type IpLimiter = RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock>;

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

    /// Drops expired entries from the local IP table.
    pub fn purge(&self) {
        self.ip.retain_recent();
        self.ip.shrink_to_fit();
    }
}

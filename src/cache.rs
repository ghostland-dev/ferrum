//! Optional in-memory cache for identical, non-streamed AI requests.
//!
//! The cache key is SHA-256(key name, method, path and query, body), so two API keys never
//! share entries. Only `200` answers that are not server-sent events and fit in
//! `CACHE_MAX_BODY_BYTES` are stored. Eviction is first-in, first-out once
//! `CACHE_MAX_ENTRIES` is reached, and entries expire after `CACHE_TTL_SECS`.

use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

use bytes::Bytes;
use sha2::{Digest, Sha256};

pub type CacheKey = [u8; 32];

#[derive(Clone)]
pub struct Entry {
    pub content_type: Option<String>,
    pub body: Bytes,
    expires: Instant,
}

pub struct Cache {
    ttl: Duration,
    max_entries: usize,
    pub max_body: usize,
    inner: Mutex<(HashMap<CacheKey, Entry>, VecDeque<CacheKey>)>,
}

impl Cache {
    pub fn new(ttl: Duration, max_entries: usize, max_body: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            max_body,
            inner: Mutex::new((HashMap::new(), VecDeque::new())),
        }
    }

    pub fn key(scope: &str, method: &str, path: &str, body: &[u8]) -> CacheKey {
        let mut h = Sha256::new();
        for part in [scope.as_bytes(), method.as_bytes(), path.as_bytes()] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part);
        }
        h.update(body);
        h.finalize().into()
    }

    pub fn get(&self, k: &CacheKey) -> Option<Entry> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match g.0.get(k) {
            Some(e) if e.expires > Instant::now() => Some(e.clone()),
            Some(_) => {
                g.0.remove(k);
                None
            }
            None => None,
        }
    }

    pub fn put(&self, k: CacheKey, content_type: Option<String>, body: Bytes) {
        if body.len() > self.max_body {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *g;
        if map
            .insert(
                k,
                Entry {
                    content_type,
                    body,
                    expires: Instant::now() + self.ttl,
                },
            )
            .is_none()
        {
            order.push_back(k);
        }
        while map.len() > self.max_entries {
            match order.pop_front() {
                Some(old) => {
                    map.remove(&old);
                }
                None => break,
            }
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_keys_and_eviction() {
        let c = Cache::new(Duration::from_secs(60), 2, 10);
        let a = Cache::key("alice", "POST", "/v1/x", b"{}");
        let b = Cache::key("bob", "POST", "/v1/x", b"{}");
        assert_ne!(a, b, "keys are scoped per API key");
        c.put(a, None, Bytes::from_static(b"one"));
        c.put(b, None, Bytes::from_static(b"two"));
        c.put(
            Cache::key("x", "", "", b""),
            None,
            Bytes::from_static(b"three"),
        );
        assert!(c.get(&a).is_none(), "oldest entry evicted");
        assert_eq!(c.get(&b).unwrap().body, "two");
        c.put(a, None, Bytes::from_static(b"this body is too large"));
        assert!(c.get(&a).is_none());
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn entries_expire() {
        let c = Cache::new(Duration::from_millis(1), 10, 100);
        let k = Cache::key("a", "GET", "/", b"");
        c.put(k, None, Bytes::from_static(b"x"));
        std::thread::sleep(Duration::from_millis(5));
        assert!(c.get(&k).is_none());
    }
}

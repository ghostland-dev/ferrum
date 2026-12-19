//! The `/v1/*` reverse proxy: backend selection, failover before the first byte,
//! unbuffered streaming, per-backend metrics and the optional response cache.

use std::{
    pin::Pin,
    sync::{atomic::Ordering::Relaxed, Arc},
    task::{Context, Poll},
    time::Instant,
};

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::{stream::BoxStream, Stream, StreamExt};
use tracing::{error, warn};

use crate::{
    app::{AppState, Caller, LogBackend, LogCache, RequestId},
    backends::Backend,
    cache::{Cache, CacheKey},
};

/// Wraps a backend's body stream: keeps per-backend and global gauges accurate until the
/// stream ends (or the client disconnects) and feeds the cache when the response is cacheable.
struct Tracked {
    inner: BoxStream<'static, reqwest::Result<Bytes>>,
    state: AppState,
    backend: Arc<Backend>,
    start: Instant,
    tee: Option<(CacheKey, Option<String>, Vec<u8>)>,
    done: bool,
    failed: bool,
}

impl Stream for Tracked {
    type Item = reqwest::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let max = this.state.cache.as_ref().map(|c| c.max_body).unwrap_or(0);
                if let Some((_, _, buf)) = &mut this.tee {
                    if buf.len() + chunk.len() > max {
                        this.tee = None;
                    } else {
                        buf.extend_from_slice(&chunk);
                    }
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.failed = true;
                this.tee = None;
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.backend.active.fetch_sub(1, Relaxed);
        self.state.metrics.active_streams.fetch_sub(1, Relaxed);
        self.backend.duration.observe(self.start.elapsed());
        if self.failed {
            self.backend.errors.inc();
        }
        if self.done {
            if let (Some((k, ct, buf)), Some(cache)) = (self.tee.take(), &self.state.cache) {
                cache.put(k, ct, Bytes::from(buf));
            }
        }
    }
}

fn cached_response(e: crate::cache::Entry) -> Response {
    let mut r = Response::builder().status(StatusCode::OK);
    if let Some(ct) = &e.content_type {
        r = r.header(header::CONTENT_TYPE, ct.as_str());
    }
    let mut res = r
        .header("x-ferrum-cache", "hit")
        .body(Body::from(e.body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    res.extensions_mut().insert(LogCache("hit"));
    res
}

/// Reverse proxy. The request body (a small JSON document) is held in memory so it can be
/// replayed on failover; the **response is never buffered** (SSE / live tokens).
pub async fn proxy(State(s): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, s.cfg.max_body).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response(),
    };
    let path_q = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let request_id = parts.extensions.get::<RequestId>().map(|r| r.0.clone());
    let scope = parts
        .extensions
        .get::<Caller>()
        .map(|c| c.0.name.clone())
        .unwrap_or_else(|| Arc::from("anonymous"));

    let cache_key = match &s.cache {
        Some(_) if parts.method == Method::POST || parts.method == Method::GET => {
            Some(Cache::key(&scope, parts.method.as_str(), path_q, &bytes))
        }
        _ => None,
    };
    if let (Some(k), Some(cache)) = (&cache_key, &s.cache) {
        if let Some(hit) = cache.get(k) {
            s.metrics.cache_hits.inc();
            return cached_response(hit);
        }
        s.metrics.cache_misses.inc();
    }

    s.metrics.proxied.inc();
    let order = s.pool.order();
    let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::POST);

    for (pos, b) in order.iter().enumerate() {
        let last = pos + 1 == order.len();
        b.requests.inc();
        b.active.fetch_add(1, Relaxed);
        let t0 = Instant::now();

        let mut rb = s
            .client
            .request(method.clone(), format!("{}{}", b.url, path_q));
        // Header allow-list: the client's Authorization is never forwarded.
        for name in [header::CONTENT_TYPE, header::ACCEPT] {
            if let Some(v) = parts.headers.get(&name) {
                rb = rb.header(name.as_str(), v.as_bytes());
            }
        }
        if let Some(id) = &request_id {
            rb = rb.header("x-request-id", &**id);
        }
        if parts.method != Method::GET && parts.method != Method::HEAD {
            rb = rb.body(bytes.clone());
        }
        if let Some(k) = &s.cfg.upstream_api_key {
            rb = rb.bearer_auth(k);
        }

        match rb.send().await {
            Ok(resp) => {
                b.ttfb.observe(t0.elapsed());
                let code = resp.status().as_u16();
                if matches!(code, 502..=504) && !last {
                    warn!(
                        "backend {} returned {code}, failing over to the next one",
                        b.url
                    );
                    b.errors.inc();
                    b.active.fetch_sub(1, Relaxed);
                    s.pool.mark_down(b, std::time::Duration::ZERO);
                    s.metrics.failovers.inc();
                    continue;
                }
                if code >= 500 {
                    b.errors.inc();
                }
                let content_type = resp
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                let sse = content_type
                    .as_deref()
                    .is_some_and(|c| c.starts_with("text/event-stream"));
                let max = s.cache.as_ref().map(|c| c.max_body as u64).unwrap_or(0);
                let tee = cache_key
                    .filter(|_| code == 200 && !sse && resp.content_length().unwrap_or(0) <= max)
                    .map(|k| (k, content_type.clone(), Vec::new()));

                let mut out = Response::builder().status(code);
                for name in [header::CONTENT_TYPE, header::CACHE_CONTROL] {
                    if let Some(v) = resp.headers().get(name.as_str()) {
                        out = out.header(name, v.as_bytes());
                    }
                }
                // Stop nginx and friends from buffering tokens.
                out = out.header("x-accel-buffering", "no");
                if cache_key.is_some() {
                    out = out.header("x-ferrum-cache", HeaderValue::from_static("miss"));
                }

                s.metrics.active_streams.fetch_add(1, Relaxed);
                let stream = Tracked {
                    inner: resp.bytes_stream().boxed(),
                    state: s.clone(),
                    backend: b.clone(),
                    start: t0,
                    tee,
                    done: false,
                    failed: false,
                };
                let mut res = out
                    .body(Body::from_stream(stream))
                    .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
                res.extensions_mut().insert(LogBackend(b.url.clone()));
                if cache_key.is_some() {
                    res.extensions_mut().insert(LogCache("miss"));
                }
                return res;
            }
            Err(e) => {
                error!("backend {} unreachable: {e}", b.url);
                b.errors.inc();
                b.active.fetch_sub(1, Relaxed);
                s.pool.mark_down(b, std::time::Duration::ZERO);
                s.metrics.upstream_errors.inc();
                if !last {
                    s.metrics.failovers.inc();
                }
            }
        }
    }
    (StatusCode::BAD_GATEWAY, "upstream unavailable").into_response()
}

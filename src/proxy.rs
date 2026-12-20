//! The `/v1/*` reverse proxy: backend selection, failover before the first byte,
//! unbuffered streaming, translation for Anthropic and Gemini backends, per-backend metrics,
//! spend and the optional response cache.

use std::{
    io,
    pin::Pin,
    sync::{atomic::Ordering::Relaxed, Arc, Mutex},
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
use serde::Deserialize;
use tracing::{error, field::Empty, info_span, warn, Span};

use crate::{
    app::{AppState, Caller, LogBackend, LogCache, LogModel, RequestId},
    backends::{Backend, GroupStats},
    cache::{Cache, CacheKey},
    keys::KeyEntry,
    telemetry,
    translate::{self, Provider, UsageCell},
    usage::Tail,
};

type BodyStream = BoxStream<'static, io::Result<Bytes>>;

/// Wraps a backend's body stream: keeps per-backend and global gauges accurate until the
/// stream ends (or the client disconnects), feeds the cache when the response is cacheable,
/// and reads the token usage at the end of successful responses.
struct Tracked {
    inner: BodyStream,
    state: AppState,
    backend: Arc<Backend>,
    group: Arc<GroupStats>,
    key: Option<KeyEntry>,
    start: Instant,
    tee: Option<(CacheKey, Option<String>, Vec<u8>)>,
    tail: Option<Tail>,
    /// Usage given by the translator, for translated backends.
    reported: Option<UsageCell>,
    model: Option<Arc<str>>,
    span: Span,
    done: bool,
    failed: bool,
}

impl Stream for Tracked {
    type Item = io::Result<Bytes>;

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
                if let Some(t) = &mut this.tail {
                    t.push(&chunk);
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
            self.span.record("otel.status_code", "ERROR");
            self.span.record("error.type", "stream_interrupted");
        }
        if !self.done {
            return;
        }
        let usage = match &self.reported {
            Some(cell) => cell.lock().ok().and_then(|mut c| c.take()),
            None => self.tail.as_ref().and_then(Tail::usage),
        };
        if let Some(u) = usage {
            self.backend.tokens.add(u.prompt, u.completion);
            self.group.tokens.add(u.prompt, u.completion);
            let prices = self.state.prices.load();
            let cost = prices.cost(self.model.as_deref(), u);
            match cost {
                Some(c) => {
                    self.group.spend.add(c);
                    self.span.record("ferrum.cost", crate::pricing::money(c));
                }
                None if !prices.is_empty() => self.state.metrics.unpriced.inc(),
                None => {}
            }
            if let Some(k) = &self.key {
                k.stats.prompt_tokens.fetch_add(u.prompt, Relaxed);
                k.stats.completion_tokens.fetch_add(u.completion, Relaxed);
                if let Some(c) = cost {
                    k.stats.spend.fetch_add(c, Relaxed);
                }
                self.state
                    .limits
                    .record_usage(k, u.prompt, u.completion, cost);
            }
            self.span.record("gen_ai.usage.input_tokens", u.prompt);
            self.span.record("gen_ai.usage.output_tokens", u.completion);
        }
        if let (Some((k, ct, buf)), Some(cache)) = (self.tee.take(), &self.state.cache) {
            cache.put(k, ct, Bytes::from(buf));
        }
    }
}

#[derive(Deserialize)]
struct ModelField {
    #[serde(default)]
    model: Option<String>,
}

/// The top-level `model` field of a JSON request body, if any.
fn model_of(body: &[u8]) -> Option<String> {
    if body.first().map(|b| b.is_ascii_whitespace() || *b == b'{') != Some(true) {
        return None;
    }
    serde_json::from_slice::<ModelField>(body)
        .ok()
        .and_then(|m| m.model)
        .filter(|m| !m.is_empty() && m.len() <= 256)
}

fn model_not_found(model: &str) -> Response {
    let body = format!(
        r#"{{"error":{{"message":"model {} is not served here","type":"invalid_request_error","code":"model_not_found"}}}}"#,
        crate::metrics::json_escape(&format!("{model:?}"))
    );
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

fn openai_error(code: StatusCode, kind: &str, err_code: &str, msg: &str) -> Response {
    let body = format!(
        r#"{{"error":{{"message":"{}","type":"{kind}","code":"{err_code}"}}}}"#,
        crate::metrics::json_escape(msg)
    );
    (code, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Reads a whole response and hands it to `convert`, for answers that are translated in
/// one piece.
fn buffered(
    mut inner: BoxStream<'static, reqwest::Result<Bytes>>,
    convert: impl FnOnce(&[u8]) -> Vec<u8> + Send + 'static,
) -> BodyStream {
    futures_util::stream::once(async move {
        let mut buf = Vec::new();
        while let Some(chunk) = inner.next().await {
            let chunk = chunk.map_err(io::Error::other)?;
            if buf.len() + chunk.len() > translate::MAX_BUFFERED {
                return Err(io::Error::other("backend answer too large to translate"));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(convert(&buf)))
    })
    .boxed()
}

/// Translates an event stream as it arrives.
fn translated_stream(
    inner: BoxStream<'static, reqwest::Result<Bytes>>,
    t: translate::Stream,
) -> BodyStream {
    futures_util::stream::unfold((inner, Some(t)), |(mut inner, mut t)| async move {
        let tr = t.as_mut()?;
        loop {
            match inner.next().await {
                Some(Ok(chunk)) => {
                    let out = tr.push(&chunk);
                    if !out.is_empty() {
                        return Some((Ok(Bytes::from(out)), (inner, t)));
                    }
                }
                Some(Err(e)) => return Some((Err(io::Error::other(e)), (inner, None))),
                None => {
                    let out = tr.finish();
                    return Some((Ok(Bytes::from(out)), (inner, None)));
                }
            }
        }
    })
    .boxed()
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
    let caller = parts.extensions.get::<Caller>().map(|c| c.0.clone());
    let scope = caller
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| Arc::from("anonymous"));
    let model = (parts.method == Method::POST)
        .then(|| model_of(&bytes))
        .flatten();
    let Some(group) = s.pool.select(model.as_deref()) else {
        let mut r = model_not_found(model.as_deref().unwrap_or_default());
        if let Some(m) = model {
            r.extensions_mut().insert(LogModel(m.into()));
        }
        return r;
    };

    let cache_key = match &s.cache {
        Some(_) if parts.method == Method::POST || parts.method == Method::GET => {
            Some(Cache::key(&scope, parts.method.as_str(), path_q, &bytes))
        }
        _ => None,
    };
    let log_model = |mut r: Response| {
        if let Some(m) = &model {
            r.extensions_mut().insert(LogModel(m.as_str().into()));
        }
        r
    };
    if let (Some(k), Some(cache)) = (&cache_key, &s.cache) {
        if let Some(hit) = cache.get(k) {
            s.metrics.cache_hits.inc();
            return log_model(cached_response(hit));
        }
        s.metrics.cache_misses.inc();
    }

    s.metrics.proxied.inc();
    group.stats.requests.inc();
    let order = s.pool.order_in(&group);
    let tracing_on = s.cfg.otel_endpoint.is_some();
    let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::POST);

    // Translated requests, once per provider. Backends whose provider can't serve this
    // endpoint are left out; an untranslatable request is refused before any backend is used.
    let mut outbound: Vec<(Provider, translate::Outbound)> = Vec::new();
    let mut order = order;
    for p in [Provider::Anthropic, Provider::Gemini] {
        if !order.iter().any(|b| b.provider == p) {
            continue;
        }
        match translate::request(p, path_q, &bytes, s.cfg.translate_max_tokens) {
            Ok(o) => outbound.push((p, o)),
            Err(translate::Error::Unsupported) => order.retain(|b| b.provider != p),
            Err(translate::Error::Invalid(msg)) => {
                return log_model(openai_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "translation_failed",
                    &msg,
                ))
            }
        }
    }
    if order.is_empty() {
        return log_model(openai_error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "unsupported_endpoint",
            &format!(
                "{} is not available on the backends of route {}: Anthropic and Gemini backends only serve /v1/chat/completions",
                parts.uri.path(),
                group.name
            ),
        ));
    }
    let model_arc: Option<Arc<str>> = model.as_deref().map(Arc::from);

    for (pos, b) in order.iter().enumerate() {
        let last = pos + 1 == order.len();
        let translation = outbound
            .iter()
            .find(|(p, _)| *p == b.provider)
            .map(|(_, o)| o);
        b.requests.inc();
        b.active.fetch_add(1, Relaxed);
        let t0 = Instant::now();
        let span = if tracing_on {
            info_span!(
                target: telemetry::TARGET,
                "upstream",
                otel.name = %format!("{} {}", parts.method, group.name),
                otel.kind = "client",
                otel.status_code = Empty,
                error.type = Empty,
                http.request.method = %parts.method,
                http.response.status_code = Empty,
                url.full = %format!("{}{}", b.base, translation.map(|t| t.path.split('?').next().unwrap_or_default()).unwrap_or(parts.uri.path())),
                server.address = %b.url,
                gen_ai.request.model = model.as_deref().unwrap_or_default(),
                gen_ai.usage.input_tokens = Empty,
                gen_ai.usage.output_tokens = Empty,
                ferrum.route = %group.name,
                ferrum.attempt = pos + 1,
                ferrum.provider = b.provider.as_str(),
                ferrum.cost = Empty,
            )
        } else {
            Span::none()
        };

        let mut rb = match translation {
            None => {
                let mut rb = s
                    .client
                    .request(method.clone(), format!("{}{}", b.base, path_q));
                // Header allow-list: the client's Authorization is never forwarded.
                for name in [header::CONTENT_TYPE, header::ACCEPT] {
                    if let Some(v) = parts.headers.get(&name) {
                        rb = rb.header(name.as_str(), v.as_bytes());
                    }
                }
                if parts.method != Method::GET && parts.method != Method::HEAD {
                    rb = rb.body(bytes.clone());
                }
                if let Some(k) = &s.cfg.upstream_api_key {
                    rb = rb.bearer_auth(k);
                }
                rb
            }
            Some(t) => {
                let rb = s
                    .client
                    .post(format!("{}{}", b.base, t.path))
                    .header(header::CONTENT_TYPE.as_str(), "application/json")
                    .header(
                        header::ACCEPT.as_str(),
                        if t.stream {
                            "text/event-stream"
                        } else {
                            "application/json"
                        },
                    )
                    .body(t.body.clone());
                match b.provider {
                    Provider::Anthropic => {
                        let rb = rb.header("anthropic-version", translate::ANTHROPIC_VERSION);
                        match s
                            .cfg
                            .anthropic_api_key
                            .as_ref()
                            .or(s.cfg.upstream_api_key.as_ref())
                        {
                            Some(k) => rb.header("x-api-key", k),
                            None => rb,
                        }
                    }
                    _ => match s
                        .cfg
                        .gemini_api_key
                        .as_ref()
                        .or(s.cfg.upstream_api_key.as_ref())
                    {
                        Some(k) => rb.header("x-goog-api-key", k),
                        None => rb,
                    },
                }
            }
        };
        if let Some(id) = &request_id {
            rb = rb.header("x-request-id", &**id);
        }
        for (k, v) in telemetry::headers_for(&span) {
            rb = rb.header(k.as_str(), v.as_bytes());
        }

        match rb.send().await {
            Ok(resp) => {
                b.ttfb.observe(t0.elapsed());
                let code = resp.status().as_u16();
                span.record("http.response.status_code", code);
                if code >= 500 {
                    span.record("otel.status_code", "ERROR");
                    span.record("error.type", code);
                }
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
                let ok = (200..300).contains(&code);
                let content_type = match translation {
                    Some(t) if ok && t.stream => Some("text/event-stream".to_string()),
                    Some(_) => Some("application/json".to_string()),
                    None => resp
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .map(String::from),
                };
                let sse = content_type
                    .as_deref()
                    .is_some_and(|c| c.starts_with("text/event-stream"));
                let max = s.cache.as_ref().map(|c| c.max_body as u64).unwrap_or(0);
                let tee = cache_key
                    .filter(|_| code == 200 && !sse && resp.content_length().unwrap_or(0) <= max)
                    .map(|k| (k, content_type.clone(), Vec::new()));

                let mut out = Response::builder().status(code);
                if let Some(ct) = &content_type {
                    out = out.header(header::CONTENT_TYPE, ct.as_str());
                }
                if let Some(v) = resp.headers().get(header::CACHE_CONTROL.as_str()) {
                    out = out.header(header::CACHE_CONTROL, v.as_bytes());
                }
                // Stop nginx and friends from buffering tokens.
                out = out.header("x-accel-buffering", "no");
                if cache_key.is_some() {
                    out = out.header("x-ferrum-cache", HeaderValue::from_static("miss"));
                }

                let raw = resp.bytes_stream().boxed();
                let (inner, reported) = match translation {
                    None => (raw.map(|r| r.map_err(io::Error::other)).boxed(), None),
                    Some(t) => {
                        let cell: UsageCell = Arc::new(Mutex::new(None));
                        let provider = b.provider;
                        let inner = if !ok {
                            buffered(raw, move |body| translate::error_body(provider, code, body))
                        } else if t.stream {
                            translated_stream(
                                raw,
                                translate::Stream::new(
                                    provider,
                                    model.as_deref().unwrap_or_default(),
                                    t.include_usage,
                                    cell.clone(),
                                ),
                            )
                        } else {
                            let c = cell.clone();
                            let m = model.clone().unwrap_or_default();
                            buffered(raw, move |body| {
                                translate::response_body(provider, &m, body, &c)
                            })
                        };
                        (inner, Some(cell))
                    }
                };
                s.metrics.active_streams.fetch_add(1, Relaxed);
                let stream = Tracked {
                    inner,
                    state: s.clone(),
                    backend: b.clone(),
                    group: group.stats.clone(),
                    key: caller.clone(),
                    start: t0,
                    tee,
                    tail: (ok && reported.is_none()).then(Tail::default),
                    reported,
                    model: model_arc.clone(),
                    span,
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
                return log_model(res);
            }
            Err(e) => {
                span.record("otel.status_code", "ERROR");
                span.record(
                    "error.type",
                    if e.is_timeout() { "timeout" } else { "connect" },
                );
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
    log_model((StatusCode::BAD_GATEWAY, "upstream unavailable").into_response())
}

#[cfg(test)]
mod tests {
    use super::model_of;

    #[test]
    fn reads_only_the_top_level_model() {
        assert_eq!(
            model_of(br#"{"model":"llama3:8b","messages":[]}"#).as_deref(),
            Some("llama3:8b")
        );
        assert_eq!(
            model_of(br#" {"messages":[{"model":"nested"}],"model":"top"}"#).as_deref(),
            Some("top")
        );
        assert_eq!(model_of(br#"{"messages":[{"model":"nested"}]}"#), None);
        assert_eq!(model_of(br#"{"model":42}"#), None);
        assert_eq!(model_of(b"not json"), None);
        assert_eq!(model_of(b""), None);
    }
}

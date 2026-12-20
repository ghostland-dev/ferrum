//! Logs, OpenTelemetry traces and OpenTelemetry metrics.
//!
//! Tracing is off unless `OTEL_EXPORTER_OTLP_ENDPOINT` (or `..._TRACES_ENDPOINT`) is set. Then
//! every request gets a server span, every backend attempt a client span, and the W3C
//! `traceparent` header is sent to the backend so its own spans join the same trace. Spans are
//! exported in batches, off the request path, over OTLP/HTTP or OTLP/gRPC.
//!
//! With `OTEL_METRICS_EXPORTER=otlp`, the counters and gauges that `/metrics` serves are also
//! pushed over OTLP at a fixed interval, with the standard `http.server.request.duration`
//! histogram.

use std::sync::{atomic::Ordering::Relaxed, OnceLock};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use opentelemetry::{
    metrics::{Histogram, Meter, MeterProvider as _},
    propagation::{Extractor, Injector, TextMapPropagator},
    trace::{TraceContextExt, TracerProvider as _},
    Context, KeyValue,
};
use opentelemetry_otlp::WithTonicConfig as _;
use opentelemetry_sdk::{
    metrics::SdkMeterProvider,
    propagation::TraceContextPropagator,
    trace::{Sampler, SdkTracerProvider},
    Resource,
};
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::{
    filter::{filter_fn, FilterExt, Targets},
    layer::SubscriberExt,
    util::SubscriberInitExt,
    EnvFilter, Layer,
};

use crate::{
    app::AppState,
    config::{Config, LogFormat, Protocol},
};

/// Target of the spans exported to OpenTelemetry. They are hidden from the log output.
pub const TARGET: &str = "ferrum::trace";

/// Sets up logs, and traces when an OTLP endpoint is configured. Keep the returned provider
/// and call [`shutdown`] before exiting so the last spans are sent.
pub fn init(cfg: &Config, instance: &str) -> Result<Option<SdkTracerProvider>, String> {
    let env = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // Our spans exist only for export: keep them out of the log lines.
    let not_our_spans = filter_fn(|m| !(m.is_span() && m.target() == TARGET));
    let fmt = match cfg.log_format {
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .json()
            .flatten_event(true)
            .with_current_span(false)
            .with_span_list(false)
            .with_filter(env.and(not_our_spans))
            .boxed(),
        LogFormat::Text => tracing_subscriber::fmt::layer()
            .with_filter(env.and(not_our_spans))
            .boxed(),
    };

    let provider = match &cfg.otel_endpoint {
        None => None,
        Some(endpoint) => {
            // The exporters read OTEL_EXPORTER_OTLP_* (endpoint, headers, timeout) themselves.
            let b = opentelemetry_otlp::SpanExporter::builder();
            let exporter = match cfg.otel_protocol {
                Protocol::HttpProtobuf => b.with_http().build(),
                Protocol::Grpc if endpoint.starts_with("https://") => {
                    b.with_tonic().with_tls_config(tls()).build()
                }
                Protocol::Grpc => b.with_tonic().build(),
            }
            .map_err(|e| format!("OpenTelemetry trace exporter: {e}"))?;
            Some(
                SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                        cfg.otel_sample_ratio,
                    ))))
                    .with_resource(resource(cfg, instance))
                    .build(),
            )
        }
    };
    let otel = provider.as_ref().map(|p| {
        tracing_opentelemetry::layer()
            .with_tracer(p.tracer("ferrum"))
            .with_filter(Targets::new().with_target(TARGET, tracing::Level::INFO))
    });
    tracing_subscriber::registry()
        .with(fmt)
        .with(otel)
        .try_init()
        .map_err(|e| e.to_string())?;
    Ok(provider)
}

fn resource(cfg: &Config, instance: &str) -> Resource {
    Resource::builder()
        .with_service_name(cfg.otel_service_name.clone())
        .with_attributes([
            KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
            KeyValue::new("service.instance.id", instance.to_string()),
        ])
        .build()
}

/// TLS for gRPC collectors: the system's trust store, like every other outgoing connection.
fn tls() -> tonic::transport::ClientTlsConfig {
    tonic::transport::ClientTlsConfig::new().with_native_roots()
}

/// Sends the spans still buffered. Blocks for at most a few seconds.
pub fn shutdown(provider: Option<SdkTracerProvider>) {
    if let Some(p) = provider {
        let _ = std::thread::spawn(move || p.shutdown()).join();
    }
}

/// Sends the last metrics and stops the exporter.
pub fn shutdown_metrics(provider: Option<SdkMeterProvider>) {
    if let Some(p) = provider {
        let _ = std::thread::spawn(move || p.shutdown()).join();
    }
}

static REQUEST_DURATION: OnceLock<Histogram<f64>> = OnceLock::new();

/// Records one request in the `http.server.request.duration` histogram, when metrics are
/// exported.
pub fn record_request(method: &str, route: &'static str, status: u16, secs: f64) {
    if let Some(h) = REQUEST_DURATION.get() {
        h.record(
            secs,
            &[
                KeyValue::new("http.request.method", method.to_string()),
                KeyValue::new("http.route", route),
                KeyValue::new("http.response.status_code", status as i64),
            ],
        );
    }
}

/// Starts exporting metrics over OTLP when `OTEL_METRICS_EXPORTER=otlp`.
pub fn init_metrics(
    cfg: &Config,
    instance: &str,
    state: &AppState,
) -> Result<Option<SdkMeterProvider>, String> {
    if !cfg.otel_metrics {
        return Ok(None);
    }
    let b = opentelemetry_otlp::MetricExporter::builder();
    let https = cfg
        .otel_metrics_endpoint
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));
    let exporter = match cfg.otel_metrics_protocol {
        Protocol::HttpProtobuf => b.with_http().build(),
        Protocol::Grpc if https => b.with_tonic().with_tls_config(tls()).build(),
        Protocol::Grpc => b.with_tonic().build(),
    }
    .map_err(|e| format!("OpenTelemetry metric exporter: {e}"))?;
    let provider = SdkMeterProvider::builder()
        .with_periodic_exporter(exporter)
        .with_resource(resource(cfg, instance))
        .build();
    let meter = provider.meter("ferrum");
    register(&meter, state);
    let _ = REQUEST_DURATION.set(
        meter
            .f64_histogram("http.server.request.duration")
            .with_unit("s")
            .with_description("Time until the response headers are sent")
            .with_boundaries(vec![
                0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
                300.0,
            ])
            .build(),
    );
    Ok(Some(provider))
}

const KINDS: [(&str, bool); 2] = [("input", true), ("output", false)];

/// Observable instruments reading the same atomics as `/metrics`, so both always agree.
fn register(meter: &Meter, state: &AppState) {
    type Get = fn(&crate::metrics::Metrics) -> u64;
    let counters: [(&'static str, &'static str, Get); 8] = [
        ("ferrum.requests", "HTTP requests received", |m| {
            m.requests.get()
        }),
        ("ferrum.proxied", "Requests sent to the AI gateway", |m| {
            m.proxied.get()
        }),
        (
            "ferrum.upstream_errors",
            "Backend connection failures",
            |m| m.upstream_errors.get(),
        ),
        (
            "ferrum.failovers",
            "Requests retried on another backend",
            |m| m.failovers.get(),
        ),
        (
            "ferrum.rate_limited",
            "Requests refused by a limit, quota or token budget",
            |m| m.rate_limited.get(),
        ),
        (
            "ferrum.unauthorized",
            "Requests refused for a missing or wrong key",
            |m| m.unauthorized.get(),
        ),
        ("ferrum.cache.hits", "Response cache hits", |m| {
            m.cache_hits.get()
        }),
        ("ferrum.cache.misses", "Response cache misses", |m| {
            m.cache_misses.get()
        }),
    ];
    for (name, desc, get) in counters {
        let s = state.clone();
        meter
            .u64_observable_counter(name)
            .with_description(desc)
            .with_callback(move |o| o.observe(get(&s.metrics), &[]))
            .build();
    }
    let s = state.clone();
    meter
        .i64_observable_gauge("ferrum.in_flight")
        .with_description("Requests being processed, until response headers")
        .with_callback(move |o| o.observe(s.metrics.in_flight.load(Relaxed), &[]))
        .build();
    let s = state.clone();
    meter
        .i64_observable_gauge("ferrum.active_streams")
        .with_description("Proxied responses still streaming")
        .with_callback(move |o| o.observe(s.metrics.active_streams.load(Relaxed), &[]))
        .build();

    let s = state.clone();
    meter
        .i64_observable_gauge("ferrum.backend.up")
        .with_description("1 when the backend is available")
        .with_callback(move |o| {
            for b in s.pool.all() {
                o.observe(
                    i64::from(s.pool.is_up(&b)),
                    &[KeyValue::new("server.address", b.url.clone())],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .i64_observable_gauge("ferrum.backend.active_requests")
        .with_description("Requests using the backend, streams included")
        .with_callback(move |o| {
            for b in s.pool.all() {
                o.observe(
                    b.active.load(Relaxed).max(0),
                    &[KeyValue::new("server.address", b.url.clone())],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.backend.requests")
        .with_description("Requests sent to the backend")
        .with_callback(move |o| {
            for b in s.pool.all() {
                o.observe(
                    b.requests.get(),
                    &[KeyValue::new("server.address", b.url.clone())],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.backend.errors")
        .with_description("Connection errors, 502, 503, 504 and broken streams")
        .with_callback(move |o| {
            for b in s.pool.all() {
                o.observe(
                    b.errors.get(),
                    &[KeyValue::new("server.address", b.url.clone())],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.backend.tokens")
        .with_unit("{token}")
        .with_description("Tokens processed by the backend, as it reported them")
        .with_callback(move |o| {
            for b in s.pool.all() {
                for (kind, input) in KINDS {
                    let v = if input {
                        b.tokens.prompt.get()
                    } else {
                        b.tokens.completion.get()
                    };
                    o.observe(
                        v,
                        &[
                            KeyValue::new("server.address", b.url.clone()),
                            KeyValue::new("gen_ai.token.type", kind),
                        ],
                    );
                }
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.route.requests")
        .with_description("Requests per model route")
        .with_callback(move |o| {
            for g in s.pool.groups() {
                o.observe(
                    g.stats.requests.get(),
                    &[KeyValue::new("ferrum.route", g.name.to_string())],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.route.tokens")
        .with_unit("{token}")
        .with_description("Tokens per model route")
        .with_callback(move |o| {
            for g in s.pool.groups() {
                for (kind, input) in KINDS {
                    let v = if input {
                        g.stats.tokens.prompt.get()
                    } else {
                        g.stats.tokens.completion.get()
                    };
                    o.observe(
                        v,
                        &[
                            KeyValue::new("ferrum.route", g.name.to_string()),
                            KeyValue::new("gen_ai.token.type", kind),
                        ],
                    );
                }
            }
        })
        .build();
    let s = state.clone();
    meter
        .u64_observable_counter("ferrum.key.tokens")
        .with_unit("{token}")
        .with_description("Tokens used by each API key, as reported by the backends")
        .with_callback(move |o| {
            for (name, st) in s.registry.snapshot() {
                for (kind, input) in KINDS {
                    let v = if input {
                        &st.prompt_tokens
                    } else {
                        &st.completion_tokens
                    };
                    o.observe(
                        v.load(Relaxed),
                        &[
                            KeyValue::new("ferrum.key", name.clone()),
                            KeyValue::new("gen_ai.token.type", kind),
                        ],
                    );
                }
            }
        })
        .build();
    // Spend, in the price currency (the unit is the currency code, as UCUM suggests).
    let s = state.clone();
    meter
        .f64_observable_counter("ferrum.key.spend")
        .with_unit(state.cfg.currency.clone())
        .with_description("Money spent by each API key, from MODEL_PRICES")
        .with_callback(move |o| {
            for (name, st) in s.registry.snapshot() {
                o.observe(
                    st.spend.load(Relaxed) as f64 / 1e9,
                    &[KeyValue::new("ferrum.key", name)],
                );
            }
        })
        .build();
    let s = state.clone();
    meter
        .f64_observable_counter("ferrum.route.spend")
        .with_unit(state.cfg.currency.clone())
        .with_description("Money spent per model route, from MODEL_PRICES")
        .with_callback(move |o| {
            for g in s.pool.groups() {
                o.observe(
                    g.stats.spend.get() as f64 / 1e9,
                    &[KeyValue::new("ferrum.route", g.name.to_string())],
                );
            }
        })
        .build();
    type KeyGet = fn(&crate::keys::KeyStats) -> u64;
    let per_key: [(&'static str, &'static str, KeyGet); 4] = [
        (
            "ferrum.key.requests",
            "Authenticated /v1 requests per key",
            |k| k.requests.load(Relaxed),
        ),
        (
            "ferrum.key.spend_budget_exceeded",
            "Requests refused because the key's spend budget was used up",
            |k| k.spend_exceeded.load(Relaxed),
        ),
        (
            "ferrum.key.rate_limited",
            "Requests refused by the key's quota",
            |k| k.rate_limited.load(Relaxed),
        ),
        (
            "ferrum.key.budget_exceeded",
            "Requests refused because the key's token budget was used up",
            |k| k.budget_exceeded.load(Relaxed),
        ),
    ];
    for (name, desc, get) in per_key {
        let s = state.clone();
        meter
            .u64_observable_counter(name)
            .with_description(desc)
            .with_callback(move |o| {
                for (key, st) in s.registry.snapshot() {
                    o.observe(get(&st), &[KeyValue::new("ferrum.key", key)]);
                }
            })
            .build();
    }
}

struct Extract<'a>(&'a HeaderMap);

impl Extractor for Extract<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }
    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

struct Inject<'a>(&'a mut Vec<(HeaderName, HeaderValue)>);

impl Injector for Inject<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(key.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            self.0.push((k, v));
        }
    }
}

/// Continues the trace of an incoming request (`traceparent`, `tracestate`).
pub fn continue_trace(span: &Span, headers: &HeaderMap) {
    let cx = TraceContextPropagator::new().extract(&Extract(headers));
    if cx.span().span_context().is_valid() {
        let _ = span.set_parent(cx);
    }
}

/// Headers that carry the span's trace to a backend.
pub fn headers_for(span: &Span) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    let cx: Context = span.context();
    if cx.span().span_context().is_valid() {
        TraceContextPropagator::new().inject_context(&cx, &mut Inject(&mut out));
    }
    out
}

/// Trace id of a span, for the access log. `None` when the span isn't exported.
pub fn trace_id(span: &Span) -> Option<String> {
    let cx = span.context();
    let sc = cx.span().span_context().clone();
    sc.is_valid().then(|| sc.trace_id().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_and_inject_round_trip() {
        let mut h = HeaderMap::new();
        h.insert(
            "traceparent",
            HeaderValue::from_static("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
        );
        let cx = TraceContextPropagator::new().extract(&Extract(&h));
        assert_eq!(
            cx.span().span_context().trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        let mut out = Vec::new();
        TraceContextPropagator::new().inject_context(&cx, &mut Inject(&mut out));
        assert!(out
            .iter()
            .any(|(k, v)| k == "traceparent" && v.to_str().unwrap().contains("4bf92f35")));
    }
}

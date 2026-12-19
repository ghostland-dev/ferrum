//! Logs and OpenTelemetry traces.
//!
//! Tracing is off unless `OTEL_EXPORTER_OTLP_ENDPOINT` (or `..._TRACES_ENDPOINT`) is set. Then
//! every request gets a server span, every backend attempt a client span, and the W3C
//! `traceparent` header is sent to the backend so its own spans join the same trace. Spans are
//! exported over OTLP/HTTP (protobuf) in batches, off the request path.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use opentelemetry::{
    propagation::{Extractor, Injector, TextMapPropagator},
    trace::{TraceContextExt, TracerProvider as _},
    Context, KeyValue,
};
use opentelemetry_sdk::{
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

use crate::config::{Config, LogFormat};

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
        Some(_) => {
            // The exporter reads OTEL_EXPORTER_OTLP_* (endpoint, headers, timeout) itself.
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .build()
                .map_err(|e| format!("OpenTelemetry exporter: {e}"))?;
            let resource = Resource::builder()
                .with_service_name(cfg.otel_service_name.clone())
                .with_attributes([
                    KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                    KeyValue::new("service.instance.id", instance.to_string()),
                ])
                .build();
            Some(
                SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                        cfg.otel_sample_ratio,
                    ))))
                    .with_resource(resource)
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

/// Sends the spans still buffered. Blocks for at most a few seconds.
pub fn shutdown(provider: Option<SdkTracerProvider>) {
    if let Some(p) = provider {
        let _ = std::thread::spawn(move || p.shutdown()).join();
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

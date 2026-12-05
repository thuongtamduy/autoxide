//! W3C Trace Context (`traceparent`, `tracestate`) in and out: the HTTP layer reads the caller's context and links the
//! request's span to it, or makes it the parent when the operator trusts callers ([`trust_caller_trace`]); calls to other services carry the current span's
//! context so their spans join ours ([`propagate`], [`inject`]). Jobs and events carry the context of the request
//! that created them to the run that handles them (see [`trace_context_migration`]).
//!
//! Sending spans to an OpenTelemetry collector is the binary's job (`autoxide-host`): it
//! installs the propagator this file reads through. Until then the result is always an empty context.

use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::HeaderMap;
use opentelemetry::Context;
use opentelemetry::propagation::{Extractor, Injector};
use opentelemetry::trace::TraceContextExt as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

mod stored;

pub use stored::trace_context_migration;
pub(crate) use stored::{
    COLUMN as TRACEPARENT, carries_trace, current_traceparent, follow, register_live_trace_tables,
};

// Toàn tiến trình như bộ đọc `traceparent` mà binary cài (`opentelemetry::global`): binary đặt cùng lúc bật xuất trace.
static TRUST_CALLER_TRACE: AtomicBool = AtomicBool::new(false);

/// Whether a request's `traceparent` becomes the parent of the request's span (`AUTOXIDE_OTEL_TRUST_TRACEPARENT`).
/// Off (the default), the span starts a new trace and only links to the caller's context: an outside client cannot
/// choose trace ids or force sampling. The binary sets it when it turns on trace export.
pub fn trust_caller_trace(trust: bool) {
    TRUST_CALLER_TRACE.store(trust, Ordering::Relaxed);
}

/// Joins the request span `span` to the caller's trace context in `headers`: as parent when callers are trusted
/// ([`trust_caller_trace`]), as a link otherwise. Nothing happens without a valid `traceparent` or trace export.
pub(crate) fn join_caller(span: &tracing::Span, headers: &HeaderMap) {
    attach(span, remote_context(headers), TRUST_CALLER_TRACE.load(Ordering::Relaxed));
}

fn attach(span: &tracing::Span, remote: Context, trusted: bool) {
    let caller = remote.span().span_context().clone();
    if !caller.is_valid() {
        return;
    }
    if trusted {
        let _ = span.set_parent(remote);
    } else {
        span.add_link(caller);
    }
}

/// The caller's trace context, read from the request's header (`traceparent`). When trace export is off or the
/// request does not carry that header, the result is an empty context.
pub(crate) fn remote_context(headers: &HeaderMap) -> Context {
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&HeaderCarrier(headers))
    })
}

/// Lets the OpenTelemetry library read HTTP headers.
struct HeaderCarrier<'a>(&'a HeaderMap);

impl Extractor for HeaderCarrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|name| name.as_str()).collect()
    }
}

/// Adds the current span's trace context (`traceparent`, `tracestate`) to an outgoing request, so the service
/// called joins this trace. Use it on every call to another service (providers, webhooks, identity providers,
/// object storage). Nothing is added when trace export is off or no span is being traced.
pub fn propagate(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let mut headers = HeaderMap::new();
    inject(&mut headers);
    if headers.is_empty() { request } else { request.headers(headers) }
}

/// Writes the current span's trace context into `headers` (see [`propagate`]).
pub(crate) fn inject(headers: &mut HeaderMap) {
    let context = tracing::Span::current().context();
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut HeaderWriter(headers));
    });
}

/// Lets the OpenTelemetry library write HTTP headers.
struct HeaderWriter<'a>(&'a mut HeaderMap);

impl Injector for HeaderWriter<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::from_bytes(key.as_bytes()),
            axum::http::HeaderValue::from_str(&value),
        ) {
            self.0.insert(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use opentelemetry::trace::{
        SpanContext, SpanId, TraceContextExt as _, TraceFlags, TraceId, TraceState,
    };
    use opentelemetry_sdk::propagation::TraceContextPropagator;

    use super::*;

    #[test]
    fn khong_bat_trace_thi_khong_them_header() {
        let mut headers = HeaderMap::new();
        inject(&mut headers);
        assert!(headers.is_empty());
    }

    #[test]
    fn traceparent_cua_ben_goi_chi_lam_cha_khi_duoc_tin() {
        use opentelemetry::trace::TracerProvider as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        let trace = TraceId::from_hex("4bf92f3577b34da6a3ce929d0e0e4736").unwrap();
        let caller = SpanContext::new(
            trace,
            SpanId::from_hex("00f067aa0ba902b7").unwrap(),
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        );
        let remote = opentelemetry::Context::new().with_remote_span_context(caller);
        tracing::subscriber::with_default(subscriber, || {
            // Mặc định (không tin): trace mới, bên gọi không chọn được trace id.
            let linked = tracing::info_span!("request");
            attach(&linked, remote.clone(), false);
            let own = linked.context().span().span_context().clone();
            assert!(own.is_valid());
            assert_ne!(own.trace_id(), trace);
            // Người vận hành tin bên gọi: nối vào trace của họ.
            let joined = tracing::info_span!("request");
            attach(&joined, remote.clone(), true);
            assert_eq!(joined.context().span().span_context().trace_id(), trace);
            // Không có `traceparent` hợp lệ: không làm gì.
            let alone = tracing::info_span!("request");
            attach(&alone, opentelemetry::Context::new(), true);
            assert_ne!(alone.context().span().span_context().trace_id(), trace);
        });
    }

    #[test]
    fn ghi_va_doc_lai_traceparent() {
        let trace = TraceId::from_hex("4bf92f3577b34da6a3ce929d0e0e4736").unwrap();
        let span = SpanId::from_hex("00f067aa0ba902b7").unwrap();
        let context = opentelemetry::Context::new().with_remote_span_context(SpanContext::new(
            trace,
            span,
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        ));
        let mut headers = HeaderMap::new();
        opentelemetry::propagation::TextMapPropagator::inject_context(
            &TraceContextPropagator::new(),
            &context,
            &mut HeaderWriter(&mut headers),
        );
        assert_eq!(
            headers["traceparent"],
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        );
        let back = opentelemetry::propagation::TextMapPropagator::extract(
            &TraceContextPropagator::new(),
            &HeaderCarrier(&headers),
        );
        assert_eq!(back.span().span_context().trace_id(), trace);
    }
}

//! Logging and metrics for each request: one log line when the request finishes, with the request id.
//!
//! Every log emitted WHILE handling a request (from a handler or service) carries the request id
//! automatically via the `request` span - look up one request id to get the whole trace of that request.
//!
//! Only the matched route PATTERN is recorded (e.g. `/api/v1/notes/{id}`), NOT the raw path, query string
//! or request body: these may contain a token (download links, partner webhooks
//! with a key in the path) or personal data. A request that matches no route is recorded as `unmatched`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use super::request_id::REQUEST_ID_HEADER;
use crate::error::Error;
use crate::ops::request_log::{CallerSlot, Finished, OuterCaller, RequestLog, header_text};
use opentelemetry::trace::TraceContextExt;

/// The `http.route` value of a request that matches no route.
const UNMATCHED: &str = "unmatched";

/// Response header naming the "view as" session the request ran in ([`crate::access::Principal::view_session`]).
pub(crate) const VIEW_AS_HEADER: &str = "autoxide-view-as";

pub(super) async fn log_requests(
    request_log: Option<RequestLog>,
    mut request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    // Ô người gọi: extractor `Principal` / `TenantContext` điền khi giải ra. Luôn đặt (kể cả khi tắt nhật ký): header
    // `Autoxide-View-As` cũng đọc từ đây.
    let caller = CallerSlot::default();
    request.extensions_mut().insert(caller.clone());
    // Lệnh của lô bị từ chối trước khi xác thực (giới hạn theo địa chỉ, theo API key): dòng ghi theo người gọi lô.
    let outer = request.extensions().get::<OuterCaller>().cloned();
    let idempotency_key = header_text(request.headers().get("idempotency-key"), 255);
    let approval_header = request
        .headers()
        .get(&crate::ops::approvals::APPROVAL_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<uuid::Uuid>().ok());
    // Mẫu route đã khớp (vd `/api/v1/notes/{id}`); không có khi request không khớp
    // route nào. Đường dẫn thô không bao giờ vào span, log hay số đo (xem đầu file).
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| UNMATCHED.to_owned(), |matched| matched.as_str().to_owned());
    let health = request.uri().path().starts_with("/health/");
    let request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();

    // Tên span theo semantic conventions của OpenTelemetry (HTTP server): `{method} {route}`.
    let span_name = format!("{method} {route}");
    let span = tracing::info_span!(
        "request",
        request_id,
        // `method` giữ cho log JSON hiện có; trace dùng tên chuẩn `http.request.method`.
        %method,
        "http.request.method" = %method,
        "http.route" = route.as_str(),
        // Các trường `otel.*`, `http.*`, `error.type` dành cho trace OpenTelemetry (tên theo semantic
        // conventions); mã trạng thái và lỗi chỉ biết khi request đã xong nên để trống trước.
        "otel.name" = span_name.as_str(),
        "otel.kind" = "server",
        "otel.status_code" = tracing::field::Empty,
        "error.type" = tracing::field::Empty,
        "http.response.status_code" = tracing::field::Empty,
        // Khách của request: biết khi extractor tìm ra khách / người gọi, ghi
        // qua `RequestSpan`. Để tra một khách bằng log và trace — KHÔNG làm nhãn số đo.
        tenant_id = tracing::field::Empty,
    );
    request.extensions_mut().insert(RequestSpan(span.clone(), Default::default()));
    // Request mang `traceparent`: span gắn link tới trace của bên gọi, hay nhận nó làm cha khi người vận hành tin bên
    // gọi (`AUTOXIDE_OTEL_TRUST_TRACEPARENT`). Không bật xuất trace thì lời gọi này không có tác dụng.
    crate::telemetry::join_caller(&span, request.headers());
    let started = Instant::now();
    // `instrument`: mọi log phát ra trong lúc chạy phần còn lại đều thuộc span này.
    let mut response = next.run(request).instrument(span.clone()).await;
    // Đang "xem như": mọi response đã xác thực (kể cả lỗi) nói rõ phiên xem, để giao diện luôn hiện "bạn đang xem
    // như …". Route không xác thực người gọi (404, công khai) không có header.
    if let Some(session) = caller.view_session()
        && let Ok(value) = axum::http::HeaderValue::from_str(&session.to_string())
    {
        response.headers_mut().insert(VIEW_AS_HEADER, value);
    }

    let status = response.status().as_u16();
    let elapsed = started.elapsed();
    let elapsed_ms = elapsed.as_millis() as u64;
    let route = route.as_str();
    super::metrics::record_request(method.as_str(), route, status, elapsed.as_secs_f64());
    // Lệnh MCP ghi một dòng mỗi tool ở lớp MCP; request bao ngoài không ghi thêm.
    if let Some(request_log) = &request_log
        && route != super::MCP_PATH
    {
        let span_context = span.context().span().span_context().clone();
        request_log.record(
            &caller.or(outer),
            Finished {
                method: method.as_str().to_owned(),
                path: route.to_owned(),
                status,
                code: response
                    .extensions()
                    .get::<Arc<Error>>()
                    .map(|error| error.code().to_owned()),
                duration: elapsed,
                idempotency_key,
                approval_id: response
                    .extensions()
                    .get::<crate::ops::approvals::Pending>()
                    .map(|pending| pending.0)
                    .or(approval_header),
                request_id: (!request_id.is_empty()).then(|| request_id.clone()),
                trace_id: span_context.is_valid().then(|| span_context.trace_id().to_string()),
            },
        );
    }
    span.record("http.response.status_code", status);
    // Quy ước HTTP server: chỉ 5xx là lỗi của span (4xx là lỗi của bên gọi).
    if status >= 500 {
        span.record("otel.status_code", "ERROR");
        span.record("error.type", status.to_string());
    }
    span.in_scope(|| match response.extensions().get::<Arc<Error>>() {
        // Lỗi phía máy chủ: ghi cả nguyên nhân gốc — thứ client không được thấy.
        // Rút máy chủ: `/health/ready` trả 503 `shutting_down` cho mỗi lần hỏi, là điều bình thường chứ không phải lỗi:
        // ghi ở mức debug để log của người vận hành không đầy ERROR lúc dừng êm.
        Some(error) if error.code() == "shutting_down" => {
            tracing::debug!(status, elapsed_ms, route, "request refused: shutting down");
        }
        Some(error) if status >= 500 => {
            tracing::error!(status, elapsed_ms, route, error = %error, "request failed");
        }
        _ if status >= 500 => tracing::error!(status, elapsed_ms, route, "request failed"),
        // Health check bị gọi vài giây một lần: ghi ở mức debug để không lấp log.
        _ if health => {
            tracing::debug!(status, elapsed_ms, route, "request completed");
        }
        _ => tracing::info!(status, elapsed_ms, route, "request completed"),
    });
    response
}

/// The `request` span of the log layer, kept in extensions so the tenant lookup can record `tenant_id` on
/// it.
#[derive(Clone)]
pub(crate) struct RequestSpan(
    pub(crate) tracing::Span,
    // Đã ghi `tenant_id` chưa: extractor của người gọi và của khách có thể cùng chạy trong một request, mà ghi hai lần
    // thì bộ định dạng log in `tenant_id=` hai lần trên mỗi dòng.
    std::sync::Arc<std::sync::atomic::AtomicBool>,
);

impl RequestSpan {
    /// Records the tenant on the request's span in `extensions` (if present).
    pub(crate) fn note_tenant(
        extensions: &axum::http::Extensions,
        tenant: crate::tenancy::TenantId,
    ) {
        if let Some(span) = extensions.get::<RequestSpan>()
            && !span.1.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            span.0.record("tenant_id", tracing::field::display(tenant));
        }
    }
}

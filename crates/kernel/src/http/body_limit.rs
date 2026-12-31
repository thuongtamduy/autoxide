//! Request body size limit: the default `AUTOXIDE_HTTP_BODY_LIMIT_BYTES` for every route; a route that needs its own
//! (larger for a file upload, smaller for a public form) says so where it is declared, with
//! [`Routes::body_limit`](super::Routes::body_limit).
//!
//! This layer sits inside `Router::layer`, i.e. it runs AFTER axum picks the route: it learns which route
//! through `MatchedPath`, like the deprecated-marking layer.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http_body_util::Limited;

use super::route_marks::Marked;
use crate::error::{Error, ErrorKind};

/// The limit of each request: the one its route declares, else the default.
#[derive(Debug)]
pub(super) struct BodyLimits {
    default: usize,
    routes: Arc<Marked>,
}

impl BodyLimits {
    pub(super) fn new(default: usize, routes: Arc<Marked>) -> Self {
        BodyLimits { default, routes }
    }

    /// The default limit (`AUTOXIDE_HTTP_BODY_LIMIT_BYTES`).
    pub(super) fn default_limit(&self) -> usize {
        self.default
    }

    /// The limit for `request`.
    pub(super) fn for_request(&self, request: &Request) -> usize {
        self.routes.of(request).and_then(|marks| marks.body_limit).unwrap_or(self.default)
    }

    /// The longest the body of `request` may take to arrive, when its route declares it
    /// ([`Routes::slow_body`](super::Routes::slow_body)).
    pub(super) fn slow_body(&self, request: &Request) -> Option<std::time::Duration> {
        self.routes.of(request).and_then(|marks| marks.slow_body)
    }
}

/// The 413 error when the request body exceeds the limit.
pub(crate) fn too_large(limit: usize) -> Error {
    Error::new(
        ErrorKind::PayloadTooLarge,
        "payload_too_large",
        "The request body is larger than this endpoint accepts ({limit} bytes).",
    )
    .with_param("limit", limit)
}

/// HTTP layer: a `Content-Length` over the limit gets 413 immediately; without one, bytes are counted
/// while reading and it stops when the limit is exceeded.
pub(super) async fn limit(limits: Arc<BodyLimits>, request: Request, next: Next) -> Response {
    let limit = limits.for_request(&request);
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared.is_some_and(|length| length > u64::try_from(limit).unwrap_or(u64::MAX)) {
        return too_large(limit).into_response();
    }
    let mut request = request.map(|body| Body::new(Limited::new(body, limit)));
    // Extractor đọc thân (`ValidJson`, `RawBody`) lấy lại con số để lỗi 413 khi đếm dần (không `Content-Length`) cũng
    // điền `{limit}` như lỗi trả ngay ở trên.
    request.extensions_mut().insert(AppliedLimit(limit));
    next.run(request).await
}

/// The body limit the layer applied to a request (in its extensions).
#[derive(Debug, Clone, Copy)]
pub(crate) struct AppliedLimit(pub(crate) usize);

/// The 413 error for a body that went past the limit while it was read: with `{limit}` when the layer recorded it,
/// else axum's description (`detail`).
pub(crate) fn too_large_while_reading(applied: Option<AppliedLimit>, detail: String) -> Error {
    match applied {
        Some(AppliedLimit(limit)) => too_large(limit),
        None => Error::new(ErrorKind::PayloadTooLarge, "payload_too_large", "{detail}")
            .with_param("detail", detail),
    }
}

/// Whether `error` (an error while reading the request body) was caused by exceeding the limit.
pub(crate) fn is_too_large(error: &axum::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        source = current.source();
    }
    false
}

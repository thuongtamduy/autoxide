//! The request timeout: a request that runs longer than `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS` is cut off with 503.

use std::time::Duration;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::Error;

pub(super) async fn enforce_timeout(limit: Duration, request: Request, next: Next) -> Response {
    match tokio::time::timeout(limit, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            let mut response = timed_out(limit).into_response();
            response.extensions_mut().insert(super::idempotency::OutcomeUnknown);
            response
        }
    }
}

/// The error when a request runs longer than `limit`.
pub(super) fn timed_out(limit: Duration) -> Error {
    Error::unavailable(
        "request_timeout",
        "The server did not finish handling the request within {seconds} seconds. Retry later.",
    )
    .with_param("seconds", limit.as_secs())
}

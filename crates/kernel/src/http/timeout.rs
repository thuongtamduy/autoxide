//! The request timeout: a request that runs longer than `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS` is cut off with 503.
//!
//! A request that runs other requests inside the server (the sync write batch, GraphQL fields) cuts each inner call
//! at a [`CallDeadline`] a little before the request's own deadline, INSIDE the idempotency layer: a write cut midway
//! is stored as "outcome unknown", so resending it with the same key does not run it twice.

use std::time::Duration;

use axum::extract::Request;
use axum::http::Extensions;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::time::Instant;

use crate::error::Error;

/// When the whole request must be answered, set by [`enforce_timeout`] on the request.
#[derive(Debug, Clone, Copy)]
struct RequestDeadline(Instant);

/// Deadline of one internal call (a command of the sync batch, a GraphQL field), read by [`call_deadline`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CallDeadline(pub(crate) Instant);

pub(super) async fn enforce_timeout(limit: Duration, mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(RequestDeadline(Instant::now() + limit));
    match tokio::time::timeout(limit, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            let mut response = timed_out(limit).into_response();
            response.extensions_mut().insert(super::idempotency::OutcomeUnknown);
            response
        }
    }
}

/// The deadline of the internal calls of a request whose extensions are `extensions`: the request's deadline (or
/// `limit` from now, outside the timeout layer) — or the request's own [`CallDeadline`] when it is itself an internal
/// call and that comes first (the sync batch run as a GraphQL field) — minus a margin (2 seconds, or a quarter of
/// `limit` when it is short), so the idempotency layer can store "outcome unknown" and the request can answer before
/// it is cut.
pub(super) fn inner_deadline(extensions: &Extensions, limit: Duration) -> Instant {
    let end = extensions
        .get::<RequestDeadline>()
        .map_or_else(|| Instant::now() + limit, |deadline| deadline.0);
    // Lời gọi bên trong (field GraphQL) chỉ mang hạn của chính nó: lệnh con phải xong trước hạn đó, không phải trước một
    // hạn tính lại từ bây giờ (muộn hơn) — nếu không lớp cắt của field cắt cả lô thành "không rõ kết quả".
    let end = extensions.get::<CallDeadline>().map_or(end, |call| end.min(call.0));
    let margin = Duration::from_secs(2).min(limit / 4);
    end.checked_sub(margin).unwrap_or(end)
}

// Cắt lời gọi bên trong ở hạn chót của nó (`CallDeadline`), như `enforce_timeout`: 503 và đánh dấu kết quả không rõ
// cho lớp idempotency bọc NGOÀI lớp này.
pub(super) async fn call_deadline(request: Request, next: Next) -> Response {
    let Some(CallDeadline(deadline)) = request.extensions().get().copied() else {
        return next.run(request).await;
    };
    let limit = deadline.saturating_duration_since(Instant::now());
    if limit.is_zero() {
        // Đã quá hạn trước khi vào lệnh (vd chờ lâu ở lớp idempotency): chưa làm gì, KHÔNG đánh dấu "không rõ" — lớp
        // idempotency bỏ dòng và gửi lại chạy được. Mã riêng (`request_not_started`), khác lệnh bị cắt giữa chừng
        // (`request_timeout`, kết quả không rõ): client biết lệnh nào chắc chắn chưa chạy.
        return not_started().into_response();
    }
    match tokio::time::timeout_at(deadline, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            let mut response = timed_out(limit).into_response();
            response.extensions_mut().insert(super::idempotency::OutcomeUnknown);
            response
        }
    }
}

/// The error for an internal call that never started because its request ran out of time: nothing was done, so
/// sending it again runs it. A call cut midway answers [`timed_out`] instead (its outcome is unknown).
pub(crate) fn not_started() -> Error {
    Error::unavailable(
        "request_not_started",
        "Not run: the request ran out of time before this call started; nothing was done. Send it again with \
         the same key.",
    )
}

/// The error when a request runs longer than `limit`.
pub(super) fn timed_out(limit: Duration) -> Error {
    Error::unavailable(
        "request_timeout",
        "The server did not finish handling the request within {seconds} seconds. Retry later.",
    )
    .with_param("seconds", limit.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_chot_ben_trong_chua_bien_truoc_han_cua_request() {
        let mut extensions = Extensions::new();
        let end = Instant::now() + Duration::from_secs(30);
        extensions.insert(RequestDeadline(end));
        // Timeout dài: chừa 2 giây.
        assert_eq!(
            inner_deadline(&extensions, Duration::from_secs(30)),
            end - Duration::from_secs(2)
        );
        // Timeout ngắn: chừa 1/4.
        assert_eq!(
            inner_deadline(&extensions, Duration::from_secs(1)),
            end - Duration::from_millis(250)
        );
    }

    #[test]
    fn loi_goi_ben_trong_lay_han_som_hon() {
        let mut extensions = Extensions::new();
        let call = Instant::now() + Duration::from_secs(10);
        extensions.insert(CallDeadline(call));
        // Không có hạn của request (lời gọi bên trong): hạn của lời gọi đến trước `limit` tính từ bây giờ.
        assert_eq!(
            inner_deadline(&extensions, Duration::from_secs(30)),
            call - Duration::from_secs(2)
        );
        // Hạn của request đến trước: giữ hạn đó.
        let end = Instant::now() + Duration::from_secs(5);
        extensions.insert(RequestDeadline(end));
        assert_eq!(
            inner_deadline(&extensions, Duration::from_secs(30)),
            end - Duration::from_secs(2)
        );
    }

    #[test]
    fn ngoai_lop_timeout_tinh_tu_bay_gio() {
        let before = Instant::now();
        let deadline = inner_deadline(&Extensions::new(), Duration::from_secs(4));
        assert!(deadline >= before + Duration::from_secs(3));
        assert!(deadline <= Instant::now() + Duration::from_secs(3));
    }
}

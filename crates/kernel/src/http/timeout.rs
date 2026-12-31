//! The request timeout: a request that runs longer than `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS` is cut off with 503.
//!
//! A route that receives large bodies ([`Routes::slow_body`](super::Routes::slow_body)) gets more time while its body
//! arrives: the timeout, plus one second for each [`SLOWEST`] bytes received, never past the longest time the route
//! declares, and never waiting longer than the timeout for the next byte. Once the body is in (or dropped unread), the
//! handler has the usual timeout to answer.
//!
//! A request that runs other requests inside the server (the sync write batch) cuts each inner call
//! at a [`CallDeadline`] a little before the request's own deadline, INSIDE the idempotency layer: a write cut midway
//! is stored as "outcome unknown", so resending it with the same key does not run it twice.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::Extensions;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::time::Instant;

use super::route_marks::Marked;
use crate::error::Error;

/// The longest a [`slow_body`](super::Routes::slow_body) route may ask for.
pub(super) const LONGEST: Duration = Duration::from_secs(12 * 60 * 60);
/// The slowest a body may arrive on a [`slow_body`](super::Routes::slow_body) route, in bytes per second, on average
/// after a first allowance of the request timeout. The slowest mobile networks are several times faster.
pub(super) const SLOWEST: u64 = 1024;

/// When the whole request must be answered, set by [`enforce_timeout`] on the request.
#[derive(Debug, Clone, Copy)]
struct RequestDeadline(Instant);

/// Deadline of one internal call (a command of the sync batch), read by [`call_deadline`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CallDeadline(pub(crate) Instant);

pub(super) async fn enforce_timeout(
    limit: Duration,
    marked: Arc<Marked>,
    mut request: Request,
    next: Next,
) -> Response {
    request.extensions_mut().insert(RequestDeadline(Instant::now() + limit));
    let Some(longest) = marked.of(&request).and_then(|marks| marks.slow_body) else {
        return match tokio::time::timeout(limit, next.run(request)).await {
            Ok(response) => response,
            Err(_) => cut(timed_out(limit)),
        };
    };
    let (parts, body) = request.into_parts();
    let run = |body| next.run(Request::from_parts(parts, body));
    paced(limit, longest, body, run).await.unwrap_or_else(cut)
}

/// Runs `work` on `body` with the time a [`slow_body`](super::Routes::slow_body) route gets: while the body arrives, as
/// long as it keeps the pace and at most `longest`; then `limit`. The error to answer when it runs out.
pub(super) async fn paced<F: Future>(
    limit: Duration,
    longest: Duration,
    body: Body,
    work: impl FnOnce(Body) -> F,
) -> Result<F::Output, Error> {
    let arrival = Arc::new(Arrival::new(limit, longest));
    let mut work = std::pin::pin!(work(Body::new(Arriving { body, arrival: arrival.clone() })));
    loop {
        // Hạn chỉ lùi ra khi có thêm byte: ngủ tới hạn đang biết rồi xem lại, không đánh thức gì ở mỗi mảnh.
        tokio::select! {
            biased;
            done = &mut work => return Ok(done),
            () = tokio::time::sleep_until(arrival.deadline()) => {
                if arrival.deadline() <= Instant::now() {
                    return Err(if arrival.done() { timed_out(limit) } else { too_slow() });
                }
            }
        }
    }
}

/// The longest a request on such a route may run in all: its body, then the work after it.
pub(super) fn longest_run(limit: Duration, longest: Duration) -> Duration {
    longest.max(limit).saturating_add(limit)
}

/// The answer to a request cut midway: its work may have been done.
fn cut(error: Error) -> Response {
    let mut response = error.into_response();
    response.extensions_mut().insert(super::idempotency::OutcomeUnknown);
    response
}

/// How far the body of a request has arrived.
struct Arrival {
    started: Instant,
    limit: Duration,
    longest: Duration,
    /// What has arrived so far.
    // `Mutex` chứ không phải hai biến nguyên tử: số byte và lúc kết thúc phải khớp nhau; khoá giữ vài lệnh, không `await`.
    progress: Mutex<Progress>,
}

#[derive(Debug, Clone, Copy)]
struct Progress {
    received: u64,
    /// Since when the server has been waiting for the next byte; `None` while the handler works on what came.
    // Tính lúc CHỜ, không tính từ byte trước: handler đẩy một mảnh sang nơi khác lâu thì không phải lỗi của client.
    waiting: Option<Instant>,
    /// When the body ended.
    ended: Option<Instant>,
}

impl Arrival {
    fn new(limit: Duration, longest: Duration) -> Self {
        let started = Instant::now();
        let progress = Mutex::new(Progress { received: 0, waiting: None, ended: None });
        Arrival { started, limit, longest, progress }
    }

    fn progress(&self) -> Progress {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn received(&self, bytes: usize) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if bytes > 0 {
            progress.received = progress.received.saturating_add(bytes as u64);
            progress.waiting = None;
        }
    }

    fn wait(&self, at: Instant) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress.waiting.get_or_insert(at);
    }

    fn end(&self, at: Instant) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress.ended.get_or_insert(at);
    }

    fn done(&self) -> bool {
        self.progress().ended.is_some()
    }

    fn deadline(&self) -> Instant {
        let Progress { received, waiting, ended } = self.progress();
        match ended {
            Some(ended) => ended + self.limit,
            None => {
                let earned = Duration::from_millis(received.saturating_mul(1000) / SLOWEST);
                // `longest` ngắn hơn hạn thường thì hạn thường vẫn áp: khai route chậm không bao giờ làm nó chặt hơn.
                let most = self.longest.max(self.limit);
                let pace = self.started + self.limit.saturating_add(earned).min(most);
                // Gửi dồn rồi im: phần đã gửi không mua được thời gian im lặng.
                waiting.map_or(pace, |since| pace.min(since + self.limit))
            }
        }
    }
}

/// The request body, reporting each piece to its [`Arrival`]. Only forwards to `Body` (`Unpin`, so `get_mut` is safe).
struct Arriving {
    body: Body,
    arrival: Arc<Arrival>,
}

impl HttpBody for Arriving {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        let frame = Pin::new(&mut this.body).poll_frame(context);
        match &frame {
            Poll::Ready(Some(Ok(piece))) => {
                this.arrival.received(piece.data_ref().map_or(0, bytes::Bytes::len));
                // Bên đọc có thể dừng ngay ở mảnh cuối, không hỏi thêm lần nữa.
                if this.body.is_end_stream() {
                    this.arrival.end(Instant::now());
                }
            }
            Poll::Ready(_) => this.arrival.end(Instant::now()),
            Poll::Pending => this.arrival.wait(Instant::now()),
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

// Handler bỏ thân (đã đọc đủ, hay không cần nữa): từ đây là thời gian xử lý, theo hạn thường.
impl Drop for Arriving {
    fn drop(&mut self) {
        self.arrival.end(Instant::now());
    }
}

/// The deadline of the internal calls of a request whose extensions are `extensions`: the request's deadline (or
/// `limit` from now, outside the timeout layer) minus a margin (2 seconds, or a quarter of `limit` when it is short),
/// so the idempotency layer can store "outcome unknown" and the request can answer before it is cut.
pub(super) fn inner_deadline(extensions: &Extensions, limit: Duration) -> Instant {
    let end = extensions
        .get::<RequestDeadline>()
        .map_or_else(|| Instant::now() + limit, |deadline| deadline.0);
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

/// The error when the body of a request arrives slower than [`SLOWEST`], or takes longer than its route allows.
fn too_slow() -> Error {
    Error::unavailable(
        "request_body_too_slow",
        "The request body arrived too slowly and was cut off. Send it again, in smaller parts if you can.",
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
    fn ngoai_lop_timeout_tinh_tu_bay_gio() {
        let before = Instant::now();
        let deadline = inner_deadline(&Extensions::new(), Duration::from_secs(4));
        assert!(deadline >= before + Duration::from_secs(3));
        assert!(deadline <= Instant::now() + Duration::from_secs(3));
    }

    // Hạn lùi theo số byte đã nhận, không quá trần; thân đã xong thì còn đúng hạn thường.
    #[test]
    fn han_nhan_than_theo_toc_do_va_tran() {
        let second = Duration::from_secs;
        let arrival = Arrival::new(second(30), second(100));
        let started = arrival.started;
        assert_eq!(arrival.deadline(), started + second(30));
        arrival.received(10 * SLOWEST as usize);
        assert_eq!(arrival.deadline(), started + second(40));
        // Gửi dồn rất nhiều rồi im: chỉ được im đúng một hạn thường.
        arrival.received(usize::MAX);
        arrival.wait(started + second(25));
        arrival.wait(started + second(26));
        assert_eq!(arrival.deadline(), started + second(55));
        // Byte tới rồi handler bận với nó: không phải client im.
        arrival.received(1);
        assert_eq!(arrival.deadline(), started + second(100));
        arrival.end(started + second(90));
        assert_eq!(arrival.deadline(), started + second(120));
        // Trần ngắn hơn hạn thường không làm route chặt hơn.
        let strict = Arrival::new(second(30), second(1));
        assert_eq!(strict.deadline(), strict.started + second(30));
    }
}

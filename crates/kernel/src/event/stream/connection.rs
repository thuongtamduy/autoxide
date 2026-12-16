//! An open stream connection of the [`StreamHub`](super::StreamHub): backfill, live delivery through the connection's
//! filter, and the periodic re-check of the caller (split out of `stream.rs` by responsibility, code moved only).

use super::read::Window;
use super::*;

/// What re-evaluates an open stream's caller (see [`StreamHub::open`]): the new filter, or the error that closes
/// the stream. Each call returns a future that owns what it needs (`'static`).
pub(crate) type Recheck = Box<
    dyn FnMut() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<StreamFilter, Error>> + Send>,
        > + Send
        + Sync,
>;

/// An open connection.
pub(super) struct Connection {
    pub(super) hub: StreamHub,
    pub(super) database: Database,
    pub(super) filter: Arc<StreamFilter>,
    /// The filter the receiving side ([`Frames`]) checks each frame against when it leaves the buffer: replaced at
    /// every recheck, `None` once the caller's credentials no longer hold (nothing more is sent, not even frames
    /// already buffered).
    pub(super) current: Arc<Mutex<Option<Arc<StreamFilter>>>>,
    pub(super) live: broadcast::Receiver<Arc<StreamedEvent>>,
    /// The hub closes (the process shuts down).
    pub(super) closed: watch::Receiver<bool>,
    /// The end of the connection's [`LIFETIME`].
    pub(super) deadline: tokio::time::Instant,
    /// When the connection subscribed to the live broadcast.
    pub(super) opened: Timestamp,
    /// The newest event of the connection's tenant heard on the live broadcast, sent or not: after falling behind, the
    /// missed events of that tenant come after it (minus `GRACE` and one poll), so the catch-up reads only that short
    /// stretch. Only the tenant's own events count: the poll broadcasts one database after another, so an event of
    /// another database can be newer than events of this tenant still to come.
    pub(super) heard: Option<Uuid>,
    pub(super) sender: mpsc::Sender<Frame>,
    /// IDs sent recently, in ID order (de-duplication between backfill and live broadcast), at most
    /// [`DELIVERED_MAX`].
    pub(super) delivered: BTreeSet<Uuid>,
    /// The frames waiting for the client (the receiving side of `sender`), shared with [`Frames`] so that cutting off a
    /// slow client frees them at once, without waiting for the client to read.
    pub(super) queue: Arc<Mutex<mpsc::Receiver<Frame>>>,
    /// Set when the client took no frame for [`StreamConfig::slow_client`]: the receiving side ([`Frames`]) then ends
    /// the stream with a `closed` frame.
    pub(super) too_slow: Arc<std::sync::atomic::AtomicBool>,
    /// The event the client reported through `Last-Event-ID`: the stream resumes after it.
    pub(super) resume_after: Option<Uuid>,
    /// Re-evaluates the caller every `recheck` interval.
    pub(super) recheck: Recheck,
    /// When the next recheck is due.
    pub(super) recheck_due: tokio::time::Instant,
    /// Rechecks that failed for a passing reason in a row (see [`transient`]).
    pub(super) recheck_failures: u32,
    pub(super) _source: Attachment,
}

/// The receiving end of a stream: its frames in order, each event checked once more against the caller's current
/// filter when it leaves the buffer - a frame queued for a slow client before a recheck narrowed the filter (or
/// closed the stream) is not sent.
///
/// It holds the connection's slot within the limits: the slot is free only once the response body is dropped, so a
/// client that stops reading still counts until its connection really ends.
pub(crate) struct Frames {
    pub(super) queue: Arc<Mutex<mpsc::Receiver<Frame>>>,
    pub(super) current: Arc<Mutex<Option<Arc<StreamFilter>>>>,
    pub(super) too_slow: Arc<std::sync::atomic::AtomicBool>,
    pub(super) _ticket: Ticket,
}

impl Frames {
    /// The next frame to send; `None`: the stream has ended.
    pub(crate) async fn recv(&mut self) -> Option<Frame> {
        loop {
            // Client quá chậm: các khung còn chờ đã bị bỏ (`Connection::send`); báo một lần rồi kết thúc - client nối
            // lại bằng `Last-Event-ID` (event cuối nó thật sự nhận) nên không mất gì.
            if self.too_slow.swap(false, std::sync::atomic::Ordering::AcqRel) {
                return Some(Frame::TooSlow);
            }
            // Khoá (`std`) chỉ giữ trong một lần `poll_recv`, không qua `await`.
            let frame =
                std::future::poll_fn(|context| lock(&self.queue).poll_recv(context)).await?;
            // Khoá chỉ giữ trong câu này (bản sao `Arc`), không qua `await`.
            let filter = lock(&self.current).clone()?;
            match &frame {
                Frame::Event(event) if !filter.admits(event) => {}
                _ => return Some(frame),
            }
        }
    }
}

impl Connection {
    pub(super) async fn run(mut self) {
        if let Some(last) = self.resume_after
            && !self.resume(last).await
        {
            return;
        }
        loop {
            // `None`: tới lúc xét lại người gọi (làm SAU `select!`: kết quả của nhánh khác, như khoá đọc của `wait_for`,
            // không được giữ qua `await`).
            let received = tokio::select! {
                // Thứ tự cố định: đóng trước, rồi xét lại tới hạn TRƯỚC event mới — event dồn dập không đẩy lùi được
                // việc xét lại (chọn ngẫu nhiên thì vài event có thể lọt theo bộ lọc cũ).
                biased;
                _ = self.closed.wait_for(|closed| *closed) => return,
                () = tokio::time::sleep_until(self.deadline) => return,
                () = self.sender.closed() => return,
                () = tokio::time::sleep_until(self.recheck_due) => None,
                received = self.live.recv() => Some(received),
            };
            // Thu hồi token, gỡ quyền, điều kiện membership hết hiệu lực: có hiệu lực trong một chu kỳ.
            let Some(received) = received else {
                if self.recheck_caller().await {
                    continue;
                }
                return;
            };
            let keep_going = match received {
                Ok(event) => {
                    if event.tenant_id == self.filter.tenant {
                        self.heard = Ord::max(self.heard, Some(event.id));
                    }
                    self.deliver(event).await
                }
                // Tụt hậu: phần bị bỏ đọc bù thẳng từ database.
                Err(broadcast::error::RecvError::Lagged(_)) => self.catch_up().await,
                Err(broadcast::error::RecvError::Closed) => false,
            };
            if !keep_going {
                return;
            }
        }
    }

    /// Re-evaluates the caller: the new filter replaces the old one. `false`: the stream must close.
    async fn recheck_caller(&mut self) -> bool {
        self.recheck_due = tokio::time::Instant::now() + self.hub.recheck();
        match (self.recheck)().await {
            Ok(filter) => {
                let filter = Arc::new(filter);
                *lock(&self.current) = Some(filter.clone());
                self.filter = filter;
                self.recheck_failures = 0;
                true
            }
            // Lỗi máy chủ tạm (database trục trặc một lúc): giữ bộ lọc cũ, xét lại ở nhịp sau — không đóng stream của
            // mọi người — nhưng có trần: quá `MAX_TRANSIENT_FAILURES` lần liền thì đóng (client nối lại).
            Err(error) if transient(&error) && self.recheck_failures < MAX_TRANSIENT_FAILURES => {
                self.recheck_failures += 1;
                tracing::warn!(
                    code = error.code(),
                    "event stream recheck failed; retried next time"
                );
                true
            }
            Err(error) => {
                // Khung còn trong bộ đệm cũng không gửi nữa.
                *lock(&self.current) = None;
                tracing::info!(
                    code = error.code(),
                    "event stream closed: the caller's credentials or permissions changed"
                );
                metrics::counter!("kernel_event_streams_rechecked_out_total").increment(1);
                false
            }
        }
    }

    /// Resumes after event `last` reported by the client (`Last-Event-ID`). `false`: the client has disconnected.
    ///
    /// `last` must be an event of this tenant the caller may see: an ID made up by the client (any UUIDv7 from up to
    /// 7 days ago) would otherwise make the server read days of events. Anything else - unknown, cleaned up, not
    /// theirs - gets `reset` (reload over REST).
    async fn resume(&mut self, last: Uuid) -> bool {
        let Some(at) = time_of(last) else {
            return self.send(Frame::Reset).await;
        };
        if at < Timestamp::now() - RETENTION {
            return self.send(Frame::Reset).await;
        }
        let names = self.names();
        match self.hub.find(&self.database, self.filter.tenant, &names, last).await {
            Ok(Some(event)) if self.filter.admits(&event) => {}
            Ok(_) => return self.send(Frame::Reset).await,
            Err(error) => {
                tracing::warn!(error = %error, "cannot find the event a stream resumes after");
                return self.send(Frame::Reset).await;
            }
        }
        // Lùi thêm một nhịp hỏi vòng (như `catch_up`): event commit muộn có thể được phát một lượt sau event mới hơn
        // mà client đã nhận trước khi ngắt.
        let poll = SignedDuration::try_from(self.hub.0.config.poll).unwrap_or(SignedDuration::ZERO);
        self.backfill(at - grace() - poll, Some(last), BACKFILL_MAX).await
    }

    /// After falling behind the live broadcast: reads the missed stretch - from the newest event heard (or when the
    /// connection subscribed) - with a small cap. `false`: the client has disconnected.
    async fn catch_up(&mut self) -> bool {
        let from = self.heard.and_then(time_of).unwrap_or(self.opened);
        // Lùi thêm một nhịp hỏi vòng: event commit trước khi kết nối nghe nhưng chưa tới lượt poller phát.
        let poll = SignedDuration::try_from(self.hub.0.config.poll).unwrap_or(SignedDuration::ZERO);
        self.backfill(from - grace() - poll, None, LAG_BACKFILL_MAX).await
    }

    /// Sends the events from time `from` on (except `after`), one batch at a time (never the whole stretch in memory);
    /// past `limit` events the caller may see - or `SCAN_FACTOR` times as many rows read, most of them not theirs -
    /// sends `reset` and stops (the client reloads over REST, then keeps listening). `false`: the client has
    /// disconnected.
    async fn backfill(&mut self, from: Timestamp, after: Option<Uuid>, limit: usize) -> bool {
        let names = self.names();
        let recipient = self.filter.recipient();
        let tenant = self.filter.tenant;
        let window = Window { tenant: Some(tenant), names: &names, from, after, recipient };
        let mut cursor = None;
        let mut theirs = 0;
        let mut scanned = 0;
        loop {
            // Client đã ngắt: thôi đọc database.
            if self.sender.is_closed() {
                return false;
            }
            let batch = match self.hub.read_batch(&self.database, &window, cursor).await {
                Ok(batch) => batch,
                Err(error) => {
                    tracing::warn!(error = %error, "cannot read missed events for a stream");
                    return self.send(Frame::Reset).await;
                }
            };
            for event in batch.events {
                scanned += 1;
                // Trần đếm event người gọi được thấy (khớp "lỡ hơn N event" trong tài liệu); trần số dòng quét riêng
                // để người chỉ thấy phần nhỏ của một khách bận không làm máy chủ đọc không giới hạn.
                let admitted = self.filter.admits(&event);
                if (admitted && theirs == limit) || scanned > SCAN_FACTOR * limit {
                    return self.send(Frame::Reset).await;
                }
                if admitted {
                    theirs += 1;
                }
                if !self.deliver(Arc::new(event)).await {
                    return false;
                }
            }
            match batch.next {
                Some(next) => cursor = Some(next),
                None => return true,
            }
        }
    }

    fn names(&self) -> Vec<&'static str> {
        self.filter.names.keys().copied().collect()
    }

    /// Sends `event` if the caller may see it and it has not been sent. `false`: the client has disconnected.
    async fn deliver(&mut self, event: Arc<StreamedEvent>) -> bool {
        if !self.filter.admits(&event) || !self.delivered.insert(event.id) {
            return true;
        }
        // Trần cứng: quên ID cũ nhất (cùng lắm gửi lại một event cũ - giao "ít nhất một lần"), không giữ mọi ID của một
        // đợt dày.
        forget_oldest(&mut self.delivered, DELIVERED_MAX);
        self.send(Frame::Event(event)).await
    }

    /// Queues `frame` for the client. While waiting for room (a slow client), the recheck still runs when due, and an
    /// event the new filter no longer admits is dropped. A client that takes no frame for
    /// [`StreamConfig::slow_client`] is cut off (see [`Frames`]): at most [`FRAME_BUFFER`] frames ever wait for one
    /// client. `false`: the stream must end.
    async fn send(&mut self, frame: Frame) -> bool {
        let give_up = tokio::time::Instant::now() + self.hub.0.config.slow_client;
        loop {
            tokio::select! {
                biased;
                // Client không đọc vẫn không giữ được kết nối quá đời của nó hay qua lúc máy chủ tắt.
                _ = self.closed.wait_for(|closed| *closed) => return false,
                () = tokio::time::sleep_until(self.deadline) => return false,
                () = tokio::time::sleep_until(give_up) => {
                    self.too_slow.store(true, std::sync::atomic::Ordering::Release);
                    // Bỏ ngay các khung đang chờ (giải phóng bộ nhớ) dù client không đọc nữa.
                    let mut queue = lock(&self.queue);
                    queue.close();
                    while queue.try_recv().is_ok() {}
                    drop(queue);
                    metrics::counter!("kernel_event_streams_too_slow_total").increment(1);
                    tracing::info!("event stream closed: the client did not read for too long");
                    return false;
                }
                () = tokio::time::sleep_until(self.recheck_due) => {}
                permit = self.sender.reserve() => {
                    return match permit {
                        Ok(permit) => {
                            permit.send(frame);
                            // Điểm quan sát: khung đã vào bộ đệm của kết nối (chưa chắc client đã đọc). Test chờ theo
                            // số này thay vì ngủ cố định.
                            metrics::counter!("kernel_event_stream_frames_queued_total").increment(1);
                            true
                        }
                        Err(_) => false,
                    };
                }
            }
            if !self.recheck_caller().await {
                return false;
            }
            if let Frame::Event(event) = &frame
                && !self.filter.admits(event)
            {
                return true;
            }
        }
    }
}

/// A backfill reads at most this many times its limit of rows (events of the names asked for, most of which the
/// caller may not see) before it gives up with `reset`.
const SCAN_FACTOR: usize = 5;

/// Rechecks that may fail in a row for a passing reason before the stream closes anyway.
pub(super) const MAX_TRANSIENT_FAILURES: u32 = 2;

/// A failure of the periodic recheck that comes from the server, not the caller (server or database trouble): the
/// stream stays open with what it was allowed, and the next recheck tries again — at most
/// [`MAX_TRANSIENT_FAILURES`] times in a row. A rate limit (`429`) is NOT passing: the caller can trigger it on
/// purpose (spending their API key's budget) to keep permissions that were removed, so it closes the stream like
/// `401` / `403`.
pub(super) fn transient(error: &crate::error::Error) -> bool {
    use crate::error::ErrorKind;
    matches!(error.kind(), ErrorKind::Internal | ErrorKind::Unavailable)
}

#[cfg(test)]
mod tests {
    use crate::error::Error;

    // Chỉ lỗi máy chủ / database (500, 503) giữ stream; 401, 403 và 429 (người gọi tự gây được bằng cách tiêu hết
    // hạn mức key, để giữ quyền đã bị gỡ) đóng.
    #[test]
    fn loi_tam_khong_dong_stream() {
        assert!(!super::transient(&Error::too_many_requests("rate_limited", "slow down")));
        assert!(super::transient(&Error::internal("database down")));
        assert!(super::transient(&Error::unavailable(
            "database_unavailable",
            "database not ready"
        )));
        assert!(!super::transient(&Error::unauthenticated("token_revoked", "revoked")));
        assert!(!super::transient(&Error::forbidden("permission_denied", "no")));
    }
}

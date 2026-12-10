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
    /// IDs sent recently -> their timestamps (de-duplication between backfill and live broadcast).
    pub(super) delivered: HashMap<Uuid, Timestamp>,
    /// The event the client reported through `Last-Event-ID`: the stream resumes after it.
    pub(super) resume_after: Option<Uuid>,
    /// Re-evaluates the caller every `recheck` interval.
    pub(super) recheck: Recheck,
    /// When the next recheck is due.
    pub(super) recheck_due: tokio::time::Instant,
    /// Rechecks that failed for a passing reason in a row (see [`transient`]).
    pub(super) recheck_failures: u32,
    pub(super) _ticket: Ticket,
    pub(super) _source: Attachment,
}

/// The receiving end of a stream: its frames in order, each event checked once more against the caller's current
/// filter when it leaves the buffer - a frame queued for a slow client before a recheck narrowed the filter (or
/// closed the stream) is not sent.
pub(crate) struct Frames {
    pub(super) receiver: mpsc::Receiver<Frame>,
    pub(super) current: Arc<Mutex<Option<Arc<StreamFilter>>>>,
}

impl Frames {
    /// The next frame to send; `None`: the stream has ended.
    pub(crate) async fn recv(&mut self) -> Option<Frame> {
        loop {
            let frame = self.receiver.recv().await?;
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
        self.backfill(at - grace(), Some(last), BACKFILL_MAX).await
    }

    /// After falling behind the live broadcast: reads the missed stretch - from the newest event heard (or when the
    /// connection subscribed) - with a small cap. `false`: the client has disconnected.
    async fn catch_up(&mut self) -> bool {
        let from = self.heard.and_then(time_of).unwrap_or(self.opened);
        // Lùi thêm một nhịp hỏi vòng: event commit trước khi kết nối nghe nhưng chưa tới lượt poller phát.
        let poll = SignedDuration::try_from(self.hub.0.config.poll).unwrap_or(SignedDuration::ZERO);
        self.backfill(from - grace() - poll, None, LAG_BACKFILL_MAX).await
    }

    /// Sends the events from time `from` on (except `after`); more than `limit` sends `reset` instead. `false`: the
    /// client has disconnected.
    async fn backfill(&mut self, from: Timestamp, after: Option<Uuid>, limit: usize) -> bool {
        let names = self.names();
        let window = Window {
            tenant: Some(self.filter.tenant),
            names: &names,
            from,
            after,
            recipient: self.filter.recipient(),
            limit: Some(limit),
        };
        let events = match self.hub.read(&self.database, &window).await {
            Ok(events) => events,
            Err(error) => {
                tracing::warn!(error = %error, "cannot read missed events for a stream");
                return self.send(Frame::Reset).await;
            }
        };
        if events.len() > limit {
            return self.send(Frame::Reset).await;
        }
        for event in events {
            if !self.deliver(Arc::new(event)).await {
                return false;
            }
        }
        true
    }

    fn names(&self) -> Vec<&'static str> {
        self.filter.names.keys().copied().collect()
    }

    /// Sends `event` if the caller may see it and it has not been sent. `false`: the client has disconnected.
    async fn deliver(&mut self, event: Arc<StreamedEvent>) -> bool {
        if !self.filter.admits(&event) || self.delivered.contains_key(&event.id) {
            return true;
        }
        let at = event.occurred_at;
        self.delivered.insert(event.id, at);
        if self.delivered.len() > 2 * BACKFILL_MAX {
            let keep_after = at - grace() - grace();
            self.delivered.retain(|_, seen| *seen >= keep_after);
        }
        self.send(Frame::Event(event)).await
    }

    /// Queues `frame` for the client. While waiting for room (a slow client), the recheck still runs when due, and an
    /// event the new filter no longer admits is dropped. `false`: the stream must end.
    async fn send(&mut self, frame: Frame) -> bool {
        loop {
            tokio::select! {
                biased;
                // Client không đọc vẫn không giữ được kết nối quá đời của nó hay qua lúc máy chủ tắt.
                _ = self.closed.wait_for(|closed| *closed) => return false,
                () = tokio::time::sleep_until(self.deadline) => return false,
                () = tokio::time::sleep_until(self.recheck_due) => {}
                permit = self.sender.reserve() => {
                    return match permit {
                        Ok(permit) => {
                            permit.send(frame);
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

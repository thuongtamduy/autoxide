//! An open stream connection of the [`StreamHub`](super::StreamHub): backfill, live delivery through the connection's
//! filter, and the periodic re-check of the caller (split out of `stream.rs` by responsibility, code moved only).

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
    pub(super) filter: StreamFilter,
    pub(super) live: broadcast::Receiver<Arc<StreamedEvent>>,
    pub(super) sender: mpsc::Sender<Frame>,
    /// IDs sent recently -> their timestamps (de-duplication between backfill and live broadcast).
    pub(super) delivered: HashMap<Uuid, Timestamp>,
    /// The last ID sent (or reported by the client through `Last-Event-ID`).
    pub(super) last: Option<Uuid>,
    /// Re-evaluates the caller every `recheck` interval (SSE); `None`: the owner does it (WebSocket session).
    pub(super) recheck: Option<Recheck>,
    pub(super) _ticket: Option<Ticket>,
    pub(super) _source: Attachment,
}

impl Connection {
    pub(super) async fn run(mut self) {
        let mut closed = self.hub.0.closed.subscribe();
        let deadline = tokio::time::sleep(LIFETIME);
        tokio::pin!(deadline);
        let every = self.hub.recheck();
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        if let Some(last) = self.last
            && !self.backfill(last).await
        {
            return;
        }
        loop {
            // `None`: tới lúc xét lại người gọi (làm SAU `select!`: kết quả của nhánh khác, như khoá đọc của `wait_for`,
            // không được giữ qua `await`).
            let received = tokio::select! {
                _ = closed.wait_for(|closed| *closed) => return,
                () = &mut deadline => return,
                () = self.sender.closed() => return,
                _ = tick.tick(), if self.recheck.is_some() => None,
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
                Ok(event) => self.deliver(event).await,
                // Tụt hậu: phần bị bỏ đọc bù thẳng từ database.
                Err(broadcast::error::RecvError::Lagged(_)) => match self.last {
                    Some(last) => self.backfill(last).await,
                    None => self.send(Frame::Reset).await,
                },
                Err(broadcast::error::RecvError::Closed) => false,
            };
            if !keep_going {
                return;
            }
        }
    }

    /// Re-evaluates the caller: the new filter replaces the old one. `false`: the stream must close.
    async fn recheck_caller(&mut self) -> bool {
        let Some(recheck) = self.recheck.as_mut() else { return true };
        match recheck().await {
            Ok(filter) => {
                self.filter = filter;
                true
            }
            Err(error) => {
                tracing::info!(
                    code = error.code(),
                    "event stream closed: the caller's credentials or permissions changed"
                );
                metrics::counter!("kernel_event_streams_rechecked_out_total").increment(1);
                false
            }
        }
    }

    /// Backfills from after `last` (looking back `GRACE`). `false`: the client has disconnected.
    async fn backfill(&mut self, last: Uuid) -> bool {
        let Some(at) = time_of(last) else {
            return self.send(Frame::Reset).await;
        };
        if at < Timestamp::now() - RETENTION {
            return self.send(Frame::Reset).await;
        }
        let names: Vec<&'static str> = self.filter.names.keys().copied().collect();
        let read = self
            .hub
            .read(&self.database, Some(self.filter.tenant), &names, at - grace(), Some(last))
            .await;
        let events = match read {
            Ok(events) => events,
            Err(error) => {
                tracing::warn!(error = %error, "cannot read missed events for a stream");
                return self.send(Frame::Reset).await;
            }
        };
        if events.len() > BACKFILL_MAX {
            return self.send(Frame::Reset).await;
        }
        for event in events {
            if !self.deliver(Arc::new(event)).await {
                return false;
            }
        }
        true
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
        self.last = Some(event.id);
        self.send(Frame::Event(event)).await
    }

    async fn send(&self, frame: Frame) -> bool {
        self.sender.send(frame).await.is_ok()
    }
}

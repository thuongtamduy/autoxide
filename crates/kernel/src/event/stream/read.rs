//! Reading streamable events from the modules' event tables (`<module>_events`): the hub's shared poll, the backfill
//! of one connection, and finding the event a client resumes after (split out of `stream.rs` by responsibility).

use sea_orm::sea_query::{Condition, SelectStatement};

use super::*;

/// Which events one read fetches.
pub(super) struct Window<'a> {
    /// Only this tenant's events; `None`: every tenant (the shared poll).
    pub tenant: Option<Uuid>,
    pub names: &'a [&'static str],
    /// Events whose ID is from this time on.
    pub from: Timestamp,
    /// Leave out this event (the one the client already has).
    pub after: Option<Uuid>,
    /// Events declared `to_recipient` only when addressed to this person - filtered in SQL by the indexed
    /// `recipient_user_id` column, so a backfill never reads the other inboxes of the tenant.
    pub recipient: Option<Uuid>,
}

/// What one round of the shared poll did on one database.
struct Round {
    /// Events broadcast.
    sent: usize,
    /// Highest event ID read so far (`None`: none yet).
    high: Option<Uuid>,
    /// Stopped at [`POLL_MAX`]: events are left to read.
    more: bool,
}

/// One batch of a read: at most [`PAGE`] events of each module's table, in ID order.
pub(super) struct Batch {
    pub events: Vec<StreamedEvent>,
    /// Where the next batch starts (after this ID); `None`: the window has no more events.
    pub next: Option<Uuid>,
}

const COLUMNS: [&str; 9] = [
    "tenant_id",
    "id",
    "name",
    "actor_user_id",
    "recipient_user_id",
    "actor_kind",
    "subject",
    "payload",
    "occurred_at",
];

impl StreamHub {
    /// One poll of every database that has listeners; broadcasts new events. `Ok(true)`: a database still has events
    /// to read (a burst larger than [`POLL_MAX`]) - poll again at once.
    ///
    /// Reads in batches (keyset on the ID, never all of a burst in memory) and stops one database after the batch that
    /// reaches [`POLL_MAX`] new events; the next call carries on after the highest ID read, so nothing is lost and no
    /// `reset` is needed. Each call also reads again the IDs from `GRACE` before the previous call's start up to that
    /// highest ID (the events committed late since), skipping those broadcast already. A database that cannot be read
    /// is skipped for this call (logged); the others are still read.
    pub(crate) async fn poll_once(&self) -> Result<bool, Error> {
        self.poll_at(Timestamp::now()).await
    }

    /// [`Self::poll_once`] with the round's start time given (tests simulate slow rounds with later times).
    pub(super) async fn poll_at(&self, started: Timestamp) -> Result<bool, Error> {
        let targets: Vec<(PlacementId, Database, Position)> = {
            let mut sources = lock(&self.0.sources);
            sources.retain(|_, source| source.listeners > 0);
            sources
                .iter()
                .map(|(placement, source)| (*placement, source.database.clone(), source.position))
                .collect()
        };
        let mut sent = 0;
        let mut more = false;
        for (placement, database, position) in targets {
            // Đồng hồ máy lùi (chỉnh giờ) thì sàn đọc lại tụt dưới mốc đã dọn `seen`: ID đã quên trong quãng đó được gửi
            // lại một lần. Cố ý không giữ mốc cũ: đồng hồ từng nhảy tới trước thì mốc cũ ở tương lai, sàn cao hơn mọi event
            // thật tới khi giờ đuổi kịp - event commit muộn lúc đó bị sót. Trùng thì client bỏ được, sót thì không.
            match self.poll_source(placement, &database, position, started).await {
                Ok(round) => {
                    sent += round.sent;
                    more |= round.more;
                    let mut sources = lock(&self.0.sources);
                    let Some(source) = sources.get_mut(&placement) else { continue };
                    source.position = Position { since: Some(started), high: round.high };
                    // Lượt sau chỉ đọc lại ID từ `started - GRACE` trở lên (phần trên `high` là event chưa phát): ID nhỏ
                    // hơn không bao giờ bị đọc lại, quên được. Sàn đọc lại và mốc dọn là CÙNG một giá trị - lệch nhau là
                    // phát trùng (đọc lại ID đã quên) hay giữ thừa.
                    source.seen = source.seen.split_off(&lowest_id_at(started - grace()));
                    // Trần cứng: hơn `SEEN_MAX` ID trong khoảng lượt sau đọc lại thì bỏ ID cũ nhất - ID bị quên được gửi
                    // lại mỗi lượt tới khi sàn vượt qua (giao "ít nhất một lần"; client bỏ trùng theo `id`), bộ nhớ không
                    // phình theo cả đợt.
                    forget_oldest(&mut source.seen, SEEN_MAX);
                }
                // Giữ nguyên vị trí: lượt sau đọc lại từ đó.
                Err(error) => {
                    tracing::warn!(error = %error, "cannot read events of one database for the event streams");
                    // Phần đã phát trước khi lỗi vẫn vào `seen`: giữ trần cả khi lỗi lặp lại.
                    if let Some(source) = lock(&self.0.sources).get_mut(&placement) {
                        forget_oldest(&mut source.seen, SEEN_MAX);
                    }
                }
            }
        }
        if sent > 0 {
            metrics::counter!("kernel_event_stream_events_total").increment(sent as u64);
        }
        Ok(more)
    }

    /// One round of the shared poll on one database.
    ///
    /// Reads, in ID order, from `GRACE` before the previous round's start (from just after `position.high` when that
    /// is earlier: a burst not read through yet) and broadcasts what was not broadcast yet. The IDs up to
    /// `position.high` are only read again (late commits); the cap [`POLL_MAX`] counts the new ones above it.
    async fn poll_source(
        &self,
        placement: PlacementId,
        database: &Database,
        position: Position,
        started: Timestamp,
    ) -> Result<Round, Error> {
        let names = self.all_names();
        let since = position.since.unwrap_or(started);
        let window = Window {
            tenant: None,
            names: &names,
            from: since - grace(),
            after: None,
            recipient: None,
        };
        // `high` là mốc "đã đọc tới đâu" (không phụ thuộc đồng hồ), nên lượt chậm hay nhanh đều không đọc lại phần đã
        // vượt ngoài khoảng `GRACE`. Mốc còn dưới sàn (đợt dài chưa đọc hết): đọc tiếp ngay sau nó, không bỏ sót.
        let mut cursor = position.high.filter(|high| *high < lowest_id_at(window.from));
        // Event "mới" (tính vào trần) là ID trên `high`; phần dưới chỉ là đọc lại, không tính - dừng giữa phần đọc lại
        // thì lượt chậm sau đó đọc lại từ con trỏ ID đã quên (phát trùng) hay nhảy qua phần chưa đọc (sót). `high` ở
        // tương lai (máy chủ ghi event có đồng hồ chạy nhanh) thì event tới lúc đó không tính vào trần: chấp nhận, vì
        // `GRACE` vốn giả định đồng hồ các máy chủ lệch ít hơn `GRACE`, nên phần đó chỉ là event của vài giây.
        let mut round = Round { sent: 0, high: position.high, more: false };
        let mut new = 0;
        loop {
            let batch = self.read_batch(database, &window, cursor).await?;
            new += batch
                .events
                .iter()
                .filter(|event| position.high.is_none_or(|high| event.id > high))
                .count();
            if let Some(last) = batch.events.last() {
                round.high = Some(round.high.map_or(last.id, |high| Ord::max(high, last.id)));
            }
            round.sent += self.broadcast(placement, batch.events);
            match batch.next {
                None => return Ok(round),
                Some(next) => cursor = Some(next),
            }
            if new >= POLL_MAX {
                round.more = true;
                return Ok(round);
            }
        }
    }

    /// Broadcasts the `events` of `placement` not broadcast yet; the number sent.
    fn broadcast(&self, placement: PlacementId, events: Vec<StreamedEvent>) -> usize {
        let mut sources = lock(&self.0.sources);
        let Some(source) = sources.get_mut(&placement) else { return 0 };
        let mut sent = 0;
        for event in events {
            if source.seen.insert(event.id) {
                // Không ai nghe thì `send` báo lỗi: bỏ qua.
                let _ = self.0.sender.send(Arc::new(event));
                sent += 1;
            }
        }
        sent
    }

    pub(super) fn all_names(&self) -> Vec<&'static str> {
        self.0.events.keys().copied().collect()
    }

    /// The next batch of the streamable events in `window` after `cursor` (from the window's start when `None`), in ID
    /// order: at most [`PAGE`] events of each module's table, never the whole window in memory.
    ///
    /// Each table is read on its own (keyset on the ID); the batch keeps only the events up to the smallest last ID of
    /// the tables that had more, so the next batch, starting after it, misses no event of any table and the events
    /// still come in ID order across tables. Rows past that point are read again by the next batch.
    pub(super) async fn read_batch(
        &self,
        database: &Database,
        window: &Window<'_>,
        cursor: Option<Uuid>,
    ) -> Result<Batch, Error> {
        let floor = lowest_id_at(window.from);
        let mut events = Vec::new();
        // ID cuối nhỏ nhất của các bảng còn dòng chưa đọc: lô dừng ở đó.
        let mut boundary: Option<Uuid> = None;
        for (module, names) in self.by_module(window.names) {
            let mut select = self.select(module, &names, window.tenant);
            select.cond_where(self.recipient_condition(&names, window.recipient));
            match cursor {
                Some(cursor) => select.and_where(Expr::col(Alias::new("id")).gt(cursor)),
                None => select.and_where(Expr::col(Alias::new("id")).gte(floor)),
            };
            if let Some(after) = window.after {
                select.and_where(Expr::col(Alias::new("id")).ne(after));
            }
            select.order_by(Alias::new("id"), Order::Asc).limit(PAGE);
            // Kết nối thấy mọi dòng đã commit (bản sao đọc có thể trễ) nhưng KHÔNG lấy từ pool ghi: đọc bù của nhiều
            // client cùng lúc không chiếm kết nối ghi (SQLite chỉ có một), không chặn lệnh ghi của cả máy chủ.
            let rows = database.fresh_connection().query_all(&select).await?;
            let full = rows.len() as u64 >= PAGE;
            let mut last = None;
            for row in rows {
                let event = self.streamed(&row)?;
                last = Some(event.id);
                events.push(event);
            }
            if full && let Some(last) = last {
                boundary = Some(boundary.map_or(last, |boundary| Ord::min(boundary, last)));
            }
        }
        if let Some(boundary) = boundary {
            events.retain(|event| event.id <= boundary);
        }
        events.sort_by_key(|event| event.id);
        Ok(Batch { events, next: boundary })
    }

    /// Event `id` of `tenant`, when it is one of `names` (the event a client resumes after).
    pub(super) async fn find(
        &self,
        database: &Database,
        tenant: Uuid,
        names: &[&'static str],
        id: Uuid,
    ) -> Result<Option<StreamedEvent>, Error> {
        for (module, names) in self.by_module(names) {
            let mut select = self.select(module, &names, Some(tenant));
            select.and_where(Expr::col(Alias::new("id")).eq(id));
            if let Some(row) = database.fresh_connection().query_one(&select).await? {
                return Ok(Some(self.streamed(&row)?));
            }
        }
        Ok(None)
    }

    /// `names` grouped by the module whose table holds them.
    fn by_module(&self, names: &[&'static str]) -> BTreeMap<&'static str, Vec<&'static str>> {
        let mut by_module: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();
        for name in names {
            if let Some((module, _)) = self.0.events.get(name) {
                by_module.entry(*module).or_default().push(*name);
            }
        }
        by_module
    }

    /// The rows of events `names` in `module`'s table (of `tenant` when given).
    fn select(
        &self,
        module: &'static str,
        names: &[&'static str],
        tenant: Option<Uuid>,
    ) -> SelectStatement {
        let mut select = Query::select();
        select
            .columns(COLUMNS)
            .from(Alias::new(table_name(module)))
            .and_where(Expr::col(Alias::new("name")).is_in(names.iter().copied()));
        if let Some(tenant) = tenant {
            select.and_where(Expr::col(Alias::new("tenant_id")).eq(tenant));
        }
        select
    }

    /// With `recipient`: the events of `names` declared `to_recipient` only when addressed to that person, the others
    /// all. Without: every event of `names`.
    fn recipient_condition(&self, names: &[&'static str], recipient: Option<Uuid>) -> Condition {
        let (theirs, others): (Vec<&'static str>, Vec<&'static str>) =
            names.iter().partition(|name| self.is_for_recipient(name));
        let Some(recipient) = recipient else { return Condition::all() };
        if theirs.is_empty() {
            return Condition::all();
        }
        let mine = Condition::all()
            .add(Expr::col(Alias::new("name")).is_in(theirs))
            .add(Expr::col(Alias::new("recipient_user_id")).eq(recipient));
        let mut condition = Condition::any().add(mine);
        if !others.is_empty() {
            condition = condition.add(Expr::col(Alias::new("name")).is_in(others));
        }
        condition
    }

    fn is_for_recipient(&self, name: &str) -> bool {
        matches!(self.0.events.get(name), Some((_, Access::Recipient)))
    }

    /// One event row as sent through the stream. An event declared `to_recipient` reaches only its `recipient`,
    /// whatever `audience` the payload holds; an event declared `about_unit` carries its node.
    fn streamed(&self, row: &sea_orm::QueryResult) -> Result<StreamedEvent, Error> {
        let name: String = row.try_get("", "name")?;
        let payload: String = row.try_get("", "payload")?;
        let actor_user_id: Option<Uuid> = row.try_get("", "actor_user_id")?;
        let actor_kind: Option<String> = row.try_get("", "actor_kind")?;
        let mut payload: serde_json::Value =
            serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null);
        let access = self.0.events.get(name.as_str()).map(|(_, access)| *access);
        // Nút của event chỉ đọc ở event khai `about_unit` (như `Delivered::org_id`): event khác có thể có trường
        // `org_id` mang nghĩa khác, không được coi là "event thuộc nút đó".
        let org_id = match access {
            Some(Access::Permission { unit: true, .. }) => super::super::unit_of(&payload),
            _ => None,
        };
        let audience = if access == Some(Access::Recipient) {
            // Người nhận duy nhất là `recipient`; trường `audience` lỡ có trong payload không mở thêm người nhận nào
            // (và không gửi ra). Cột `recipient_user_id` (Outbox chép từ payload) và payload phải nêu CÙNG một người:
            // dòng có cột NULL (ghi khi event chưa khai `to_recipient`, hay chèn không qua Outbox) hay hai bên vênh
            // nhau thì không ai nhận - phát trực tiếp lẫn đọc bù (đọc bù lọc theo cột) xử như nhau, không lộ tin.
            let column: Option<Uuid> = row.try_get("", "recipient_user_id")?;
            let recipient =
                super::super::outbox::recipient_of(&payload).filter(|named| column == Some(*named));
            if let Some(object) = payload.as_object_mut() {
                object.remove("recipient");
                object.remove("audience");
            }
            recipient.into_iter().collect()
        } else {
            // `audience` chỉ để lọc: không gửi danh sách người nhận ra client. Chỉ event khai `to_audience` mới mở thêm
            // người nhận; trường `audience` lỡ có trong payload của event khác chỉ bị bỏ.
            let named = payload
                .as_object_mut()
                .and_then(|object| object.remove("audience"))
                .and_then(|value| serde_json::from_value::<Vec<Uuid>>(value).ok())
                .unwrap_or_default();
            match access {
                Some(Access::Permission { audience: true, .. }) => named,
                _ => Vec::new(),
            }
        };
        Ok(StreamedEvent {
            id: row.try_get("", "id")?,
            name,
            occurred_at: row.try_get("", "occurred_at")?,
            subject: row.try_get("", "subject")?,
            actor_kind: actor_kind.unwrap_or_else(|| {
                if actor_user_id.is_some() { "user" } else { "system" }.to_owned()
            }),
            payload,
            tenant_id: row.try_get("", "tenant_id")?,
            actor_user_id,
            org_id,
            audience,
        })
    }
}

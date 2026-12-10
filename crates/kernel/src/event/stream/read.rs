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
    /// Stops once more than this many events were read (the caller then sends `reset`); `None`: reads everything.
    pub limit: Option<usize>,
}

const COLUMNS: [&str; 8] =
    ["tenant_id", "id", "name", "actor_user_id", "actor_kind", "subject", "payload", "occurred_at"];

impl StreamHub {
    /// One poll of every database that has listeners; broadcasts new events.
    ///
    /// Reads everything new (no cap): stopping early while still moving the starting point forward would lose the
    /// rest of a burst for every connection, with no `reset` to tell them. A burst costs one larger read; connections
    /// that fall behind the broadcast backfill (with a small cap) or get `reset`.
    pub(crate) async fn poll_once(&self) -> Result<usize, Error> {
        let targets: Vec<(PlacementId, Database, Option<Timestamp>)> = {
            let mut sources = lock(&self.0.sources);
            sources.retain(|_, source| source.listeners > 0);
            sources
                .iter()
                .map(|(placement, source)| (*placement, source.database.clone(), source.since))
                .collect()
        };
        let names = self.all_names();
        let mut sent = 0;
        for (placement, database, since) in targets {
            let started = Timestamp::now();
            let window = Window {
                tenant: None,
                names: &names,
                from: since.unwrap_or(started) - grace(),
                after: None,
                recipient: None,
                limit: None,
            };
            let events = self.read(&database, &window).await?;
            let mut sources = lock(&self.0.sources);
            let Some(source) = sources.get_mut(&placement) else { continue };
            for event in events {
                if source.seen.insert(event.id, event.occurred_at).is_none() {
                    // Không ai nghe thì `send` báo lỗi: bỏ qua.
                    let _ = self.0.sender.send(Arc::new(event));
                    sent += 1;
                }
            }
            source.since = Some(started);
            let keep_after = started - grace();
            source.seen.retain(|_, at| *at >= keep_after);
        }
        if sent > 0 {
            metrics::counter!("kernel_event_stream_events_total").increment(sent as u64);
        }
        Ok(sent)
    }

    fn all_names(&self) -> Vec<&'static str> {
        self.0.events.keys().copied().collect()
    }

    /// The streamable events in `window`, in ID order. With a `limit`, at most `limit` + 1 events (more means "too
    /// many": the caller sends `reset`).
    pub(super) async fn read(
        &self,
        database: &Database,
        window: &Window<'_>,
    ) -> Result<Vec<StreamedEvent>, Error> {
        let floor = lowest_id_at(window.from);
        let mut all = Vec::new();
        for (module, names) in self.by_module(window.names) {
            let mut cursor: Option<Uuid> = None;
            loop {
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
                let count = rows.len();
                for row in rows {
                    let event = self.streamed(&row)?;
                    cursor = Some(event.id);
                    all.push(event);
                }
                if window.limit.is_some_and(|limit| all.len() > limit) {
                    return Ok(all);
                }
                if (count as u64) < PAGE {
                    break;
                }
            }
        }
        all.sort_by_key(|event| event.id);
        Ok(all)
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
            // (và không gửi ra). Dòng không nêu được người nhận (Outbox đã chặn lúc ghi) thì không ai nhận.
            let recipient = super::super::outbox::recipient_of(&payload);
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

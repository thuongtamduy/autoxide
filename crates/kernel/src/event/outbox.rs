//! Records an event into the module's event table, inside the caller's transaction.

use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, OnConflict, Query, SimpleExpr};
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

use super::{Actor, Event, table_name};
use crate::error::Error;
use crate::tenancy::{TenantContext, TenantId};

/// An event ready to be written: checked against its declaration, its id, time and origin taken when it happened.
/// The kernel carries one in a job when the tenant's event table is in another database than the change
/// (`tenancy::control_events`); everyone else goes through [`Outbox::record`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct PreparedEvent {
    pub(crate) tenant_id: Uuid,
    id: Uuid,
    name: String,
    actor_user_id: Option<Uuid>,
    actor_api_key_id: Option<Uuid>,
    actor_kind: String,
    actor_access: String,
    actor_access_id: Option<Uuid>,
    via_mcp: bool,
    recipient: Option<Uuid>,
    subject: Option<String>,
    payload: String,
    occurred_at: Timestamp,
    origin: Option<PreparedOrigin>,
    traceparent: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PreparedOrigin {
    request_id: String,
    client_ip: Option<String>,
    client_port: Option<i32>,
}

/// Where a module records its events. Obtained with `StartContext::kernel::<Outbox>()` at
/// startup; cheap to clone.
#[derive(Debug, Clone)]
pub struct Outbox {
    module: &'static str,
    table: Arc<str>,
    /// Wakes the dispatcher when a new event arrives, instead of waiting for the next polling turn.
    wake: Arc<Notify>,
    /// Events of the module declared `EventInfo::about_unit`: their payload must state `org_id`.
    unit_events: Arc<[&'static str]>,
    /// Events of the module declared `EventInfo::of`: (name, Rust type of the payload).
    payload_types: Arc<[(&'static str, &'static str)]>,
    /// Events of the module declared `EventInfo::to_recipient`: their payload must name its `recipient`.
    recipient_events: Arc<[&'static str]>,
}

impl Outbox {
    pub(crate) fn with_wake(module: &'static str, wake: Arc<Notify>) -> Self {
        Outbox {
            module,
            table: table_name(module).into(),
            wake,
            unit_events: Arc::new([]),
            payload_types: Arc::new([]),
            recipient_events: Arc::new([]),
        }
    }

    // Danh sách event "theo đơn vị" của module (lấy từ danh mục event lúc khởi động): `insert` từ chối payload
    // thiếu `org_id` của các event này. Cùng lúc đó: kiểu payload đã khai (`EventInfo::of`) — `insert` từ chối ghi
    // event đó bằng kiểu khác; và event "chỉ tới người nhận" (`EventInfo::to_recipient`) — `insert` từ chối payload
    // thiếu `recipient`. `standalone` (test của module) kiểm cùng ba luật từ danh sách event truyền vào.
    pub(crate) fn checking(
        mut self,
        unit_events: Arc<[&'static str]>,
        payload_types: Arc<[(&'static str, &'static str)]>,
        recipient_events: Arc<[&'static str]>,
    ) -> Self {
        self.unit_events = unit_events;
        self.payload_types = payload_types;
        self.recipient_events = recipient_events;
        self
    }

    /// A standalone `Outbox`, not connected to the program's dispatcher - for a module's tests. `events` are the
    /// events the module declares in `Manifest::events`: like in the real program, recording an event declared
    /// [`EventInfo::about_unit`](super::EventInfo::about_unit) whose payload states no `org_id`, or an event declared
    /// with [`EventInfo::of`](super::EventInfo::of) with another payload type, fails. In the real program, obtain it
    /// with `StartContext::kernel::<Outbox>()`.
    pub fn standalone(
        module: &'static str,
        events: impl IntoIterator<Item = super::EventInfo>,
    ) -> Self {
        let events: Vec<super::EventInfo> = events.into_iter().collect();
        let unit_events = events
            .iter()
            .filter(|event| event.scope() == Some(super::EventScope::Unit))
            .map(|event| event.name())
            .collect();
        let payload_types = events
            .iter()
            .filter_map(|event| event.payload_type_name().map(|kind| (event.name(), kind)))
            .collect();
        let recipient_events = events
            .iter()
            .filter(|event| event.is_for_recipient())
            .map(|event| event.name())
            .collect();
        Outbox::with_wake(module, Arc::new(Notify::new())).checking(
            unit_events,
            payload_types,
            recipient_events,
        )
    }

    // Outbox của kernel ngoài chương trình đang chạy (job, ghi nhận đọc dữ liệu nhạy cảm): event của kernel không
    // có loại "theo đơn vị", nên không cần danh sách để kiểm.
    pub(crate) fn of_kernel() -> Self {
        Outbox::with_wake(crate::builtin::NAME, Arc::new(Notify::new()))
    }

    /// Records `event` of tenant `tenant` caused by `actor`, about the record `subject` (in the form
    /// `<kind>:<id>`, if any). Call it with the transaction that writes the change: the event exists only
    /// when the transaction commits.
    ///
    /// Inside an HTTP request (REST, GraphQL, MCP) the event also records where the request came from
    /// ([`Delivered::origin`](super::Delivered::origin)): its id, the client's address and source port.
    pub async fn record<C, E>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        actor: Actor,
        subject: Option<String>,
        event: &E,
    ) -> Result<(), Error>
    where
        C: crate::db::Executor,
        E: Event,
    {
        self.insert(connection, tenant, actor, subject, event, None).await
    }

    /// Like [`record`](Self::record) with a fixed event `id`: if an event with that id already exists, nothing
    /// is written. For an event written in its own transaction after the change (another database), so that
    /// calling again after a failed write records it exactly once.
    //
    // Chỉ kernel dùng (bản xuất dữ liệu ghi event vào database của khách, khác database điều khiển): `id` dựng
    // xác định từ bản ghi đã đổi, nên lần gọi lại ghi bù event bị mất mà không sinh bản trùng.
    pub(crate) async fn record_once<C, E>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        actor: Actor,
        subject: Option<String>,
        event: &E,
        id: Uuid,
    ) -> Result<(), Error>
    where
        C: crate::db::Executor,
        E: Event,
    {
        self.insert(connection, tenant, actor, subject, event, Some(id)).await
    }

    async fn insert<C, E>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        actor: Actor,
        subject: Option<String>,
        event: &E,
        fixed: Option<Uuid>,
    ) -> Result<(), Error>
    where
        C: crate::db::Executor,
        E: Event,
    {
        let once = fixed.is_some();
        let event = self.prepare(tenant.id(), actor, subject, event, fixed)?;
        self.write(connection, event, once).await
    }

    /// `event` checked against its declaration and ready for [`write`](Self::write), as of now and of the request
    /// being handled. Touches no database.
    pub(crate) fn prepare<E: Event>(
        &self,
        tenant: TenantId,
        actor: Actor,
        subject: Option<String>,
        event: &E,
        fixed: Option<Uuid>,
    ) -> Result<PreparedEvent, Error> {
        // Lỗi của người viết module, không phải của người dùng: báo to để sửa sớm.
        if E::NAME.split_once('.').map(|(module, _)| module) != Some(self.module) {
            return Err(Error::internal(format!(
                "module `{}` cannot record event `{}`: events of a module start with `{}.`",
                self.module,
                E::NAME,
                self.module
            )));
        }
        // Lỗi của người viết module như trên: event khai kiểu payload (`EventInfo::of`) mà ghi bằng kiểu khác thì
        // schema trong hợp đồng (`docs/events.json`) không còn tả thứ thật sự gửi đi.
        if let Some((_, declared)) = self.payload_types.iter().find(|(name, _)| *name == E::NAME)
            && *declared != std::any::type_name::<E>()
        {
            return Err(Error::internal(format!(
                "event `{}` is declared with the payload type `{declared}` but recorded with `{}`",
                E::NAME,
                std::any::type_name::<E>()
            )));
        }
        let payload = serde_json::to_string(event).map_err(Error::internal)?;
        // Lỗi của người viết module như trên: event khai `about_unit` mà payload không nêu `org_id` thì luật
        // tự động hoá của nút con không bao giờ thấy nó. Báo ngay ở lần ghi (test bắt được) thay vì im lặng.
        if self.unit_events.contains(&E::NAME)
            && !serde_json::from_str(&payload).is_ok_and(|value| states_org(&value))
        {
            return Err(Error::internal(format!(
                "event `{}` is declared `about_unit` but its payload states no `org_id` (at the top, in `after` \
                 or in `before`)",
                E::NAME
            )));
        }
        // Như trên: event chỉ tới người nhận mà payload không nêu `recipient` thì luồng không gửi được cho ai. Người
        // nhận chép vào cột riêng (có index) để luồng đọc tin của một người không phải quét payload của cả khách.
        let recipient = if self.recipient_events.contains(&E::NAME) {
            let recipient = serde_json::from_str::<serde_json::Value>(&payload)
                .ok()
                .and_then(|value| recipient_of(&value));
            if recipient.is_none() {
                return Err(Error::internal(format!(
                    "event `{}` is declared `to_recipient` but its payload names no `recipient` (a user id)",
                    E::NAME
                )));
            }
            recipient
        } else {
            None
        };
        Ok(PreparedEvent {
            tenant_id: tenant.as_uuid(),
            id: fixed.unwrap_or_else(Uuid::now_v7),
            name: E::NAME.to_owned(),
            actor_user_id: actor.user_id,
            actor_api_key_id: actor.api_key_id,
            actor_kind: actor.kind().to_owned(),
            actor_access: actor.access.as_str().to_owned(),
            actor_access_id: actor.access.id(),
            via_mcp: actor.via_mcp,
            recipient,
            subject,
            payload,
            occurred_at: Timestamp::now(),
            // Nguồn request (id, IP, cổng) do lớp HTTP đặt cho request đang xử lý; ngoài request (job, CLI, handler
            // của event khác) thì bỏ trống.
            origin: super::origin::current().map(|origin| PreparedOrigin {
                request_id: origin.request_id,
                client_ip: origin.client_ip.map(|ip| ip.to_string()),
                client_port: origin.client_port.map(i32::from),
            }),
            // Trace của request ghi event: lần giao nối span vào đó.
            traceparent: crate::telemetry::current_traceparent(),
        })
    }

    /// Writes `event` to the table of the database `connection` is on; `once`: nothing when an event with its id is
    /// already there.
    pub(crate) async fn write<C: crate::db::Executor>(
        &self,
        connection: &C,
        event: PreparedEvent,
        once: bool,
    ) -> Result<(), Error> {
        let connection = &crate::db::Via::of(connection);
        let mut columns = vec![
            Alias::new("tenant_id"),
            Alias::new("id"),
            Alias::new("name"),
            Alias::new("actor_user_id"),
            Alias::new("recipient_user_id"),
            Alias::new("actor_api_key_id"),
            Alias::new("actor_kind"),
            Alias::new("actor_access"),
            Alias::new("actor_access_id"),
            Alias::new("subject"),
            Alias::new("payload"),
            Alias::new("occurred_at"),
            Alias::new("attempts"),
            Alias::new("next_attempt_at"),
        ];
        let mut values: Vec<SimpleExpr> = vec![
            event.tenant_id.into(),
            event.id.into(),
            event.name.into(),
            event.actor_user_id.into(),
            event.recipient.into(),
            event.actor_api_key_id.into(),
            event.actor_kind.into(),
            event.actor_access.into(),
            event.actor_access_id.into(),
            event.subject.into(),
            event.payload.into(),
            event.occurred_at.into(),
            0i32.into(),
            event.occurred_at.into(),
        ];
        // Bảng chưa có cột nguồn (bước nâng cấp `h0002`): bỏ qua.
        if super::origin::carries_origin(&self.table)
            && let Some(origin) = event.origin
        {
            columns.extend(super::migration::ORIGIN_COLUMN_NAMES.map(Alias::new));
            values.push(origin.request_id.into());
            values.push(origin.client_ip.into());
            values.push(origin.client_port.into());
        }
        // Chỉ nêu cột khi có dấu (NULL là không), nên lệnh ngoài MCP không tốn thêm gì. Bảng chưa có cột (`h0004`): bỏ qua.
        if event.via_mcp && super::origin::carries_via_mcp(&self.table) {
            columns.push(Alias::new(super::migration::VIA_MCP));
            values.push(true.into());
        }
        // Bảng chưa có cột trace: bỏ qua.
        if crate::telemetry::carries_trace(&self.table)
            && let Some(traceparent) = event.traceparent
        {
            columns.push(Alias::new(crate::telemetry::TRACEPARENT));
            values.push(traceparent.into());
        }
        let mut insert = Query::insert();
        insert
            .into_table(Alias::new(&*self.table))
            .columns(columns)
            .values(values)
            .map_err(|error| Error::internal(format!("event insert: {error}")))?;
        if once {
            insert.on_conflict(OnConflict::column(Alias::new("id")).do_nothing().to_owned());
        }
        connection.execute(&insert).await?;
        // Đánh thức sớm; nếu bộ phát thức dậy trước khi transaction commit, nó sẽ thấy
        // event ở lượt hỏi kế tiếp.
        self.wake.notify_one();
        Ok(())
    }
}

/// The user named by the top-level `recipient` field of `payload` (a UUID), if any.
pub(crate) fn recipient_of(payload: &serde_json::Value) -> Option<Uuid> {
    payload.get("recipient")?.as_str()?.parse().ok()
}

/// Whether `payload` states an organization unit the way `Delivered::org_id` reads it: an `org_id` field (a UUID,
/// or `null` for a record of no unit) at the top, in `after` or in `before`.
fn states_org(payload: &serde_json::Value) -> bool {
    ["/org_id", "/after/org_id", "/before/org_id"].iter().any(|pointer| {
        payload.pointer(pointer).is_some_and(|value| {
            value.is_null() || value.as_str().is_some_and(|raw| raw.parse::<Uuid>().is_ok())
        })
    })
}

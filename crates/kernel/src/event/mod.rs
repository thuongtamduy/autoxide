//! Events: side effects of a change (audit, notifications...) travel through events, following the
//! "transactional outbox" pattern.
//!
//! 1. A module declares the events it emits through `Manifest::events` and creates the `<module>_events`
//!    table in its migration ([`helper_tables`](crate::migration::helper_tables) with `HelperTable::Events`).
//! 2. In the SAME transaction as the data change, the module records the event with
//!    [`Outbox::record`]. If the transaction fails the event does not exist either; once committed it
//!    certainly exists - never "changed the data but forgot to notify", nor "notified but the data
//!    did not change".
//! 3. After the commit, the kernel's [`Dispatcher`] reads the event tables and delivers them to the
//!    modules that subscribed (`StartContext::subscribe`), one module after another. A failing module does not
//!    hold up the others: it alone is retried with backoff, and after [`MAX_ATTEMPTS`] attempts its delivery
//!    is marked failed and logged.
//!
//! Delivery is **at-least-once**: a receiver must tolerate receiving the same event again
//! (compared by `id`), because the server may shut down in the middle of delivery.
//!
//! Delivery is **not ordered**, not even for one record of one module: a receiver must not rely on an event arriving
//! after an earlier one. A failed delivery is retried alone, later, while the events after it go on; several
//! processes deliver at once; ids are taken when the event is recorded, not when its transaction commits; and events
//! of different modules live in different tables. To act on the latest state, compare `occurred_at` (or a version the
//! payload carries) with what the receiver already stored, or read the record again.

// Danh mục event: hạng thử nghiệm (`crate::unstable::event`).
mod actor;
pub(crate) mod catalog;
pub(crate) mod catch_ups;
pub(crate) mod deliveries;
// Bộ phát event và luồng SSE: hạng thử nghiệm (`crate::unstable::event`), chỉ binary chạy.
pub(crate) mod dispatcher;
pub(crate) mod migration;
pub(crate) mod origin;
mod outbox;
pub(crate) mod stream;
mod subscription;

use crate::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::tenancy::TenantContext;

pub use actor::Actor;
pub(crate) use catalog::EventCatalog;
pub(crate) use dispatcher::{Dispatcher, MAX_ATTEMPTS};
pub use origin::RequestOrigin;
pub use outbox::Outbox;
pub(crate) use stream::StreamHub;
pub use subscription::{EventHandler, Subscription};

/// A kind of event, declared by the module that emits it.
///
/// ```
/// use autoxide_kernel::event::EventInfo;
///
/// pub const NOTE_CREATED: EventInfo = EventInfo::new("notes.note_created", "A note was created.");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EventInfo {
    name: &'static str,
    description: &'static str,
    /// Activity sentence and the permission needed to see it.
    activity: Option<(&'static str, crate::access::Permission)>,
    /// Permission needed to receive this event through the SSE stream; `None`: not streamed.
    stream: Option<crate::access::Permission>,
    /// The event also reaches the people named in the payload's `audience` field.
    audience: bool,
    /// Whether the event is about data of one organization unit; `None`: not declared.
    scope: Option<EventScope>,
    /// Deprecated since `(date, successor event)`: still published, receivers should move to the successor.
    deprecated: Option<(&'static str, &'static str)>,
    /// The Rust type of the payload, when declared with [`EventInfo::of`].
    payload: Option<PayloadType>,
    /// The payload carries personal data: reading it also needs this permission (`<module>.read_personal`).
    personal: Option<crate::access::Permission>,
    /// Meant for one person only (the payload's `recipient`): streamed to them alone, never handed to subscribers
    /// of every event.
    recipient: bool,
    /// Payload fields (dotted paths) a long-term store keeps only as a hash.
    hashed: &'static [&'static str],
    /// Who sees this event in the activity of a record: holders of one of these; `None`: whoever reads the record.
    activity_only_for: Option<&'static [crate::access::Permission]>,
}

// Kiểu payload của một event, giữ dạng con trỏ hàm vì `EventInfo` là hằng (`const`) dựng lúc biên dịch: chưa gọi được
// hàm sinh schema lúc đó, chỉ cất địa chỉ của nó. So sánh / thứ tự theo tên kiểu (con trỏ hàm không so được ổn định).
#[derive(Clone, Copy)]
struct PayloadType {
    schema: fn() -> serde_json::Value,
    type_name: fn() -> &'static str,
}

impl PartialEq for PayloadType {
    fn eq(&self, other: &Self) -> bool {
        (self.type_name)() == (other.type_name)()
    }
}

impl Eq for PayloadType {}

impl PartialOrd for PayloadType {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PayloadType {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.type_name)().cmp((other.type_name)())
    }
}

impl std::fmt::Debug for PayloadType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str((self.type_name)())
    }
}

/// What an event is about, as declared with [`EventInfo::about_unit`] or [`EventInfo::about_tenant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum EventScope {
    /// Data of one organization unit: the payload states `org_id` (see [`Delivered::org_id`]).
    Unit,
    /// The whole tenant: the payload has no `org_id`.
    Tenant,
}

impl EventInfo {
    /// `name`: `<module>.<action>` (lowercase, digits, `_`). `description`: an English sentence.
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        EventInfo {
            name,
            description,
            activity: None,
            stream: None,
            audience: false,
            scope: None,
            deprecated: None,
            payload: None,
            personal: None,
            recipient: false,
            hashed: &[],
            activity_only_for: None,
        }
    }

    /// The event whose payload is the type `E`: named `E::NAME`, with the JSON Schema of `E` as its payload contract
    /// (`docs/events.json`; `cargo xtask api-diff` compares it between releases). The module's outbox (from
    /// `StartContext`) refuses to record this event with a payload of another type, so the declared shape and the
    /// recorded one cannot drift apart. A snapshot of a changed record is usually [`Change<T>`]. Events of official
    /// modules must be declared this way.
    ///
    /// ```
    /// use autoxide_kernel::event::{Change, Event, EventInfo};
    /// use autoxide_kernel::http::Schema;
    /// use serde::Serialize;
    ///
    /// /// What a note looked like.
    /// #[derive(Serialize, Schema)]
    /// struct NoteSnapshot {
    ///     title: String,
    /// }
    ///
    /// /// A note was created: `after` is the note.
    /// #[derive(Serialize, Schema)]
    /// struct NoteCreated(Change<NoteSnapshot>);
    ///
    /// impl Event for NoteCreated {
    ///     const NAME: &'static str = "notes.note_created";
    /// }
    ///
    /// const NOTE_CREATED: EventInfo = EventInfo::of::<NoteCreated>("A note was created.");
    /// assert_eq!(NOTE_CREATED.name(), "notes.note_created");
    /// assert!(NOTE_CREATED.payload_schema().is_some());
    /// ```
    pub const fn of<E: Event + crate::http::Schema>(description: &'static str) -> Self {
        let payload =
            PayloadType { schema: payload_schema::<E>, type_name: std::any::type_name::<E> };
        EventInfo { payload: Some(payload), ..Self::new(E::NAME, description) }
    }

    /// The JSON Schema of the payload (a standalone document: child types under `$defs`), when the event is declared
    /// with [`of`](Self::of); `None` for an event declared with [`new`](Self::new), whose payload has no contract.
    pub fn payload_schema(&self) -> Option<serde_json::Value> {
        self.payload.map(|payload| (payload.schema)())
    }

    // Tên kiểu Rust của payload đã khai (để `Outbox` so với kiểu được ghi).
    pub(crate) fn payload_type_name(&self) -> Option<&'static str> {
        self.payload.map(|payload| (payload.type_name)())
    }

    /// The event is about data of one organization unit: its payload states the unit as `org_id` - at the top,
    /// in `after` or in `before` (read by [`Delivered::org_id`]); `null` when the record belongs to no unit.
    /// Rules limited to a branch (e.g. automations of a child unit) see the event only through this field.
    /// [`Outbox::record`] refuses such an event whose payload does not state `org_id`.
    pub const fn about_unit(mut self) -> Self {
        self.scope = Some(EventScope::Unit);
        self
    }

    /// The event concerns the whole tenant, not one organization unit (e.g. a user account): it
    /// carries no `org_id`, and only tenant-wide consumers see it.
    pub const fn about_tenant(mut self) -> Self {
        self.scope = Some(EventScope::Tenant);
        self
    }

    /// What the event is about, when declared with [`about_unit`](Self::about_unit) or
    /// [`about_tenant`](Self::about_tenant).
    pub fn scope(&self) -> Option<EventScope> {
        self.scope
    }

    /// This event appears in "recent activity" (`GET /api/v1/audit/activity`) with the English
    /// sentence `sentence` (translated through the module's `text:`): `{actor}` is the name of the person who
    /// acted, other `{name}` placeholders take the same-named field of the event's `after` (or `before`)
    /// data. Only people with `reader` see this line.
    pub const fn activity(
        mut self,
        sentence: &'static str,
        reader: crate::access::Permission,
    ) -> Self {
        self.activity = Some((sentence, reader));
        self
    }

    /// In the activity of a record (`GET /api/v1/kernel/records/{kind}/{id}/activity` and the tool
    /// `kernel.get_record_activity`), only callers who hold one of `readers` across the whole tenant see this event.
    /// For anyone else who may read the record the line does not exist: pages stay full and the total does not count
    /// it. Without this, whoever may read the record sees that the event happened, when, and who caused it.
    ///
    /// What it covers:
    ///
    /// - It applies when the activity is read, so it also covers lines recorded before it was added.
    /// - Keep declaring an event the module no longer records: its old lines follow the declaration.
    /// - It still applies while the module is turned off. Once the module is removed from the program, its old lines
    ///   are no longer limited.
    /// - A caller who must confirm their identity again to use the permission, and has not, does not see the event.
    ///
    /// What the program refuses at start:
    ///
    /// - An empty list, or a permission no module declares. Name permissions of this module or of one it
    ///   [`depends_on`](crate::module::Manifest::depends_on): the module of any other may be turned off.
    /// - A permission of [`activity`](Self::activity) or [`streamable`](Self::streamable) that is not among `readers`.
    /// - [`to_audience`](Self::to_audience): it sends the event to people who hold no permission.
    ///
    /// What it does not limit:
    ///
    /// - Recent activity (`GET /api/v1/audit/activity`) and the real-time stream apply their own permission with its
    ///   scope: holding it at one unit can be enough there.
    /// - Holders of `audit.read` see the event in the audit log.
    /// - A webhook endpoint (`webhooks.manage`) may subscribe to it, unless [`streamable`](Self::streamable) or
    ///   [`personal`](Self::personal) asks its creator for more.
    /// - The export of a person's own data (`GET /api/v1/auth/me/export`) lists the events about their account and
    ///   those they caused.
    ///
    /// ```
    /// use autoxide_kernel::access::Permission;
    /// use autoxide_kernel::event::EventInfo;
    ///
    /// const NOTES_MODERATE: Permission = Permission::new("notes.moderate", "Moderate notes.");
    /// const NOTES_LEGAL: Permission = Permission::new("notes.legal", "Handle legal requests about notes.");
    ///
    /// const NOTE_REPORTED: EventInfo = EventInfo::new("notes.note_reported", "A note was reported.")
    ///     .activity_only_for(&[NOTES_MODERATE, NOTES_LEGAL]);
    /// assert_eq!(NOTE_REPORTED.activity_readers(), Some(&[NOTES_MODERATE, NOTES_LEGAL][..]));
    /// ```
    pub const fn activity_only_for(
        mut self,
        readers: &'static [crate::access::Permission],
    ) -> Self {
        self.activity_only_for = Some(readers);
        self
    }

    /// The permissions of which a caller needs one to see the event in the activity of a record, when the event
    /// declares [`activity_only_for`](Self::activity_only_for).
    pub fn activity_readers(&self) -> Option<&'static [crate::access::Permission]> {
        self.activity_only_for
    }

    /// This event is pushed through the real-time stream (`GET /api/v1/kernel/events/stream`) to
    /// people with `reader` - the same permission as reading the record through REST, because the payload
    /// contains the record's data. Not streamed by default: only events a module explicitly declares go out
    /// (there is no "per-table realtime").
    ///
    /// Who receives it: holders of `reader` across the whole tenant receive every such event; holders limited to a
    /// unit or branch receive only the events they caused; an API key bound to a unit receives only events about a
    /// node of its branch, so declare the event [`about_unit`](Self::about_unit) for such keys to receive it at all.
    /// The stream knows nothing of record sharing or per-record visibility: do not declare streamable an event whose
    /// record REST also filters by sharing or visibility beyond `reader`.
    pub const fn streamable(mut self, reader: crate::access::Permission) -> Self {
        self.stream = Some(reader);
        self
    }

    /// The payload carries personal data (an email, a phone number…) that the module's REST answers mask without
    /// `reader` (its `<module>.read_personal`). Whoever receives the payload outside the module must hold `reader`
    /// too: a webhook endpoint subscribes to the event only when its creator holds it (and a branch endpoint stops
    /// receiving it when its owner loses it), and the event is never pushed through the real-time stream (one
    /// permission cannot say "both"; read the record over REST instead).
    pub const fn personal(mut self, reader: crate::access::Permission) -> Self {
        self.personal = Some(reader);
        self
    }

    /// The permission a reader of the payload needs besides the event's own, when the event declares
    /// [`personal`](Self::personal).
    pub fn personal_permission(&self) -> Option<crate::access::Permission> {
        self.personal
    }

    /// Every permission someone must hold to receive this event's payload outside its module (a webhook endpoint, an
    /// automation rule that keeps the event in its runs): its [`stream_permission`](Self::stream_permission) and its
    /// [`personal_permission`](Self::personal_permission), when declared. One list for every such receiver.
    pub fn reader_permissions(&self) -> impl Iterator<Item = crate::access::Permission> {
        self.stream.into_iter().chain(self.personal)
    }

    /// This event also reaches people named in the payload: the payload's `audience` field (an array of user
    /// ids) lists the people who receive the event through the stream even without the `reader` permission of
    /// [`streamable`](Self::streamable) at tenant-wide depth - e.g. the end user and the assigned staff of a
    /// conversation. The `audience` field is removed from the payload sent to the client. Only
    /// effective together with `streamable`. Do not combine it with [`activity_only_for`](Self::activity_only_for): the
    /// catalog refuses such an event.
    pub const fn to_audience(mut self) -> Self {
        self.audience = true;
        self
    }

    /// The event is deprecated since `since` (`YYYY-MM-DD`, UTC) in favour of the event `successor`, declared by
    /// the same or another module. A deprecated event keeps being published, with the same payload, until the
    /// next major release; it is marked in `docs/events.json` and in `GET /api/v1/webhooks/events`, so receivers
    /// move to the successor. Changing the name or the payload of an event is done this way: publish the new shape
    /// under a new name (e.g. `notes.note_created_v2`) and deprecate the old one.
    pub const fn deprecated(mut self, since: &'static str, successor: &'static str) -> Self {
        self.deprecated = Some((since, successor));
        self
    }

    /// `(since, successor)` when the event is [`deprecated`](Self::deprecated).
    pub fn deprecation(&self) -> Option<(&'static str, &'static str)> {
        self.deprecated
    }

    /// Event khai [`to_audience`](Self::to_audience).
    pub fn has_audience(&self) -> bool {
        self.audience
    }

    /// The event is meant for one person only - routine news of their own, such as a notification arriving in
    /// their inbox or one they marked read - not an audit fact. The payload's `recipient` field (a user id) names
    /// that person; [`Outbox::record`] refuses a payload without it.
    ///
    /// - The real-time stream (`GET /api/v1/kernel/events/stream`) pushes it to the recipient alone, in their own
    ///   tenant, with no permission needed beyond being signed in as them: nobody else receives it, whatever
    ///   permissions they hold. The `recipient` field is removed from the payload sent. Reconnecting with
    ///   `Last-Event-ID` backfills what they missed, like any streamed event.
    /// - It is never handed to subscribers of every event ([`Subscription::ALL`]: the audit log, webhooks), so
    ///   it is not audited and never leaves the server; a module that needs it subscribes to it by name.
    ///
    /// Do not combine it with [`streamable`](Self::streamable), [`to_audience`](Self::to_audience),
    /// [`activity`](Self::activity), [`activity_only_for`](Self::activity_only_for) or [`personal`](Self::personal):
    /// the catalog refuses such an event. Keep the
    /// payload to ids and states (the client reads the content over REST): it stays in the module's event
    /// table for the stream's backfill window.
    pub const fn to_recipient(mut self) -> Self {
        self.recipient = true;
        self
    }

    /// Whether the event is declared [`to_recipient`](Self::to_recipient).
    pub fn is_for_recipient(&self) -> bool {
        self.recipient
    }

    /// Payload fields that a receiver keeping events for a long time (the audit log) stores only as a hash, never as
    /// written: personal data such as an email address that the record itself may later erase. The audit log keys
    /// the hash per tenant (HMAC-SHA256). Each entry is a dotted path into the payload, e.g. `after.email` or `to`; a
    /// path that does not exist in a given payload is skipped.
    /// Short-lived receivers (webhooks, the real-time stream, other modules) still get the payload as recorded: guard
    /// it with [`personal`](Self::personal).
    ///
    /// The catalog refuses a path that is not made of lowercase identifiers separated by `.`, a path named twice, and,
    /// for an event declared with [`of`](Self::of), a path its payload schema does not have (looking through `$ref`,
    /// `allOf`, `anyOf`, `oneOf`). A path cannot go into an array, a map or an untyped JSON value: hash the field that
    /// holds it. Listed under `hashed` in `docs/events.json`.
    ///
    /// ```
    /// use autoxide_kernel::event::EventInfo;
    ///
    /// const INVITATION_CREATED: EventInfo =
    ///     EventInfo::new("auth.invitation_created", "An invitation was sent.").hashed(&["after.email"]);
    /// assert_eq!(INVITATION_CREATED.hashed_fields(), ["after.email"]);
    /// ```
    pub const fn hashed(mut self, fields: &'static [&'static str]) -> Self {
        self.hashed = fields;
        self
    }

    /// The payload fields declared [`hashed`](Self::hashed); empty when none.
    pub fn hashed_fields(&self) -> &'static [&'static str] {
        self.hashed
    }

    /// Permission to receive the event through the stream, when the event declares
    /// [`streamable`](Self::streamable).
    pub fn stream_permission(&self) -> Option<crate::access::Permission> {
        self.stream
    }

    /// The activity sentence and the permission to see it, when the event declares them.
    pub fn activity_line(&self) -> Option<(&'static str, crate::access::Permission)> {
        self.activity
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn description(&self) -> &'static str {
        self.description
    }
}

// Hàm sinh schema của payload `E`, cất trong `EventInfo` (xem `PayloadType`).
fn payload_schema<E: crate::http::Schema>() -> serde_json::Value {
    crate::mcp::schema_document::<E>()
}

// Ảnh chụp bản ghi trước / sau một thay đổi: payload thường gặp nhất của event, một kiểu chung cho mọi loại bản ghi
// (module chỉ khai kiểu snapshot `T` của mình). `///` dưới đây vào schema hợp đồng nên viết tiếng Anh, ngắn.
// Ví dụ: `Change::created(json!({"title": "Hi"}))` thành `{"after": {"title": "Hi"}}`.
/// A record before and after a change: `before` is absent when the record was created, `after` when it was
/// deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[non_exhaustive]
pub struct Change<T> {
    /// The record before the change; absent when it was created.
    #[serde(default = "none", skip_serializing_if = "Option::is_none")]
    pub before: Option<T>,
    /// The record after the change; absent when it was deleted.
    #[serde(default = "none", skip_serializing_if = "Option::is_none")]
    pub after: Option<T>,
}

// `#[serde(default)]` trên trường kiểu generic đòi `T: Default`; hàm này cho `None` mà không đòi gì ở `T`.
fn none<T>() -> Option<T> {
    None
}

impl<T> Change<T> {
    /// A change with both sides given.
    pub fn new(before: Option<T>, after: Option<T>) -> Self {
        Change { before, after }
    }

    /// The record `after` was created.
    pub fn created(after: T) -> Self {
        Change { before: None, after: Some(after) }
    }

    /// The record changed from `before` to `after`.
    pub fn updated(before: T, after: T) -> Self {
        Change { before: Some(before), after: Some(after) }
    }

    /// The record `before` was deleted.
    pub fn deleted(before: T) -> Self {
        Change { before: Some(before), after: None }
    }
}

/// The content of an event: a type convertible to JSON, tied to the event name.
///
/// ```
/// use autoxide_kernel::event::Event;
/// use serde::Serialize;
///
/// #[derive(Serialize)]
/// struct NoteCreated {
///     title: String,
/// }
///
/// impl Event for NoteCreated {
///     const NAME: &'static str = "notes.note_created";
/// }
/// ```
pub trait Event: Serialize {
    const NAME: &'static str;
}

/// An event being delivered to a receiver. The receiver reads it; tests build it with [`Delivered::new`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Delivered {
    pub id: Uuid,
    /// The event's tenant: the receiver reads / writes data of exactly this tenant (database:
    /// `tenant.database()`).
    pub tenant: TenantContext,
    /// The module that emitted the event.
    pub module: &'static str,
    pub name: String,
    pub actor: Actor,
    /// The record that was changed, in the form `<kind>:<id>` (e.g. `auth.user:0190...`), if any.
    pub subject: Option<String>,
    pub payload: serde_json::Value,
    pub occurred_at: Timestamp,
    /// The request that recorded the event (its id, the client's address and port); `None` for an event recorded
    /// outside a request (a background job, a CLI command, another event's handler).
    pub origin: Option<RequestOrigin>,
    /// Trace context of the request that recorded the event (`traceparent`), when the outbox stores it: the
    /// delivery's span joins that trace.
    pub(crate) traceparent: Option<String>,
    /// Whether the event is declared [`EventInfo::about_unit`], as the dispatcher knows from the catalog; `None` for
    /// an event built by hand ([`Delivered::new`], tests), which reads `org_id` from the payload as written.
    pub(crate) about_unit: Option<bool>,
}

impl Delivered {
    /// Event `name` of module `module` for `tenant`, with a new id, done by the system just now,
    /// about no particular record.
    pub fn new(
        tenant: TenantContext,
        module: &'static str,
        name: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        Delivered {
            id: Uuid::now_v7(),
            tenant,
            module,
            name: name.into(),
            actor: Actor::system(),
            subject: None,
            payload,
            occurred_at: Timestamp::now(),
            origin: None,
            traceparent: None,
            about_unit: None,
        }
    }

    /// Sets the event id.
    pub const fn id(mut self, id: Uuid) -> Self {
        self.id = id;
        self
    }

    /// Sets who caused the change.
    pub const fn actor(mut self, actor: Actor) -> Self {
        self.actor = actor;
        self
    }

    /// Sets the changed record, as `<kind>:<id>`.
    pub fn subject(mut self, subject: Option<String>) -> Self {
        self.subject = subject;
        self
    }

    /// Sets when the change happened.
    pub const fn occurred_at(mut self, occurred_at: Timestamp) -> Self {
        self.occurred_at = occurred_at;
        self
    }

    /// Sets the request that recorded the event.
    pub fn origin(mut self, origin: Option<RequestOrigin>) -> Self {
        self.origin = origin;
        self
    }

    /// The organization node the event is about, read the one uniform way: the
    /// payload's top-level `org_id`, else `after.org_id`, else `before.org_id` (the `{"before", "after"}`
    /// snapshot modules record). Only for an event declared [`EventInfo::about_unit`]: any other event delivered
    /// by the kernel answers `None` whatever its payload holds (a field named `org_id` there may mean something
    /// else). `None`: the event names no node - it concerns the whole tenant, or its module does not record one; a
    /// consumer limited to one branch must then treat it as outside that branch. An event built with
    /// [`Delivered::new`] reads the payload as written.
    pub fn org_id(&self) -> Option<crate::tenancy::OrgId> {
        // Event không khai `about_unit`: payload có thể có `org_id` mang nghĩa khác (nút của người dùng, của đơn
        // hàng nguồn…), không được coi là "event thuộc nút đó" — người nhận giới hạn theo nhánh sẽ nhận nhầm.
        if self.about_unit == Some(false) {
            return None;
        }
        unit_of(&self.payload).map(crate::tenancy::OrgId::from_uuid)
    }
}

/// The organization node a payload states, read the one uniform way: the top-level `org_id`, else `after.org_id`,
/// else `before.org_id`. Only meaningful for an event declared [`EventInfo::about_unit`].
pub(crate) fn unit_of(payload: &serde_json::Value) -> Option<Uuid> {
    ["/org_id", "/after/org_id", "/before/org_id"]
        .iter()
        .find_map(|pointer| payload.pointer(pointer).and_then(serde_json::Value::as_str))
        .and_then(|raw| raw.parse::<Uuid>().ok())
}

/// The event table name of module `module`.
pub(crate) fn table_name(module: &str) -> String {
    format!("{module}_events")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn danh_muc_event_kiem_ten() {
        let catalog = EventCatalog::new(vec![
            ("notes", vec![EventInfo::new("notes.note_created", "Created.")]),
            ("auth", vec![EventInfo::new("auth.user_created", "Created.")]),
        ])
        .unwrap();
        assert!(catalog.contains("notes.note_created"));
        assert_eq!(catalog.modules(), ["auth", "notes"]);
        let names: Vec<&str> = catalog.iter().map(EventInfo::name).collect();
        assert_eq!(names, ["auth.user_created", "notes.note_created"]);

        let problems = EventCatalog::new(vec![(
            "notes",
            vec![
                EventInfo::new("tags.created", "Wrong module."),
                EventInfo::new("notes.Created", "Upper case."),
                EventInfo::new("notes.done", " "),
                EventInfo::new("notes.done", "Twice."),
            ],
        )])
        .unwrap_err();
        assert_eq!(problems.len(), 4, "{problems:#?}");
    }

    #[test]
    fn event_chi_toi_nguoi_nhan_khong_kem_cach_nhan_khac() {
        const READ: crate::access::Permission =
            crate::access::Permission::new("notes.read", "Read.");
        let mine = EventInfo::new("notes.for_you", "Mine.").to_recipient();
        assert!(mine.is_for_recipient());
        let catalog = EventCatalog::new(vec![("notes", vec![mine])]).unwrap();
        assert_eq!(catalog.for_recipient().len(), 1);
        assert_eq!(&*catalog.recipient_events("notes"), ["notes.for_you"]);

        let problems = EventCatalog::new(vec![(
            "notes",
            vec![
                EventInfo::new("notes.a", "A.").to_recipient().streamable(READ),
                EventInfo::new("notes.b", "B.").to_recipient().streamable(READ).to_audience(),
                EventInfo::new("notes.c", "C.").to_recipient().activity("{actor}", READ),
                EventInfo::new("notes.d", "D.").to_recipient().personal(READ),
            ],
        )])
        .unwrap_err();
        assert_eq!(problems.len(), 4, "{problems:#?}");
    }

    #[test]
    fn event_sap_bo_phai_co_ngay_va_event_thay_the() {
        let catalog = EventCatalog::new(vec![(
            "notes",
            vec![
                EventInfo::new("notes.note_created", "Created.")
                    .deprecated("2027-01-15", "notes.note_created_v2"),
                EventInfo::new("notes.note_created_v2", "Created."),
            ],
        )])
        .unwrap();
        let old = catalog.iter().next().unwrap();
        assert_eq!(old.deprecation(), Some(("2027-01-15", "notes.note_created_v2")));
        assert_eq!(
            catalog.with_modules().map(|(module, _)| module).collect::<Vec<_>>(),
            ["notes", "notes"]
        );

        let problems = EventCatalog::new(vec![(
            "notes",
            vec![
                EventInfo::new("notes.a", "A.").deprecated("15/01/2027", "notes.b"),
                EventInfo::new("notes.b", "B.").deprecated("2027-01-15", "notes.missing"),
                EventInfo::new("notes.c", "C.").deprecated("2027-01-15", "notes.c"),
            ],
        )])
        .unwrap_err();
        assert_eq!(problems.len(), 3, "{problems:#?}");
    }

    /// What a note looked like.
    #[derive(Serialize, crate::http::Schema)]
    struct NoteSnapshot {
        title: String,
        org_id: Option<Uuid>,
    }

    /// A note was created.
    #[derive(Serialize, crate::http::Schema)]
    struct NoteCreated(Change<NoteSnapshot>);

    impl Event for NoteCreated {
        const NAME: &'static str = "notes.note_created";
    }

    const NOTE_CREATED: EventInfo =
        EventInfo::of::<NoteCreated>("A note was created.").about_unit();

    #[test]
    fn event_khai_kieu_payload_co_schema() {
        assert_eq!(NOTE_CREATED.name(), "notes.note_created");
        assert_eq!(NOTE_CREATED.scope(), Some(EventScope::Unit));
        let schema = NOTE_CREATED.payload_schema().unwrap();
        assert_eq!(schema["title"], "NoteCreated");
        let change = &schema["$defs"]["Change_NoteSnapshot"];
        assert_eq!(change["properties"]["after"]["required"], serde_json::json!(["title"]));
        assert_eq!(change["properties"]["after"]["properties"]["org_id"]["format"], "uuid");
        assert_eq!(EventInfo::new("notes.x", "X.").payload_schema(), None);
        // Cùng JSON như ảnh chụp viết tay `{"after": {...}}` trước đây.
        let created =
            NoteCreated(Change::created(NoteSnapshot { title: "Hi".into(), org_id: None }));
        assert_eq!(
            serde_json::to_value(&created).unwrap(),
            serde_json::json!({"after": {"title": "Hi", "org_id": null}})
        );
    }

    #[test]
    fn truong_bam_kiem_theo_schema_payload() {
        let declared = NOTE_CREATED.hashed(&["after.title", "after.org_id"]);
        assert_eq!(declared.hashed_fields(), ["after.title", "after.org_id"]);
        assert!(NOTE_CREATED.hashed_fields().is_empty());
        let catalog = EventCatalog::new(vec![("notes", vec![declared])]).unwrap();
        assert_eq!(catalog.iter().next().unwrap().hashed_fields(), ["after.title", "after.org_id"]);
        // Event không khai kiểu payload: chỉ kiểm cú pháp đường dẫn.
        assert!(
            EventCatalog::new(vec![(
                "notes",
                vec![EventInfo::new("notes.x", "X.").hashed(&["to"])]
            )])
            .is_ok()
        );

        let problems = EventCatalog::new(vec![(
            "notes",
            vec![
                NOTE_CREATED.hashed(&[
                    "after.emial",
                    "after.title",
                    "after.title",
                    "After.title",
                    "after..x",
                ]),
                EventInfo::new("notes.y", "Y.").hashed(&[""]),
            ],
        )])
        .unwrap_err();
        assert_eq!(problems.len(), 5, "{problems:#?}");
        assert!(
            problems[0].contains("`after.emial`, which its payload schema does not have"),
            "{problems:#?}"
        );
        assert!(problems[1].contains("twice"), "{problems:#?}");
    }

    #[test]
    fn actor_lay_tu_principal() {
        let user = Uuid::now_v7();
        let key = Uuid::now_v7();
        let principal = crate::access::Principal::new(user, []).via_api_key(key);

        assert_eq!(Actor::from(&principal), Actor::api_key(user, key));
        assert_eq!(Actor::system().user_id, None);
    }
}

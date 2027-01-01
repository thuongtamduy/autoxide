//! The activity feed of every record and the types of record the resource directory knows.
//!
//! - `GET /api/v1/kernel/records/{kind}/{id}/activity` — the event history of the record, newest first. The audit
//!   log is the only store of it: the `audit` module publishes it as `RecordHistory` (keyset page on its index
//!   `(tenant_id, subject, id)`). A program without that module answers 404 `kernel.record_history_unavailable`.
//!
//! "Able to read the record": the module that owns the kind names the record for this caller, and the caller has the
//! permission `<module>.read` of the module that owns that kind across the whole tenant (the registry does not
//! tell which unit a record belongs to, so a permission held only at some units does not count). Otherwise 404 as if it did not exist
//! (existence is not disclosed). Who shared the record, and when, is shown only to those who may list its shares;
//! who read its sensitive data is never shown here (the audit log keeps it). An event its module declares
//! `EventInfo::activity_only_for` is shown only to those who hold one of its permissions across the whole tenant.

use crate::time::Timestamp;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{PermissionCatalog, Principal};
use crate::error::Error;
use crate::event::EventCatalog;
use crate::i18n::Language;
use crate::module::WeakSlot;
use crate::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use crate::resource::companions::RecordHistory;
use crate::resource::directory::ResourceDirectory;
use crate::response::Problem;
use crate::tenancy::TenantContext;

/// Holder of the per-record history provider: `Modules::start` fills it after all modules have started.
#[derive(Clone, Default)]
pub(crate) struct HistorySlot(Arc<WeakSlot<dyn RecordHistory>>);

impl HistorySlot {
    pub(crate) fn fill(&self, history: Option<Arc<dyn RecordHistory>>) {
        if let Some(history) = history {
            self.0.fill(&history);
        }
    }

    fn get(&self) -> Result<Option<Arc<dyn RecordHistory>>, Error> {
        self.0.get()
    }
}

/// One line of a record's activity: an event recorded about it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct ActivityItem {
    pub id: Uuid,
    pub at: Timestamp,
    pub actor_id: Option<Uuid>,
    pub actor_name: Option<String>,
    /// The event's name, e.g. `organizations.unit_created`.
    #[schema(example = "organizations.unit_created")]
    pub action: String,
    /// What happened, in the language of `Accept-Language`, when the event has a readable sentence.
    pub text: Option<String>,
}

#[derive(Clone)]
pub(crate) struct RecordsState {
    pub resources: ResourceDirectory,
    pub permissions: PermissionCatalog,
    pub history: HistorySlot,
    pub shares: crate::access::Shares,
    pub events: EventCatalog,
}

fn not_found(kind: &str, id: &str) -> Error {
    Error::not_found("kernel.record_not_found", "There is no `{kind}` record `{id}` for you.")
        .with_param("kind", kind.to_owned())
        .with_param("id", id.to_owned())
}

impl RecordsState {
    /// Whether `principal` can read the record `kind` / `id` (see the top of the file).
    async fn can_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: &str,
    ) -> Result<bool, Error> {
        let module = kind.split('.').next().unwrap_or_default();
        let reader = format!("{module}.read");
        let Some(permission) =
            self.permissions.iter().find(|permission| permission.name() == reader).cloned()
        else {
            return Ok(false);
        };
        if !crate::ops::holds_tenant_wide(principal, &permission) || !self.resources.knows(kind) {
            return Ok(false);
        }
        // Chỉ hỏi có hay không: tên bằng tiếng nào cũng được.
        let ids = [id.to_owned()];
        let found = self.resources.resolve(tenant, kind, principal, &ids, Language::En).await?;
        Ok(found.contains_key(id))
    }

    async fn require_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: &str,
    ) -> Result<(), Error> {
        if self.can_read(tenant, principal, kind, id).await? {
            Ok(())
        } else {
            Err(not_found(kind, id))
        }
    }

    /// One page of the activity of record `kind` / `id`, newest first unless `order=asc`. REST and MCP call this.
    pub(crate) async fn record_activity(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: &str,
        page: Result<PageRequest, Error>,
        language: Language,
    ) -> Result<Page<ActivityItem>, Error> {
        // Kiểm quyền đọc bản ghi TRƯỚC: người không đọc được bản ghi luôn nhận `kernel.record_not_found`, không biết
        // chương trình có audit hay không, và không biết tham số trang sai.
        self.require_read(tenant, principal, kind, id).await?;
        let page = page?;
        let history = self.history.get()?.ok_or_else(|| {
            Error::not_found(
                "kernel.record_history_unavailable",
                "This program keeps no audit log, so records have no activity; add the `audit` module.",
            )
        })?;
        let subject = format!("{kind}:{id}");
        // Ai đã đọc dữ liệu nhạy cảm của bản ghi là vết kiểm toán, không phải hoạt động của nó: chỉ người có `audit.read` xem, ở
        // `GET /audit`. Ai chia sẻ nó thì theo quyền xem danh sách chia sẻ.
        let mut hidden = vec![crate::privacy::SENSITIVE_DATA_READ.name()];
        if !self.shares.may_list(tenant, principal, kind, id).await? {
            hidden.extend(crate::ops::shares::SHARE_EVENTS);
        }
        // Xét trên cả khách như quyền đọc bản ghi (sổ không biết bản ghi thuộc nút nào). Theo TÊN event lúc đọc nên dòng ghi từ
        // trước khi event được khai cũng theo.
        hidden.extend(
            self.events.hidden_in_activity(|permission| {
                crate::ops::holds_tenant_wide(principal, permission)
            }),
        );
        let lines =
            history.history_page(tenant, principal, &subject, &hidden, &page, language).await?;
        Ok(lines.map(|line| ActivityItem {
            id: line.id,
            at: line.at,
            actor_id: line.actor_user_id,
            actor_name: line.actor_name,
            action: line.action,
            text: line.sentence,
        }))
    }

    /// One page of the record types `principal` may read (by name). REST and MCP call this.
    pub(crate) fn types(
        &self,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<RecordType>, Error> {
        let types: Vec<RecordType> = self
            .resources
            .listed()?
            .into_iter()
            .filter_map(|kind| {
                let module = kind.split_once('.').map_or(kind, |(module, _)| module);
                let reader = format!("{module}.read");
                let readable = self
                    .permissions
                    .iter()
                    .find(|permission| permission.name() == reader)
                    .is_some_and(|permission| crate::ops::holds_tenant_wide(principal, permission));
                readable.then(|| RecordType { kind: kind.to_owned(), module: module.to_owned() })
            })
            .collect();
        // Loại bản ghi do module khai trong code (sổ tài nguyên cố định theo bản build): phân trang trong bộ nhớ
        // theo tên loại.
        page_of(types, |kind| kind.kind.clone(), page)
    }
}

/// Get the activity of a record.
///
/// Requires being able to read the record. The events the audit log recorded about it, by when
/// each was recorded (its ID): newest first unless `order=asc`; paged with `limit` / `cursor`. Lines about
/// sharing the record appear only to callers who may list its shares now (`GET /api/v1/kernel/shares`).
/// A module can limit an event to those who hold a permission across the whole tenant: others get no line for it, and
/// the total does not count it.
/// Reads of its sensitive data are only in the audit log (`GET /api/v1/audit`).
/// A program without the `audit` module keeps no activity: 404 `kernel.record_history_unavailable`.
#[utoipa::path(
    get,
    path = "/records/{kind}/{id}/activity",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_record_activity",
    security(("bearer" = [])),
    params(
        ("kind" = String, Path, description = "Type of the record, e.g. `notes.note`."),
        ("id" = String, Path, description = "Id of the record."),
        PageQuery,
    ),
    responses(
        (status = 200, description = "One page of the activity, newest first.", body = Page<ActivityItem>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No such record you may read (code `kernel.record_not_found`), or the program keeps no audit log (`kernel.record_history_unavailable`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_record_activity(
    State(state): State<Arc<RecordsState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path((kind, id)): Path<(String, String)>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ActivityItem>, Error> {
    state
        .record_activity(&tenant, &principal, &kind, &id, PageRequest::try_from(page), language)
        .await
}

/// A type of record in the resource directory.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct RecordType {
    /// `<module>.<type>`, e.g. `notes.note`.
    #[schema(example = "organizations.unit")]
    kind: String,
    /// The module that owns the type.
    module: String,
}

/// List the types of record that links and embeds can point to.
///
/// Any signed-in user; only the types of modules whose `<module>.read` you hold across the whole
/// tenant (the types whose activity you can open). To find records of
/// a type, use `GET /api/v1/kernel/find?q=…` with the operator `is:<type>`. By name (`order=desc`
/// reverses it); paged with `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/records/types",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_record_types",
    security(("bearer" = [])),
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of types, by name.", body = Page<RecordType>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_record_types(
    State(state): State<Arc<RecordsState>>,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<RecordType>, Error> {
    state.types(&principal, &PageRequest::try_from(page)?)
}

pub(crate) fn routes(state: RecordsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_record_types))
        .routes(routes!(get_record_activity))
        .with_state(Arc::new(state))
}

/// Which record, and which page of its activity.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActivityInput {
    /// Type of the record, e.g. `notes.note` (see `list_record_types`).
    kind: String,
    /// Id of the record.
    id: String,
    /// Maximum number of lines to return, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    #[serde(default)]
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    #[serde(default)]
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    #[serde(default)]
    count: Option<bool>,
}

/// The MCP tools `kernel.get_record_activity` and `kernel.list_record_types`: they call exactly the functions REST
/// calls. Activity sentences are in the language of the MCP request's `Accept-Language`, as in REST.
pub(crate) fn tools(state: RecordsState) -> Vec<crate::mcp::Tool> {
    let (activity, types) = (state.clone(), state);
    vec![
        crate::mcp::Tool::new(
            "get_record_activity",
            "Get the activity of a record you may read: the events the audit log recorded about it (who did what, \
             when), newest first. Lines about sharing the record appear only if you may list its shares; lines \
             a module limits to a permission only if you hold it across the whole tenant; reads of its \
             sensitive data are only in the audit log. Needs the `audit` module.",
            move |tenant: TenantContext, principal: Principal, input: ActivityInput| {
                let activity = activity.clone();
                async move {
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page();
                    activity
                        .record_activity(&tenant, &principal, &input.kind, &input.id, page, crate::mcp::language())
                        .await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        crate::mcp::Tool::new(
            "list_record_types",
            "List the types of record whose activity you may open (the modules whose `<module>.read` you hold \
             across the tenant), by name; use a type with `find_records` (`is:<type>`) or `get_record_activity`.",
            move |_tenant: TenantContext, principal: Principal, input: crate::mcp::PageInput| {
                let types = types.clone();
                async move { types.types(&principal, &input.natural_page()?) }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}

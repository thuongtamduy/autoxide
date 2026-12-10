//! The activity feed of every record and the types of record the resource directory knows.
//!
//! - `GET /api/v1/kernel/records/{kind}/{id}/activity` — the event history of the record, newest first. The audit
//!   log is the only store of it: the `audit` module publishes it as `RecordHistory` (keyset page on its index
//!   `(tenant_id, subject, id)`). A program without that module answers 404 `kernel.record_history_unavailable`.
//!
//! "Able to read the record": the object registry's lookup sees the record, and the caller has the
//! permission `<module>.read` of the module that owns that kind across the whole tenant (the registry does not
//! tell which unit a record belongs to, so a permission held only at some units does not count). Otherwise 404 as if it did not exist
//! (existence is not disclosed).

use crate::time::Timestamp;
use std::sync::{Arc, OnceLock};

use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{PermissionCatalog, Principal};
use crate::error::Error;
use crate::i18n::Language;
use crate::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use crate::resource::{RecordHistory, ResourceDirectory};
use crate::response::Problem;
use crate::tenancy::TenantContext;

/// Holder of the per-record history provider: `Modules::start` fills it after all modules have started.
#[derive(Clone, Default)]
pub(crate) struct HistorySlot(Arc<OnceLock<Option<Arc<dyn RecordHistory>>>>);

impl HistorySlot {
    pub(crate) fn fill(&self, history: Option<Arc<dyn RecordHistory>>) {
        let _ = self.0.set(history);
    }

    fn get(&self) -> Option<Arc<dyn RecordHistory>> {
        self.0.get().cloned().flatten()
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
        Ok(self.resources.resolve(tenant, kind, id).await?.is_some())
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
}

/// Get the activity of a record.
///
/// Requires being able to read the record. The events the audit log recorded about it, by when
/// each was recorded (its ID): newest first unless `order=asc`; paged with `limit` / `cursor`.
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
    state.require_read(&tenant, &principal, &kind, &id).await?;
    let page = PageRequest::try_from(page)?;
    // Kiểm quyền đọc bản ghi TRƯỚC: người không đọc được bản ghi luôn nhận `kernel.record_not_found`, không biết
    // chương trình có audit hay không.
    let history = state.history.get().ok_or_else(|| {
        Error::not_found(
            "kernel.record_history_unavailable",
            "This program keeps no audit log, so records have no activity; add the `audit` module.",
        )
    })?;
    let subject = format!("{kind}:{id}");
    let lines = history.history_page(&tenant, &principal, &subject, &page, language).await?;
    Ok(lines.map(|line| ActivityItem {
        id: line.id,
        at: line.at,
        actor_id: line.actor_user_id,
        actor_name: line.actor_name,
        action: line.action,
        text: line.sentence,
    }))
}

/// A type of record in the resource directory.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct RecordType {
    /// `<module>.<type>`, e.g. `notes.note`.
    #[schema(example = "organizations.unit")]
    kind: String,
    /// The module that owns the type.
    module: String,
    /// `true` when records of this type form a tree (e.g. categories): a menu item can list a
    /// record's children automatically.
    has_children: bool,
}

/// List the types of record that menus and embeds can point to.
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
    let page = PageRequest::try_from(page)?;
    let types: Vec<RecordType> = state
        .resources
        .types()
        .into_iter()
        .filter_map(|kind| {
            let module = kind.split_once('.').map_or(kind, |(module, _)| module);
            let reader = format!("{module}.read");
            let readable = state
                .permissions
                .iter()
                .find(|permission| permission.name() == reader)
                .is_some_and(|permission| crate::ops::holds_tenant_wide(&principal, permission));
            readable.then(|| RecordType {
                kind: kind.to_owned(),
                module: module.to_owned(),
                has_children: state.resources.has_children(kind),
            })
        })
        .collect();
    // Loại bản ghi do module khai trong code (sổ tài nguyên cố định theo bản build): phân trang trong bộ nhớ
    // theo tên loại.
    page_of(types, |kind| kind.kind.clone(), &page)
}

pub(crate) fn routes(state: RecordsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_record_types))
        .routes(routes!(get_record_activity))
        .with_state(Arc::new(state))
}

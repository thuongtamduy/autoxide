//! Endpoint xem audit log, dưới `/api/v1/audit`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::AuditEntry;
use crate::service::{AuditService, Filter};

pub(crate) const AUDIT_READ: Permission = Permission::new(
    "audit.read",
    "Read the audit log: who changed what, when, before and after. The before and after \
         values hold the data of every module (draft content, private media details, user \
         names and emails), so this amounts to reading everything.",
);

pub(crate) fn routes(service: Arc<AuditService>) -> Routes {
    routes![list_entries, list_activity, get_entry].with_state(service)
}

/// One change, as recorded in the audit log.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AuditEntryResponse {
    /// Id of the event that recorded the change; ids sort by time.
    id: Uuid,
    /// Module where the change happened.
    #[schema(example = "auth")]
    module: String,
    /// What happened: the event name, `<module>.<what_happened>`.
    #[schema(example = "auth.user_updated")]
    action: String,
    /// User who made the change; `null` for the system (command line, background jobs,
    /// self-registration).
    actor_user_id: Option<Uuid>,
    /// API key used, when the change was made with one.
    actor_api_key_id: Option<Uuid>,
    /// Display name of `actor_user_id`, with `include=actor`: `null` when the account no longer
    /// exists; absent when no user made the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actor_name: Option<Option<String>>,
    /// Who made the change: `user` (a person, signed in or through an API key of kind `human`),
    /// `agent` (an AI agent's API key), `service` (another program's API key), `support` (platform
    /// staff through a support grant), `system` (command line, background jobs) or `public`
    /// (someone not signed in, such as a visitor sending a form).
    #[schema(example = "user")]
    actor_kind: String,
    /// Record that changed, as `<kind>:<id>`, e.g. `auth.user:0190…`.
    #[schema(example = "auth.user:01936f0e-6c9f-7cc2-8a52-2b2f4d1c1e5a")]
    subject: Option<String>,
    /// State before the change, when it applies.
    before: Option<Value>,
    /// State after the change, when it applies.
    after: Option<Value>,
    /// Other facts about the change.
    details: Option<Value>,
    /// When the change happened.
    occurred_at: Timestamp,
    /// When the audit log recorded it (shortly after).
    recorded_at: Timestamp,
}

impl From<AuditEntry> for AuditEntryResponse {
    fn from(row: AuditEntry) -> Self {
        let json = |text: Option<String>| text.and_then(|text| serde_json::from_str(&text).ok());
        AuditEntryResponse {
            id: row.id,
            module: row.module,
            action: row.action,
            actor_user_id: row.actor_user_id,
            actor_api_key_id: row.actor_api_key_id,
            actor_name: None,
            // Dòng ghi trước khi có cột: hiểu theo `actor_user_id`.
            actor_kind: row.actor_kind.unwrap_or_else(|| {
                if row.actor_user_id.is_some() { "user" } else { "system" }.to_owned()
            }),
            subject: row.subject,
            before: json(row.before),
            after: json(row.after),
            details: json(row.details),
            occurred_at: row.occurred_at,
            recorded_at: row.recorded_at,
        }
    }
}

/// Narrow the audit log. Filters combine with AND.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct AuditFilter {
    /// Only changes made by this user.
    actor_user_id: Option<Uuid>,
    /// Only changes to this record, e.g. `auth.user:<id>`.
    subject: Option<String>,
    /// Only this kind of change, e.g. `auth.user_updated`.
    action: Option<String>,
    /// Only changes in this module, e.g. `auth`.
    module: Option<String>,
    /// Only changes made by these kinds of actor, comma-separated: `user` (a person), `agent`,
    /// `service`, `support`, `app`, `scim`, `system` or `public` (see `actor_kind`).
    #[param(example = "agent,service")]
    actor_kind: Option<String>,
    /// `actor`: add `actor_name`, the display name of who made each change, in the same answer.
    #[param(inline)]
    include: Option<AuditInclude>,
}

/// Extra data to add to each entry.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AuditInclude {
    Actor,
}

/// One line of recent activity.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ActivityResponse {
    /// Id of the audit entry.
    id: Uuid,
    /// The event, `<module>.<what_happened>`.
    #[schema(example = "content.entry_published")]
    action: String,
    /// What happened, as a sentence in the language of `Accept-Language`.
    #[schema(example = "Ada published “Đường đến Đà Lạt”")]
    sentence: String,
    /// Record that changed, as `<kind>:<id>`.
    subject: Option<String>,
    actor_user_id: Option<Uuid>,
    occurred_at: Timestamp,
}

/// List recent activity.
///
/// Any signed-in user. Readable sentences ("Ada published …") for the events modules mark as
/// activity, newest first — only those whose module lets the caller see them (for example
/// published entries need `content.read`). Unlike `GET /api/v1/audit` it needs no `audit.read`
/// and shows no before / after values. Paged with `limit` / `cursor`; `order=asc` for oldest
/// first.
#[endpoint(
    get,
    path = "/activity",
    signed_in,
    operation_id = "list_activity",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of recent activity, newest first.", body = Page<ActivityResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_activity(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    language: autoxide_kernel::i18n::Language,
    Query(page): Query<PageQuery>,
) -> Result<Page<ActivityResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let lines = service.recent_activity(&tenant, &principal, &page, language).await?;
    Ok(lines.map(|line| ActivityResponse {
        id: line.row.id,
        action: line.row.action,
        sentence: line.sentence,
        subject: line.row.subject,
        actor_user_id: line.row.actor_user_id,
        occurred_at: line.row.occurred_at,
    }))
}

/// List the audit log.
///
/// Requires `audit.read`. Newest first unless `order=asc`. Changes appear a moment
/// after they happen. With `include=actor`, each entry carries the name of who made it.
#[endpoint(
    get,
    path = "/",
    permission = "audit.read",
    operation_id = "list_entries",
    params(AuditFilter, PageQuery),
    responses(
        (status = 200, description = "One page of audit entries.", body = Page<AuditEntryResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `audit.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid, e.g. `actor_user_id` is not a UUID; code `validation_failed`, every problem in `errors`.", body = Problem),
    )
)]
async fn list_entries(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<AuditFilter>,
    Query(page): Query<PageQuery>,
) -> Result<Page<AuditEntryResponse>, Error> {
    principal.require(&AUDIT_READ)?;
    let with_actor = matches!(filter.include, Some(AuditInclude::Actor));
    const KINDS: [&str; 8] =
        ["user", "agent", "service", "support", "app", "scim", "system", "public"];
    let actor_kind: Vec<String> = filter
        .actor_kind
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(|kind| kind.trim().to_owned())
        .filter(|kind| !kind.is_empty())
        .collect();
    if actor_kind.iter().any(|kind| !KINDS.contains(&kind.as_str())) {
        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
            "actor_kind",
            "invalid",
            "must list `user`, `agent`, `service`, `support`, `app`, `scim`, `system` or `public`",
        )]));
    }
    let filter = Filter {
        actor_user_id: filter.actor_user_id,
        subject: filter.subject,
        action: filter.action,
        module: filter.module,
        actor_kind,
    };
    let page = service.list(&tenant, filter, &PageRequest::try_from(page)?).await?;
    if !with_actor {
        return Ok(page.map(AuditEntryResponse::from));
    }
    let mut ids: Vec<Uuid> = page.data.iter().filter_map(|row| row.actor_user_id).collect();
    ids.sort_unstable();
    ids.dedup();
    let names = service.actor_names(&tenant, &ids).await?;
    Ok(page.map(|row| {
        let name = row.actor_user_id.map(|id| names.get(&id).cloned());
        AuditEntryResponse { actor_name: name, ..AuditEntryResponse::from(row) }
    }))
}

/// Get one audit entry.
///
/// Requires `audit.read`.
#[endpoint(
    get,
    path = "/{id}",
    permission = "audit.read",
    operation_id = "get_entry",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The entry.", body = Data<AuditEntryResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `audit.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No entry has this id; code `audit.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<AuditEntryResponse>, Error> {
    principal.require(&AUDIT_READ)?;
    Ok(Data { data: service.get(&tenant, id).await?.into() })
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;

//! Endpoint xem audit log, dưới `/api/v1/audit`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal, Risk, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Download, Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::AuditEntry;
use crate::service::{AuditService, Filter};

pub(crate) const AUDIT_READ: ScopedPermission = ScopedPermission::new(
    "audit.read",
    "Read and export the audit log of the records at the units where it is granted: who changed \
         what, when, before and after. The before and after values hold the data of every module \
         (draft content, private media details, user names), so at depth `tenant` this amounts to \
         reading everything.",
);

/// Kiểm chuỗi băm của cả khách: chỉ trả kết quả (đếm, số thứ tự hỏng), không trả dữ liệu dòng nào.
/// Thấy IP và cổng nguồn của request đằng sau mỗi dòng audit (dữ liệu cá nhân; NĐ 333/2026 Điều 16 khoản 6 điểm b).
pub(crate) const AUDIT_READ_ORIGIN: Permission = Permission::new(
    "audit.read_origin",
    "See the client IP address and source port of the request behind each audit entry you can read \
         (personal data, kept for the legal log of sign-ins and changes).",
)
.with_risk(Risk::Read);

pub(crate) const AUDIT_VERIFY: Permission = Permission::new(
    "audit.verify",
    "Check that the tenant's audit log was not changed, removed or inserted into after it was \
         written (hash chain and outside checkpoints). Shows counts and the first broken entry only.",
)
.with_risk(Risk::Read);

pub(crate) fn routes(service: Arc<AuditService>) -> Routes {
    routes![list_entries, list_activity, export_entries, get_verification, verify_chain, get_entry]
        .with_state(service)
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
    /// `agent` (an AI agent's API key), `service` (a service account, through its API key), `support` (platform
    /// staff through a support grant), `system` (command line, background jobs) or `public`
    /// (someone not signed in, such as a visitor sending a form).
    #[schema(example = "user")]
    actor_kind: String,
    /// Record that changed, as `<kind>:<id>`, e.g. `auth.user:0190…`.
    #[schema(example = "auth.user:01936f0e-6c9f-7cc2-8a52-2b2f4d1c1e5a")]
    subject: Option<String>,
    /// Unit of the organization tree the record belonged to when it changed (the tenant's root unit
    /// for records that belong to no unit). `audit.read` granted at a unit shows the entries of that
    /// unit and the units below it.
    org_id: Uuid,
    /// State before the change, when it applies. `null` for an event whose payload carries personal data
    /// (`personal_permission` in `GET /api/v1/kernel/modules`) when you lack that permission.
    before: Option<Value>,
    /// State after the change, when it applies; `null` like `before`.
    after: Option<Value>,
    /// Other facts about the change. Like `before`, an event that carries personal data shows only `access` (how
    /// the actor reached the tenant: delegation or support) when you lack its `personal_permission`.
    details: Option<Value>,
    /// When the change happened.
    occurred_at: Timestamp,
    /// When the audit log recorded it (shortly after).
    recorded_at: Timestamp,
    /// The request that made the change, when it came through the API (`null` for background jobs and commands).
    origin: Option<RequestOriginResponse>,
}

/// The request behind an audit entry: kept as the legal log of sign-ins and changes (at least 12 months).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RequestOriginResponse {
    /// The request id (`x-request-id`), as in the server's request log.
    request_id: Option<String>,
    /// The client's IP address; `null` when unknown or without `audit.read_origin` at the root unit.
    client_ip: Option<String>,
    /// The client's source port; `null` when unknown or without `audit.read_origin`.
    client_port: Option<i32>,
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
            org_id: row.org_id,
            before: json(row.before),
            after: json(row.after),
            details: json(row.details),
            occurred_at: row.occurred_at,
            recorded_at: row.recorded_at,
            origin: row.request_id.map(|request_id| RequestOriginResponse {
                request_id: Some(request_id),
                client_ip: row.client_ip,
                client_port: row.client_port,
            }),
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
    /// `service` (a service account), `support`, `app`, `scim`, `system` or `public` (see `actor_kind`).
    #[param(example = "agent,service")]
    actor_kind: Option<String>,
    /// Only changes that happened at or after this time (RFC 3339).
    #[param(example = "2026-12-01T00:00:00Z")]
    from: Option<Timestamp>,
    /// Only changes that happened before this time (RFC 3339); must be later than `from`.
    #[param(example = "2026-12-08T00:00:00Z")]
    to: Option<Timestamp>,
    /// Only changes made by this request (its `x-request-id`), to match an entry with the server's request log.
    request_id: Option<String>,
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
    #[schema(example = "notes.note_created")]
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
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the caller may read a module's personal data shown in the sentences but the sign-in is not recent enough: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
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
    Ok(lines.map(ActivityResponse::from))
}

impl From<crate::service::ActivityLine> for ActivityResponse {
    fn from(line: crate::service::ActivityLine) -> Self {
        ActivityResponse {
            id: line.row.id,
            action: line.row.action,
            sentence: line.sentence,
            subject: line.row.subject,
            actor_user_id: line.row.actor_user_id,
            occurred_at: line.row.occurred_at,
        }
    }
}

impl AuditFilter {
    fn into_filter(self) -> (Filter, bool) {
        let with_actor = matches!(self.include, Some(AuditInclude::Actor));
        let filter = Filter {
            actor_user_id: self.actor_user_id,
            subject: self.subject,
            action: self.action,
            module: self.module,
            actor_kind: self.actor_kind,
            from: self.from,
            to: self.to,
            request_id: self.request_id,
        };
        (filter, with_actor)
    }
}

/// Câu trả lời của một trang: thêm tên người làm khi `with_actor` (một lần tra cho cả trang). REST và MCP dùng chung.
pub(crate) async fn respond(
    service: &AuditService,
    tenant: &TenantContext,
    page: Page<AuditEntry>,
    with_actor: bool,
) -> Result<Page<AuditEntryResponse>, Error> {
    if !with_actor {
        return Ok(page.map(AuditEntryResponse::from));
    }
    let mut ids: Vec<Uuid> = page.data.iter().filter_map(|row| row.actor_user_id).collect();
    ids.sort_unstable();
    ids.dedup();
    let names = service.actor_names(tenant, &ids).await?;
    Ok(page.map(|row| {
        let name = row.actor_user_id.map(|id| names.get(&id).cloned());
        AuditEntryResponse { actor_name: name, ..AuditEntryResponse::from(row) }
    }))
}

/// List the audit log.
///
/// Requires `audit.read`, and shows only the changes to records at the units where you hold it
/// (at depth `own`: the changes you made). Newest first unless `order=asc`. Changes appear a moment
/// after they happen. Narrow by actor, record, action, module, kind of actor and time
/// (`from` / `to`). With `include=actor`, each entry carries the name of who made it.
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
        (status = 422, description = "A filter or paging parameter is invalid, e.g. `actor_user_id` is not a UUID or `to` is not later than `from`; code `validation_failed`, every problem in `errors`.", body = Problem),
    )
)]
async fn list_entries(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<AuditFilter>,
    Query(page): Query<PageQuery>,
) -> Result<Page<AuditEntryResponse>, Error> {
    principal.may_attempt(&AUDIT_READ)?;
    let (filter, with_actor) = filter.into_filter();
    let page = service.list(&tenant, &principal, filter, &PageRequest::try_from(page)?).await?;
    respond(&service, &tenant, page, with_actor).await
}

/// File format of an export.
#[derive(Debug, Clone, Copy, Default, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportFormat {
    /// One JSON object per line, the fields of an entry (`application/x-ndjson`).
    #[default]
    Ndjson,
    /// Comma-separated values with a header row; `before`, `after` and `details` as JSON text
    /// (`text/csv`).
    Csv,
}

/// How to export.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ExportQuery {
    /// `ndjson` (the default) or `csv`.
    #[param(inline)]
    format: Option<ExportFormat>,
}

/// Export the audit log.
///
/// Requires `audit.read`; the same entries, filters and masking as `GET /api/v1/audit`, oldest
/// first, as one file. At most 20000 entries and 32 MB of before / after / details: a larger
/// result answers 422 `audit.export_too_large` — narrow it with `from` / `to`. Use it to hand a period of the log
/// to an auditor or keep it outside the system. Each export is itself recorded (event `audit.log_exported`: who, the
/// filters, the format and the number of entries).
#[endpoint(
    get,
    path = "/export",
    permission = "audit.read",
    operation_id = "export_entries",
    params(AuditFilter, ExportQuery),
    responses(
        (status = 200, description = "The file: `application/x-ndjson` or `text/csv`, oldest entry first.", content(
            (String = "application/x-ndjson"),
            (String = "text/csv"),
        )),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `audit.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter is invalid (code `validation_failed`, every problem in `errors`), or the result is larger than 20000 entries or 32 MB of data (code `audit.export_too_large`).", body = Problem),
    )
)]
async fn export_entries(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<AuditFilter>,
    Query(export): Query<ExportQuery>,
) -> Result<Download, Error> {
    principal.may_attempt(&AUDIT_READ)?;
    let (filter, with_actor) = filter.into_filter();
    let format = export.format.unwrap_or_default();
    let name = match format {
        ExportFormat::Ndjson => "ndjson",
        ExportFormat::Csv => "csv",
    };
    let rows = service.export(&tenant, &principal, filter, name).await?;
    let page =
        Page { data: rows, pagination: autoxide_kernel::pagination::Pagination::new(0, None) };
    let entries = respond(&service, &tenant, page, with_actor).await?.data;
    let stamp = Timestamp::now().format("%Y%m%dT%H%M%SZ");
    Ok(match format {
        ExportFormat::Ndjson => Download::new(
            crate::export::ndjson(&entries)?,
            "application/x-ndjson",
            format!("audit-{stamp}.ndjson"),
        ),
        ExportFormat::Csv => Download::new(
            crate::export::csv(&entries)?,
            "text/csv; charset=utf-8",
            format!("audit-{stamp}.csv"),
        ),
    })
}

/// Result of the latest check of the audit log, and whether a check waits or runs.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VerificationResponse {
    /// Result of the latest finished check: `intact` (nothing was changed, removed or inserted), `broken`, or
    /// `unchecked` (no check ran yet).
    #[schema(example = "intact")]
    pub(crate) status: String,
    /// `true` while a requested check waits or runs: read this again later for its result.
    pub(crate) pending: bool,
    /// When the check that waits or runs was requested.
    pub(crate) requested_at: Option<Timestamp>,
    /// Entries found intact, from the first one kept: all of them when `intact`, those before
    /// `broken_sequence` when `broken`.
    pub(crate) entries: u64,
    /// Position of the last entry removed by the retention period
    /// (`AUTOXIDE_AUDIT_RETENTION_MONTHS`): the check starts right after it. `null` when no entry
    /// was removed.
    pub(crate) removed_before: Option<i64>,
    /// Position of the first entry that does not match, when `broken`.
    pub(crate) broken_sequence: Option<i64>,
    /// Id of that entry, when it still exists.
    pub(crate) broken_entry_id: Option<Uuid>,
    /// Why it is `broken`, in English, e.g. `its data was changed`.
    pub(crate) reason: Option<String>,
    /// Position of the latest checkpoint kept outside the database that was compared; `null` when
    /// none is configured or none was written yet.
    pub(crate) checkpoint_sequence: Option<i64>,
    /// When the latest check finished; `null` when `unchecked`.
    pub(crate) checked_at: Option<Timestamp>,
}

/// Get the result of the latest audit log check.
///
/// Requires `audit.verify` at the tenant's root unit (not through an API key for selected
/// records). A check recomputes the tenant's whole hash chain and compares it with the latest
/// checkpoint kept outside the database (when one is configured): `intact` means no entry was
/// changed, removed or inserted after it was written. Start one with `POST /api/v1/audit/verification`.
#[endpoint(
    get,
    path = "/verification",
    permission = "audit.verify",
    operation_id = "get_verification",
    responses(
        (status = 200, description = "The latest result (`status` is `broken` when tampering was found, `unchecked` before the first check) and `pending` while a check waits or runs.", body = Data<VerificationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `audit.verify` (code `permission_denied`), held only below the root unit (`org_out_of_scope`), or an API key for selected records (`audit.verify_selected_records_key`).", body = Problem),
    )
)]
async fn get_verification(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<VerificationResponse>, Error> {
    principal.require(&AUDIT_VERIFY)?;
    Ok(Data { data: service.verification(&tenant, &principal).await? })
}

/// Start a check of the audit log.
///
/// Requires `audit.verify` at the tenant's root unit (not through an API key for selected
/// records). Queues a check of the tenant's whole hash chain, which reads every entry and can take a
/// while on a large tenant; when one already waits, no second one is queued. Changes no entry. Read the
/// result with `GET /api/v1/audit/verification` once `pending` is `false`.
#[endpoint(
    post,
    path = "/verification",
    permission = "audit.verify",
    operation_id = "verify_chain",
    responses(
        (status = 202, description = "The check is queued (`pending: true`); the body holds the previous result.", body = Data<VerificationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `audit.verify` (code `permission_denied`), held only below the root unit (`org_out_of_scope`), or an API key for selected records (`audit.verify_selected_records_key`).", body = Problem),
    )
)]
async fn verify_chain(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Accepted<VerificationResponse>, Error> {
    principal.require(&AUDIT_VERIFY)?;
    Ok(Accepted(service.request_verification(&tenant, &principal).await?))
}

/// Get one audit entry.
///
/// Requires `audit.read` at the unit of the record that changed (at depth `own`: an entry of a
/// change you made); otherwise 404 as if it did not exist.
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
        (status = 404, description = "No entry has this id that you may read; code `audit.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry(
    State(service): State<Arc<AuditService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<AuditEntryResponse>, Error> {
    principal.may_attempt(&AUDIT_READ)?;
    Ok(Data { data: service.get(&tenant, &principal, id).await?.into() })
}

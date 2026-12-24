//! Reading approval requests: the stored row, its view, lists and pages.

use super::*;

/// A command an AI agent asked to run, or a request a module raised (`kind`), waiting for a person.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(as = ApprovalRequest)]
pub(crate) struct ApprovalView {
    pub id: Uuid,
    /// The command, e.g. `DELETE /api/v1/auth/roles/0190…` (an email address or phone number in the path reads `•••`;
    /// the full path is in `details`), or what a module asks.
    pub summary: String,
    /// What an AI agent's command would do: every query parameter and body field, read from exactly the bytes it
    /// must send again, secrets masked, never cut. Only in a single request (`GET /approvals/{id}`, MCP `get_approval`,
    /// the `202` and the decision's answer), and only to the credential that asked (or its owner in a session) and to
    /// people who may decide it, reaching as far as the agent; lists leave it out. `null` otherwise, for a module's
    /// request, or once cleared (30 days after the request expired, or when the account that asked, or a person the
    /// command names, was deleted).
    pub details: Option<ApprovalDetails>,
    /// What a module asks approval for, e.g. `auth.role_activation`; `null`: a command an AI agent asked to run.
    #[schema(example = json!(null))]
    pub kind: Option<String>,
    /// The module's record the request is about (e.g. the id of the role activation), with `kind`.
    pub reference: Option<String>,
    /// The user whose agent key asked.
    pub requested_by: Uuid,
    pub api_key_id: Option<Uuid>,
    /// `pending`, `approved`, `rejected`, `expired` or `used` (approved, then sent again: it ran, or was refused when
    /// it did).
    #[schema(example = "pending")]
    pub status: String,
    /// Any of these permissions may approve it.
    pub permissions: Vec<String>,
    pub decided_by: Option<Uuid>,
    pub decided_at: Option<Timestamp>,
    /// Why it was rejected; `null` again 30 days after the request expired.
    pub reason: Option<String>,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    /// Where to look at it and decide.
    pub url: String,
}

/// Every column of the view but `details` (the work inbox counts often and needs no details).
pub(super) const COLUMNS: [&str; 13] = [
    "kind",
    "reference",
    "id",
    "summary",
    "requested_by",
    "api_key_id",
    "status",
    "permissions",
    "decided_by",
    "decided_at",
    "reason",
    "expires_at",
    "created_at",
];

/// [`COLUMNS`] and `details`.
pub(super) const DETAILED: [&str; 14] = [
    "kind",
    "reference",
    "id",
    "summary",
    "requested_by",
    "api_key_id",
    "status",
    "permissions",
    "decided_by",
    "decided_at",
    "reason",
    "expires_at",
    "created_at",
    "details",
];

/// The view of a row read with [`DETAILED`].
pub(super) fn view(row: &sea_orm::QueryResult) -> Result<ApprovalView, Error> {
    let mut approval = brief(row)?;
    let details: Option<String> = row.try_get("", "details")?;
    // Không đọc được (dòng hỏng) thì coi như không có, không làm hỏng cả danh sách.
    approval.details = details.and_then(|text| serde_json::from_str(&text).ok());
    Ok(approval)
}

/// The view of a row read with [`COLUMNS`] (`details` left out).
pub(super) fn brief(row: &sea_orm::QueryResult) -> Result<ApprovalView, Error> {
    let id: Uuid = row.try_get("", "id")?;
    let permissions: String = row.try_get("", "permissions")?;
    let expires_at: Timestamp = row.try_get("", "expires_at")?;
    let mut status: String = row.try_get("", "status")?;
    if status == "pending" && expires_at <= Timestamp::now() {
        status = "expired".to_owned();
    }
    Ok(ApprovalView {
        id,
        summary: row.try_get("", "summary")?,
        details: None,
        kind: row.try_get("", "kind")?,
        reference: row.try_get("", "reference")?,
        requested_by: row.try_get("", "requested_by")?,
        api_key_id: row.try_get("", "api_key_id")?,
        status,
        permissions: serde_json::from_str(&permissions).unwrap_or_default(),
        decided_by: row.try_get("", "decided_by")?,
        decided_at: row.try_get("", "decided_at")?,
        reason: row.try_get("", "reason")?,
        expires_at,
        created_at: row.try_get("", "created_at")?,
        url: format!("{}/kernel/approvals/{id}", crate::http::API_PREFIX),
    })
}

pub(super) async fn find_view(tenant: &TenantContext, id: Uuid) -> Result<ApprovalView, Error> {
    find_view_on(tenant, id, false).await
}

/// Request `id` as `principal` may read it: `None` when they may not see it ([`may_see`]); `details` only when they
/// may read them ([`show_details`]), with the names of the records in them `principal` may see. `latest`: read what was just committed (right after a decision).
pub(super) async fn view_for(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    latest: bool,
) -> Result<Option<ApprovalView>, Error> {
    let mut approval = find_view_on(tenant, id, latest).await?;
    if !may_see(principal, &approval) {
        return Ok(None);
    }
    let requester = requester_of(tenant, id).await?;
    show_details(state, tenant, principal, &mut approval, requester.as_deref()).await?;
    if let Some(details) = &mut approval.details {
        super::labels::name_records(state, tenant, principal, details).await;
    }
    Ok(Some(approval))
}

/// Like [`find_view`], read through the write connection: right after recording a request (a read replica may
/// lag behind).
pub(super) async fn find_view_latest(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<ApprovalView, Error> {
    find_view_on(tenant, id, true).await
}

async fn find_view_on(
    tenant: &TenantContext,
    id: Uuid,
    latest: bool,
) -> Result<ApprovalView, Error> {
    let select = SqlQuery::select()
        .columns(DETAILED)
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = if latest {
        tenant.database().write().query_one(&select).await?
    } else {
        tenant.database().read().query_one(&select).await?
    };
    row.as_ref().map(view).transpose()?.ok_or_else(|| not_found(id))
}

/// The agent's reach kept with request `id` (`None` for a request recorded before it was kept).
pub(super) async fn requester_of(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<Option<String>, Error> {
    let select = SqlQuery::select()
        .column(Alias::new("requester"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = tenant.database().read().query_one(&select).await?;
    Ok(match row {
        Some(row) => row.try_get("", "requester")?,
        None => None,
    })
}

/// [`requester_of`] for several requests at once.
pub(super) async fn requesters_of(
    tenant: &TenantContext,
    ids: impl Iterator<Item = Uuid>,
) -> Result<std::collections::HashMap<Uuid, Option<String>>, Error> {
    let select = SqlQuery::select()
        .columns(["id", "requester"].map(Alias::new))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).is_in(ids))
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await?;
    rows.iter().map(|row| Ok((row.try_get("", "id")?, row.try_get("", "requester")?))).collect()
}

pub(super) fn not_found(id: Uuid) -> Error {
    Error::not_found("kernel.approval_not_found", "There is no approval request `{id}` for you.")
        .with_param("id", id)
}

pub(super) const STATUSES: [&str; 5] = ["pending", "approved", "rejected", "expired", "used"];

/// One page of the requests the caller may see, by ID (newest first unless `order=asc`); `status` filters by
/// status. Status and paging problems come back in one 422. Who may see a request is filtered in SQL
/// ([`visible_to`], keyset on the indexes `(tenant_id, id)` / `(tenant_id, status, id)`) and checked again per
/// row; the scan per request is bounded, so a page may be shorter than `limit` (even empty) while
/// `next_cursor` is set (see `fetch_statement_page_filtered`).
pub(crate) async fn page_for(
    tenant: &TenantContext,
    principal: &Principal,
    status: Option<&str>,
    page: Result<crate::pagination::PageRequest, Error>,
) -> Result<crate::pagination::Page<ApprovalView>, Error> {
    use crate::pagination::{fetch_statement_page_filtered, try_map_page, with_filter_problems};
    use sea_orm::sea_query::IntoColumnRef as _;
    let mut problems = Vec::new();
    if status.is_some_and(|status| !STATUSES.contains(&status)) {
        problems.push(FieldError::new(
            "status",
            "invalid",
            "must be `pending`, `approved`, `rejected`, `expired` or `used`",
        ));
    }
    let page = with_filter_problems(problems, page)?;
    // Danh sách không mang `details` (tới 32 KiB mỗi dòng, và cần xét phạm vi người xem từng dòng): xem từng yêu cầu.
    let mut select = SqlQuery::select()
        .columns(COLUMNS)
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    // `expired`: `pending` đã quá hạn (xem `view`), hay yêu cầu module đã rút (`withdraw` lưu `expired`).
    match status {
        Some("pending") => {
            select
                .and_where(Expr::col(Alias::new("status")).eq("pending"))
                .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()));
        }
        Some("expired") => {
            select.cond_where(
                sea_orm::sea_query::Condition::any()
                    .add(Expr::col(Alias::new("status")).eq("expired"))
                    .add(
                        sea_orm::sea_query::Condition::all()
                            .add(Expr::col(Alias::new("status")).eq("pending"))
                            .add(Expr::col(Alias::new("expires_at")).lte(Timestamp::now())),
                    ),
            );
        }
        Some(status) => {
            select.and_where(Expr::col(Alias::new("status")).eq(status));
        }
        None => {}
    }
    select.cond_where(visible_to(principal));
    let rows = fetch_statement_page_filtered(
        select,
        Alias::new("id").into_column_ref(),
        |row| Ok(row.try_get("", "id")?),
        |row| Ok(may_see(principal, &brief(row)?)),
        &page,
        tenant.database().read(),
    )
    .await?;
    try_map_page(rows, brief)
}

/// Requests the caller may see, newest first, at most 200 (the work inbox's own count); `status` filters by
/// status.
pub(crate) async fn list_for(
    tenant: &TenantContext,
    principal: &Principal,
    status: Option<&str>,
) -> Result<Vec<ApprovalView>, Error> {
    if status.is_some_and(|status| !STATUSES.contains(&status)) {
        return Err(Error::validation(vec![FieldError::new(
            "status",
            "invalid",
            "must be `pending`, `approved`, `rejected`, `expired` or `used`",
        )]));
    }
    // Lọc người xem trong SQL (`visible_to`, như trang danh sách): đọc 500 dòng mới nhất của khách rồi mới lọc trong bộ
    // nhớ thì 500 yêu cầu mới hơn mà người gọi không thấy (một agent lặp mãi một lệnh) che hết yêu cầu của họ.
    let mut select = SqlQuery::select()
        .columns(COLUMNS)
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(visible_to(principal))
        .order_by(Alias::new("id"), Order::Desc)
        .limit(500)
        .to_owned();
    if status == Some("pending") {
        // Hộp việc đếm thường xuyên: chỉ đọc dòng còn chờ và còn hạn.
        select
            .and_where(Expr::col(Alias::new("status")).eq("pending"))
            .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()));
    }
    let rows = tenant.database().read().query_all(&select).await?;
    let mut found = Vec::new();
    for row in &rows {
        let approval = brief(row)?;
        if may_see(principal, &approval) && status.is_none_or(|status| status == approval.status) {
            found.push(approval);
        }
        if found.len() == 200 {
            break;
        }
    }
    Ok(found)
}

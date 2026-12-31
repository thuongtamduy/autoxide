//! Reading approval requests: the stored row, its view, lists and pages.

use super::*;

/// A command an AI agent asked to run, or a request a module raised (`kind`), waiting for a person.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(as = ApprovalRequest)]
pub(crate) struct ApprovalView {
    pub id: Uuid,
    /// The command, e.g. `DELETE /api/v1/auth/roles/0190…` (an email address or phone number in the path reads `•••`;
    /// the full path is in `details`) or `MCP <module>.<tool>`, or what a module asks.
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
    /// The user whose agent key asked, or who was signed in to the MCP client that did.
    pub requested_by: Uuid,
    pub api_key_id: Option<Uuid>,
    /// `pending`, `approved`, `rejected`, `expired` (nobody decided in time, or an AI agent's command was approved but
    /// not sent again in time, or not before the person who approved it lost the right to) or `used` (approved, then sent
    /// again: it ran, or was refused when it did).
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
    let kind: Option<String> = row.try_get("", "kind")?;
    let mut status: String = row.try_get("", "status")?;
    // Lệnh của agent đã duyệt mà quá hạn thì không dùng được nữa (`consume`): đọc là `expired`, agent biết phải xin lại.
    // Yêu cầu do module tạo thì quyết định đã có hiệu lực, hạn chỉ là hạn chờ quyết: vẫn `approved`.
    let lapses = status == "pending" || (status == "approved" && kind.is_none());
    if lapses && expires_at <= Timestamp::now() {
        status = "expired".to_owned();
    }
    Ok(ApprovalView {
        id,
        summary: row.try_get("", "summary")?,
        details: None,
        kind,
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

/// A stored request, and the agent's reach kept with it (`requester`; `None` for a request recorded before it was
/// kept, or a module's request that names no reach).
//
// Hai thứ luôn đọc từ CÙNG một dòng của cùng một câu: thiếu phạm vi nghĩa là "yêu cầu cũ, không so phạm vi", nên đọc phạm vi
// bằng câu riêng mà bản sao trễ chưa có dòng đó thì quản lý một nhánh lại duyệt được lệnh phạm vi cả khách.
pub(super) struct Stored {
    pub approval: ApprovalView,
    pub requester: Option<String>,
    /// The command runs while the tenant is read-only. Never for a module's request.
    pub while_read_only: bool,
}

/// Request `id` as `principal` may read it: `None` when they may not see it ([`may_see`]); `details` only when they
/// may read them ([`show_details`]), with the names of the records in them `principal` may see.
pub(super) async fn view_for(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Option<ApprovalView>, Error> {
    let Stored { mut approval, requester, .. } = find(tenant, id, false).await?;
    if !may_see(principal, &approval) {
        return Ok(None);
    }
    show_details(state, tenant, principal, &mut approval, requester.as_deref()).await?;
    if let Some(details) = &mut approval.details {
        super::labels::name_records(state, tenant, principal, details).await;
    }
    Ok(Some(approval))
}

/// The view of request `id`, read through the write connection: right after recording it (a read replica may lag
/// behind).
pub(super) async fn find_view_latest(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<ApprovalView, Error> {
    Ok(find(tenant, id, true).await?.approval)
}

/// Request `id`; `latest`: through the write connection, for a decision or what was just written. No such request: 404.
pub(super) async fn find(tenant: &TenantContext, id: Uuid, latest: bool) -> Result<Stored, Error> {
    let database = tenant.database();
    find_on(if latest { database.write() } else { database.read() }, tenant, id).await
}

/// [`find`] on `connection`: the transaction that just changed the request.
pub(super) async fn find_on<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<Stored, Error> {
    let select = SqlQuery::select()
        .columns(DETAILED)
        .columns(["requester", "while_read_only"])
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = connection.query_one(&select).await?.ok_or_else(|| not_found(id))?;
    Ok(Stored {
        approval: view(&row)?,
        requester: row.try_get("", "requester")?,
        while_read_only: row.try_get("", "while_read_only")?,
    })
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
    // `expired`: `pending`, hay lệnh agent đã duyệt, mà quá hạn (cùng luật với `brief`), hay dòng lưu sẵn `expired` (yêu cầu
    // module đã rút, lượt duyệt mà người duyệt đã mất quyền…).
    let of_agent = || Expr::col(Alias::new("kind")).is_null();
    match status {
        Some("pending") => {
            select
                .and_where(Expr::col(Alias::new("status")).eq("pending"))
                .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()));
        }
        Some("approved") => {
            select.and_where(Expr::col(Alias::new("status")).eq("approved")).cond_where(
                Condition::any()
                    .add(of_agent().not())
                    .add(Expr::col(Alias::new("expires_at")).gt(Timestamp::now())),
            );
        }
        Some("expired") => {
            let lapses = Condition::any().add(Expr::col(Alias::new("status")).eq("pending")).add(
                Condition::all()
                    .add(Expr::col(Alias::new("status")).eq("approved"))
                    .add(of_agent()),
            );
            select.cond_where(
                Condition::any().add(Expr::col(Alias::new("status")).eq("expired")).add(
                    Condition::all()
                        .add(lapses)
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

/// Up to [`PENDING_PAGE`] requests waiting now that the caller may see, newest first, with the reach of who asked
/// (`requester`); `before`: older than this request.
//
// Phạm vi của người xin đọc CÙNG câu: đọc riêng thì bản sao trễ có thể thiếu dòng, mà thiếu phạm vi nghĩa là "yêu cầu cũ, phủ".
pub(super) async fn pending_page(
    tenant: &TenantContext,
    principal: &Principal,
    before: Option<Uuid>,
) -> Result<Vec<(ApprovalView, Option<String>)>, Error> {
    let mut select = SqlQuery::select()
        .columns(COLUMNS)
        .column("requester")
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()))
        .cond_where(visible_to(principal))
        .order_by(Alias::new("id"), Order::Desc)
        .limit(PENDING_PAGE)
        .to_owned();
    if let Some(before) = before {
        select.and_where(Expr::col(Alias::new("id")).lt(before));
    }
    let rows = tenant.database().read().query_all(&select).await?;
    rows.iter().map(|row| Ok((brief(row)?, row.try_get("", "requester")?))).collect()
}

/// Rows of one [`pending_page`].
pub(super) const PENDING_PAGE: u64 = 500;

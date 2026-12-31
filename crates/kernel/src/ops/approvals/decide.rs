//! Deciding an approval request (approve or reject): the service REST (`POST /approvals/{id}/approve` | `/reject`)
//! and the MCP tool `decide_approval` share. Approving through MCP is refused: a program sends every MCP call, so an
//! approval there would be the AI confirming itself.

use super::*;

// Tên việc trong lỗi xác nhận lại khi duyệt lệnh của agent không khai permission nào.
const AGENT_COMMAND: &str = "kernel.approvals.agent_command";

/// The longest the answer to a recorded decision waits for the names of its records.
const NAMING: std::time::Duration = std::time::Duration::from_secs(3);

/// Approves request `id`. See [`decide`].
pub(super) async fn approve(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<ApprovalView, Error> {
    decide(state, tenant, principal, id, "approved", None).await
}

/// Rejects request `id` with `reason` (1 to 500 characters once trimmed, shown to the agent). See [`decide`].
pub(super) async fn reject(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    reason: Option<&str>,
) -> Result<ApprovalView, Error> {
    // Kiểm `reason` (422) nằm trong `decide`, SAU mọi kiểm quyền: người không được quyết nhận 403/404 như khi duyệt,
    // không biết được gì từ lỗi của thân request.
    decide(state, tenant, principal, id, "rejected", Some(reason.unwrap_or_default())).await
}

/// Records the decision `status` (`approved` / `rejected`) of the person `principal` on request `id`, once, while it is
/// pending (event `kernel.approval_decided` in the same transaction); the request as it now is.
async fn decide(
    state: &ApprovalsState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    status: &str,
    reason: Option<&str>,
) -> Result<ApprovalView, Error> {
    // API key, client OAuth hay agent không bao giờ duyệt: từ chối trước khi tìm bản ghi, để câu trả lời không
    // phụ thuộc `id` (không dò được yêu cầu nào tồn tại) và khớp tài liệu (operation chỉ khai `bearer`).
    if !decides_at_all(principal) {
        return Err(Error::forbidden(
            "kernel.approval_session_required",
            "Only a person signed in with a session decides an approval request, not an API key or an agent.",
        ));
    }
    // Lệnh qua MCP do chương trình gửi, kể cả khi mang phiên của người: duyệt ở đó là AI tự duyệt lệnh AI xin, bước duyệt
    // thành vô nghĩa. Áp cho MỌI yêu cầu (cả lệnh key agent xin qua REST, cả yêu cầu do module tạo). Từ chối không mở gì
    // nên vẫn được. Cũng xét trước khi tìm bản ghi, như trên.
    if status == "approved" && principal.via_mcp() {
        return Err(Error::forbidden(
            "kernel.approval_outside_mcp",
            "Nobody approves through MCP, whoever is signed in: the person opens the request in the app and approves it \
             there (`POST /api/v1/kernel/approvals/{id}/approve`).",
        )
        .with_param("id", id));
    }
    // Quyết định dựa trên dòng này (kể cả phạm vi của agent): đọc bản vừa commit, một câu.
    let Stored { approval, requester, while_read_only } = find(tenant, id, true).await?;
    if !may_see(principal, &approval) {
        return Err(not_found(id));
    }
    if approval.kind.is_some() && approval.requested_by == principal.user_id() {
        return Err(Error::forbidden(
            "kernel.approval_self",
            "You asked for this yourself: another person holding {permissions} decides.",
        )
        .with_param("permissions", approval.permissions.join(", ")));
    }
    if !decides_from_here(principal, &approval) {
        return Err(Error::forbidden(
            "kernel.approval_members_only",
            "Only a person of this workspace, signed in to it directly, decides this request.",
        ));
    }
    if !may_decide(principal, &approval) {
        return Err(Error::forbidden(
            "kernel.approval_forbidden",
            "Only a person holding one of the command's permissions decides: {permissions}.",
        )
        .with_param("permissions", approval.permissions.join(", ")));
    }
    let catalog = state.permissions.as_ref();
    // Cây tổ chức cũng đọc bản vừa commit (đơn vị vừa chuyển nhánh).
    let latest = tenant.reading_latest();
    if let Some(permission) =
        uncovered(catalog, &latest, principal, &approval, requester.as_deref()).await?
    {
        return Err(Error::forbidden(
            "kernel.approval_out_of_scope",
            "This was asked with `{permission}`, which you lack or hold over a narrower part of the organization (what is \
             held at the tenant's root, you must hold at the root too). Someone who holds everything it was asked \
             with, at least as widely, decides.",
        )
        .with_param("permission", permission));
    }
    // Route và tool duyệt chạy cả khi khách chỉ đọc (đánh dấu `allowed_while_read_only`), nên luật nằm ở đây, chung cho mọi
    // đường: chỉ duyệt được lệnh mà khách chỉ đọc vẫn chạy. Lệnh khác, và yêu cầu do module tạo (quyết định làm module đổi dữ
    // liệu), thì từ chối TRƯỚC khi ghi: yêu cầu vẫn chờ, khách ghi lại được là duyệt được. Từ chối thì luôn được: nó không mở gì,
    // và là cách duy nhất chặn một lệnh không mong muốn trước khi khách ghi lại được. Không cấp quyền chạy: lúc gửi lại, lệnh vẫn
    // qua đúng lớp kiểm chỉ đọc như gọi thẳng. Yêu cầu không còn chờ thì để câu ghi dưới đây nói (409).
    // Sau mọi kiểm quyền: người không được quyết không biết gì thêm. Trước step-up: không bắt xác nhận lại cho một việc chưa làm được.
    if status == "approved"
        && approval.status == "pending"
        && !while_read_only
        && tenant.read_only()
    {
        return Err(crate::tenancy::errors::tenant_read_only());
    }
    // Yêu cầu do module tạo trao quyền hay cho lệnh rủi ro chạy: người duyệt xác nhận lại danh tính (step-up).
    if approval.kind.is_some()
        && let Some(permission) = approval.permissions.iter().find(|name| principal.allows(name))
    {
        principal.require_fresh_named(permission)?;
    }
    // Lệnh của agent: duyệt là cho một chương trình làm lệnh đó — chương trình (API key, client OAuth) không bao giờ bị
    // hỏi xác nhận lại, nên lần duyệt là chỗ duy nhất một người xác nhận. Đòi người duyệt vừa xác nhận lại (step-up) cho
    // MỌI lệnh, không chỉ lệnh có permission `destructive` / `money`: lệnh trao quyền (`PUT /users/{id}/roles` với
    // role `admin`…) chỉ mang permission thường, kernel không biết lệnh nào trao quyền rủi ro cao. Từ chối không mở gì
    // nên không đòi.
    if approval.kind.is_none() && status == "approved" {
        let name = approval.permissions.first().map_or(AGENT_COMMAND, String::as_str);
        principal.require_fresh_named(name)?;
    }
    let reason = reason.map(valid_reason).transpose()?;
    let reason_text = reason.clone();
    let typed = reason.is_some();
    let decider = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
    let transaction = tenant.database().begin_write().await?;
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), status)
        .value(Alias::new("decided_by"), principal.user_id())
        .value(Alias::new("decided_at"), Timestamp::now())
        .value(Alias::new("reason"), reason)
        // Giữ quyền của người quyết LÚC NÀY (đã qua điều kiện membership của request này). Yêu cầu do module
        // tạo: module kiểm lại theo đúng quyền đó (`decider`), không dựng lại ngoài request. Lệnh của agent: lúc dùng cần
        // biết người duyệt vào khách bằng lối nào (`approver_still_decides`).
        .value(Alias::new("decider"), decider)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()))
        .to_owned();
    if transaction.execute(&update).await?.rows_affected() == 0 {
        transaction.rollback().await?;
        // Người khác vừa quyết, hay vừa quá hạn, sau lần đọc ở trên: đọc lại để nói đúng trạng thái bây giờ.
        let now = find(tenant, id, true).await?.approval;
        return Err(Error::conflict(
            "kernel.approval_decided",
            "Approval request `{id}` is not pending any more (it is `{status}`).",
        )
        .with_param("id", id)
        .with_param("status", now.status));
    }
    state
        .outbox
        .record(
            &crate::db::Raw::of(&transaction),
            tenant,
            Actor::from(principal),
            Some(format!("kernel.approval:{id}")),
            &ApprovalDecided {
                approval_id: id,
                status: status.to_owned(),
                requested_by: approval.requested_by,
                kind: approval.kind.clone(),
                reference: approval.reference.clone(),
                decided_by: Some(principal.user_id()),
                reason: reason_text,
            },
        )
        .await?;
    // Lý do là chữ tự do (có thể nêu người): hạn lưu như nội dung lệnh, kể cả khi khách chưa từng có lệnh nào của agent.
    if typed {
        personal::queue_cleanup(&crate::db::Raw::of(&transaction), tenant).await?;
    }
    // Đọc câu trả lời TRƯỚC khi commit, trên chính transaction này: commit rồi thì quyết định đã có hiệu lực, một lần đọc hỏng (vd
    // hết hạn chờ kết nối) mà trả lỗi là nói sai với người vừa quyết. Nội dung lệnh thì họ được xem: đã qua `may_decide` và
    // `uncovered` ở trên.
    let mut decided = find_on(&transaction, tenant, id).await?.approval;
    crate::database::commit(transaction, tenant.database().commits()).await?;
    // Tên bản ghi do module khác đọc: ngoài transaction (nó lấy kết nối riêng). Hỏng hay treo thì chỉ thiếu tên: chờ quá hạn của
    // request là lại trả lỗi cho một quyết định đã ghi.
    if let Some(details) = &mut decided.details {
        let naming = super::labels::name_records(state, tenant, principal, details);
        if tokio::time::timeout(NAMING, naming).await.is_err() {
            tracing::warn!(approval_id = %id, "naming the records of a decided request took too long");
        }
    }
    Ok(decided)
}

/// The reason of a rejection, trimmed: 1 to 500 characters.
fn valid_reason(reason: &str) -> Result<String, Error> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(Error::validation(vec![FieldError::new(
            "reason",
            "invalid",
            "must be 1 to 500 characters long",
        )]));
    }
    Ok(reason.to_owned())
}

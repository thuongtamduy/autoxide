//! The rows of the commands AI agents asked to run (`kernel_approval_requests` without `kind`): recording the request
//! the [`gate`](super::gate) answers `202` with, and using an approved one once. The gate itself only reads the
//! HTTP request and calls these.

use super::*;
use crate::access::CommandApproval;

/// The command an agent asked to run, as the gate read it.
pub(super) struct Asked<'a> {
    pub method: &'a Method,
    /// The full address, `/api/v1/<module>/…` with the query string.
    pub target: &'a str,
    pub schema: &'a details::BodySchema,
    /// The version of the record (or that there is none yet) the approval is bound to, shown to the person who decides.
    pub seen: Option<&'a version::Seen>,
    /// The exact bytes of the body (the approved command must send them again).
    pub body: &'a [u8],
    /// Any of these permissions may approve it.
    pub permissions: &'a [String],
    /// The agent's reach, kept for the person who decides ([`requester_snapshot`]).
    pub requester: String,
    /// HMAC of method, address, `If-Match`, `If-None-Match` and body (see the gate).
    pub hash: &'a str,
}

/// The pending approval request for `asked` by `principal` (an agent): the one still waiting for the same command
/// and credential, or a new one (24 hours). Two simultaneous sends of the same command get the same request.
pub(super) async fn ask(
    tenant: &TenantContext,
    principal: &Principal,
    asked: Asked<'_>,
) -> Result<Uuid, Error> {
    let (api_key, hash, target) = (principal.credential_id(), asked.hash, asked.target);
    expire_stale(tenant, principal.user_id(), api_key, hash).await?;
    let id = match pending_of(tenant, principal.user_id(), api_key, hash).await? {
        Some(id) => id,
        None => {
            let id = Uuid::now_v7();
            let now = Timestamp::now();
            let (path, query) =
                target.split_once('?').map_or((target, None), |(path, query)| (path, Some(query)));
            // Cột `summary` dài 600 ký tự: đường dẫn dài hơn bị cắt (theo ký tự, không cắt giữa ký tự nhiều byte), đánh
            // dấu `…`; đường dẫn đầy đủ nằm trong `details` (`@path`).
            // Email / số điện thoại trong đường dẫn cũng chỉ nằm trong `details`: `summary` giữ mãi làm dấu vết việc duyệt, và
            // hiện cho cả người không được đọc nội dung lệnh.
            let hidden = mention::path_without_people(path);
            let line = format!("{} {}", asked.method, hidden.as_deref().unwrap_or(path));
            let cut = line.chars().count() > 600;
            let summary: String =
                if cut { line.chars().take(599).chain(['…']).collect() } else { line };
            // Dựng từ CHÍNH byte vừa băm: lệnh chỉ chạy lại được với đúng các byte này, nên người duyệt thấy đúng lệnh sẽ chạy.
            let shown = details::Shown {
                path: (cut || hidden.is_some()).then_some(path),
                seen: asked.seen,
                query,
            };
            let details = details::build(asked.schema, &shown, asked.body)?;
            let details = serde_json::to_string(&details).map_err(Error::internal)?;
            let insert = SqlQuery::insert()
                .into_table(Alias::new(TABLE))
                .columns([
                    "id",
                    "tenant_id",
                    "requested_by",
                    "api_key_id",
                    "summary",
                    "details",
                    "body_hash",
                    "permissions",
                    "requester",
                    "status",
                    "expires_at",
                    "created_at",
                ])
                .values_panic([
                    id.into(),
                    tenant.id().as_uuid().into(),
                    principal.user_id().into(),
                    api_key.into(),
                    summary.into(),
                    details.into(),
                    hash.to_owned().into(),
                    serde_json::to_string(asked.permissions).map_err(Error::internal)?.into(),
                    asked.requester.into(),
                    "pending".into(),
                    (now + SignedDuration::from_hours(LIFETIME_HOURS)).into(),
                    now.into(),
                ])
                .to_owned();
            let id = match tenant.database().write().execute(&insert).await {
                Ok(_) => {
                    tracing::info!(approval_id = %id, "command of an agent waits for approval");
                    id
                }
                // Hai request song song cùng lệnh: chỉ mục duy nhất (một dòng `pending` cho mỗi lệnh và credential,
                // kể cả khi không có credential: chỉ mục riêng cho nhánh NULL, xem migration m0003)
                // để một bên thắng; bên thua nhận lại yêu cầu của bên thắng. Bên thắng quá hạn đúng giữa chừng
                // (không đọc lại được): đánh `expired` rồi thử thêm một lần.
                Err(error)
                    if matches!(
                        error.sql_err(),
                        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
                    ) =>
                {
                    match pending_of(tenant, principal.user_id(), api_key, hash).await? {
                        Some(found) => found,
                        None => {
                            expire_stale(tenant, principal.user_id(), api_key, hash).await?;
                            match tenant.database().write().execute(&insert).await {
                                Ok(_) => id,
                                Err(_) => pending_of(tenant, principal.user_id(), api_key, hash)
                                    .await?
                                    .ok_or_else(|| {
                                        Error::unavailable(
                                            "kernel.approval_busy",
                                            "The approval request for this command is changing; send it again.",
                                        )
                                    })?,
                            }
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            };
            // Hạn lưu của `details`: job dọn của khách (một job chờ mỗi khách).
            let write = crate::db::Raw::of(tenant.database().write());
            personal::queue_cleanup(&write, tenant).await?;
            id
        }
    };
    Ok(id)
}

/// The command's own rows (not a module's request) of this credential, in the shape the lookups below share.
fn same_command(
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> sea_orm::sea_query::Condition {
    let same_credential = match credential {
        Some(id) => Expr::col(Alias::new("api_key_id")).eq(id),
        None => Expr::col(Alias::new("api_key_id")).is_null(),
    };
    sea_orm::sea_query::Condition::all()
        .add(Expr::col(Alias::new("requested_by")).eq(user_id))
        .add(same_credential)
        .add(Expr::col(Alias::new("body_hash")).eq(hash))
        .add(Expr::col(Alias::new("kind")).is_null())
}

/// Marks as `expired` the old waiting request for this command that ran out of time, so that a new one may be
/// recorded (the unique index covers `pending` rows only).
async fn expire_stale(
    tenant: &TenantContext,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> Result<(), Error> {
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "expired")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(user_id, credential, hash))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).lte(Timestamp::now()))
        .to_owned();
    tenant.database().write().execute(&update).await?;
    Ok(())
}

/// The request of this command that still waits for a person, if any (read through the write connection: it may
/// have been recorded a moment ago).
async fn pending_of(
    tenant: &TenantContext,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
) -> Result<Option<Uuid>, Error> {
    let select = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(user_id, credential, hash))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    Ok(match row {
        Some(row) => Some(row.try_get("", "id")?),
        None => None,
    })
}

/// An approval that was just used.
pub(super) struct Used {
    /// The agent as it asked ([`requester_snapshot`]); empty for an older request.
    pub requester: String,
    pub approval: CommandApproval,
    pub approver: Approver,
}

/// Uses approval `id` for the command with hash `hash` of `user_id` through `credential`: once, within the
/// deadline, and only while the person who approved it could still approve it ([`approver_still_decides`]; 409
/// `kernel.approval_approver_revoked` otherwise, and the approval expires for good). The agent's reach kept when it asked
/// (`requester`, empty for an older request) and who approved it, when it could be used (a conditional update: of two
/// simultaneous sends only one gets through).
pub(super) async fn consume(
    tenant: &TenantContext,
    id: Uuid,
    user_id: Uuid,
    credential: Option<Uuid>,
    hash: &str,
    authenticator: Option<&dyn crate::access::Authenticator>,
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<Option<Used>, Error> {
    // Chỉ đúng credential đã xin (API key / grant OAuth): key agent khác của cùng người không dùng được bản đã duyệt.
    let usable = || {
        same_command(user_id, credential, hash)
            .add(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .add(Expr::col(Alias::new("id")).eq(id))
            .add(Expr::col(Alias::new("status")).eq("approved"))
            .add(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()))
    };
    // Kết nối ghi: vừa duyệt xong thì bản sao đọc có thể chưa có. Các cột đọc ở đây không đổi sau khi đã duyệt.
    let select = SqlQuery::select()
        .columns(COLUMNS)
        .columns(["requester", "decider"])
        .from(Alias::new(TABLE))
        .cond_where(usable())
        .to_owned();
    let Some(row) = tenant.database().write().query_one(&select).await? else { return Ok(None) };
    let request = brief(&row)?;
    let requester: Option<String> = row.try_get("", "requester")?;
    let decider: Option<String> = row.try_get("", "decider")?;
    let approved_by = request
        .decided_by
        .ok_or_else(|| Error::internal("an approved command names nobody who approved it"))?;
    // Hỏi TRƯỚC khi dùng: hỏi lỗi (database của module tài khoản) thì lượt duyệt còn nguyên, agent gửi lại được.
    let Some(approver) = approver_still_decides(
        authenticator,
        catalog,
        tenant,
        &request,
        requester.as_deref(),
        decider.as_deref(),
    )
    .await?
    else {
        // Hết hiệu lực hẳn, không chờ người đó có lại quyền: agent được bảo xin lượt khác, hai lượt cho một ý định thì
        // lệnh chạy hai lần.
        let expire = SqlQuery::update()
            .table(Alias::new(TABLE))
            .value(Alias::new("status"), "expired")
            .cond_where(usable())
            .to_owned();
        // Không còn lượt nào để huỷ: lần gửi khác vừa dùng nó (lệnh có thể ĐÃ chạy) hay vừa huỷ. Không nói "chưa làm gì".
        if tenant.database().write().execute(&expire).await?.rows_affected() == 0 {
            return Ok(None);
        }
        return Err(Error::conflict(
            "kernel.approval_approver_revoked",
            "Nothing was done: the person who approved this command can no longer approve it (their account is \
             locked or gone, or they lost a permission it needs). Ask again: send the command without \
             `Autoxide-Approval`, and someone who may approve it now decides.",
        ));
    };
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "used")
        .cond_where(usable())
        .to_owned();
    if tenant.database().write().execute(&update).await?.rows_affected() != 1 {
        return Ok(None);
    }
    let approval = CommandApproval {
        id,
        approved_by,
        requested_at: request.created_at,
        from_outside: matches!(approver, Approver::Outside(_)),
    };
    Ok(Some(Used { requester: requester.unwrap_or_default(), approval, approver }))
}

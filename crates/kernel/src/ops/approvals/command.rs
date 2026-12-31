//! The rows of the commands AI agents asked to run (`kernel_approval_requests` without `kind`): recording the request
//! the [`gate`](super::gate) answers `202` with (or an MCP tool, [`over_mcp`](super::over_mcp)), and using an approved
//! one once. The callers only read the command and call these.

use super::*;
use crate::access::CommandApproval;

/// The command an agent asked to run, as the gate read it.
pub(super) struct Asked<'a> {
    pub what: What<'a>,
    pub schema: &'a details::BodySchema,
    /// The exact bytes of the body (the approved command must send them again); the arguments of a tool.
    pub body: &'a [u8],
    /// Any of these permissions may approve it.
    pub permissions: &'a [String],
    /// The agent's reach, kept for the person who decides ([`requester_snapshot`]).
    pub requester: String,
    /// HMAC of the whole command ([`hashed`](super::hashed)).
    pub hash: &'a str,
    /// The command runs while the tenant is read-only (its route or tool is marked), so it can be approved then too.
    pub while_read_only: bool,
}

/// Which command is asked.
pub(super) enum What<'a> {
    Rest {
        method: &'a Method,
        /// The full address, `/api/v1/<module>/…` with the query string.
        target: &'a str,
        /// The version of the record (or that there is none yet) the approval is bound to, shown to the person who
        /// decides.
        seen: Option<&'a version::Seen>,
    },
    /// The MCP tool `<module>.<name>`.
    Tool(&'a str),
}

impl What<'_> {
    /// The line that names the command, kept for good, and its details read from `body`.
    fn shown(
        &self,
        schema: &details::BodySchema,
        body: &[u8],
    ) -> Result<(String, ApprovalDetails), Error> {
        let (method, target, seen) = match *self {
            What::Rest { method, target, seen } => (method, target, seen),
            What::Tool(name) => {
                let details = details::build(schema, &details::Shown::default(), body)?;
                return Ok((format!("MCP {name}"), details));
            }
        };
        let (path, query) =
            target.split_once('?').map_or((target, None), |(path, query)| (path, Some(query)));
        // Cột `summary` dài 600 ký tự: đường dẫn dài hơn bị cắt (theo ký tự, không cắt giữa ký tự nhiều byte), đánh
        // dấu `…`; đường dẫn đầy đủ nằm trong `details` (`@path`).
        // Email / số điện thoại trong đường dẫn cũng chỉ nằm trong `details`: `summary` giữ mãi làm dấu vết việc duyệt, và
        // hiện cho cả người không được đọc nội dung lệnh.
        let hidden = mention::path_without_people(path);
        let line = format!("{method} {}", hidden.as_deref().unwrap_or(path));
        let cut = line.chars().count() > 600;
        let summary = if cut { line.chars().take(599).chain(['…']).collect() } else { line };
        // Dựng từ CHÍNH byte vừa băm: lệnh chỉ chạy lại được với đúng các byte này, nên người duyệt thấy đúng lệnh sẽ chạy.
        let shown = details::Shown { path: (cut || hidden.is_some()).then_some(path), seen, query };
        Ok((summary, details::build(schema, &shown, body)?))
    }
}

/// The pending approval request for `asked` by `principal` (an agent): the one still waiting for the same command
/// and credential, or a new one (24 hours). Two simultaneous sends of the same command get the same request.
pub(super) async fn ask(
    tenant: &TenantContext,
    principal: &Principal,
    asked: Asked<'_>,
) -> Result<Uuid, Error> {
    // Lần đầu có thể thua một request song song mà yêu cầu của nó quá hạn đúng giữa chừng: thử thêm một lần.
    for _ in 0..2 {
        if let Some(id) = waiting_for(tenant, principal, &asked, None).await? {
            return Ok(id);
        }
    }
    pending_of(tenant, principal, asked.hash).await?.ok_or_else(busy)
}

/// The approval request of this command kept changing under the call.
pub(super) fn busy() -> Error {
    Error::unavailable(
        "kernel.approval_busy",
        "The approval request for this command is changing; send it again.",
    )
}

/// What an MCP call knew of its command when it came in: the latest identical request that had ended.
pub(super) struct Since(pub Option<Uuid>);

/// The request of `asked` that waits for a person: the one there is, or one recorded now. `None`: neither, look again. With
/// `since`, none is recorded either while an approval of the command waits to be used, or when one was used after that.
pub(super) async fn waiting_for(
    tenant: &TenantContext,
    principal: &Principal,
    asked: &Asked<'_>,
    since: Option<&Since>,
) -> Result<Option<Uuid>, Error> {
    expire_stale(tenant, principal, asked.hash).await?;
    if let Some(id) = pending_of(tenant, principal, asked.hash).await? {
        return Ok(Some(id));
    }
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let (summary, details) = asked.what.shown(asked.schema, asked.body)?;
    let details = serde_json::to_string(&details).map_err(Error::internal)?;
    let values: [sea_orm::Value; 13] = [
        id.into(),
        tenant.id().as_uuid().into(),
        principal.user_id().into(),
        principal.credential_id().into(),
        summary.into(),
        details.into(),
        asked.hash.to_owned().into(),
        serde_json::to_string(asked.permissions).map_err(Error::internal)?.into(),
        asked.requester.clone().into(),
        "pending".into(),
        (now + SignedDuration::from_hours(LIFETIME_HOURS)).into(),
        now.into(),
        asked.while_read_only.into(),
    ];
    let mut row = SqlQuery::select();
    row.exprs(values.map(Expr::val));
    // Điều kiện nằm TRONG câu ghi, không ghi rồi bỏ: người duyệt bấm và lời gọi giống hệt dùng lượt ngay trước câu này thì không
    // có dòng nào được ghi, nên không có yêu cầu thừa (lệnh chạy hai lần), và không bao giờ phải huỷ một dòng mà lời gọi khác đã cầm.
    // Postgres: lần duyệt chưa commit thì câu này còn thấy dòng cũ `pending`, cũng là "đã có".
    if let Some(Since(ended)) = since {
        let used = Expr::col(Alias::new("status")).eq("used");
        // `id` là UUIDv7, và một lệnh chỉ có yêu cầu mới sau khi yêu cầu trước đã xong: dùng sau `ended` là `id` lớn hơn.
        let used = match ended {
            Some(ended) => used.and(Expr::col(Alias::new("id")).gt(*ended)),
            None => used,
        };
        let open = Expr::col(Alias::new("status")).is_in(["pending", "approved"]);
        let known = recent(tenant, principal, asked.hash)
            .expr(Expr::val(1))
            .and_where(open.or(used))
            .to_owned();
        row.and_where(Expr::exists(known).not());
    }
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
            "while_read_only",
        ])
        .select_from(row)
        .map_err(Error::internal)?
        .to_owned();
    // Yêu cầu và job dọn nội dung của nó (một job chờ mỗi khách) cùng transaction: ghi được yêu cầu mà không xếp được job thì lần
    // gửi lại chỉ thấy yêu cầu đang chờ, không xếp nữa, và nội dung lệnh nằm lại quá hạn lưu.
    let transaction = tenant.database().begin_write().await?;
    match transaction.execute(&insert).await {
        Ok(written) if written.rows_affected() == 0 => {
            transaction.rollback().await?;
            return Ok(None);
        }
        Ok(_) => {}
        // Hai request song song cùng lệnh: chỉ mục duy nhất (một dòng `pending` cho mỗi lệnh và credential, kể cả khi không có
        // credential: chỉ mục riêng cho nhánh NULL, xem migration m0003) để một bên thắng; bên thua đọc lại.
        Err(error)
            if matches!(error.sql_err(), Some(sea_orm::SqlErr::UniqueConstraintViolation(_))) =>
        {
            transaction.rollback().await?;
            return pending_of(tenant, principal, asked.hash).await;
        }
        Err(error) => return Err(error.into()),
    }
    personal::queue_cleanup(&crate::db::Raw::of(&transaction), tenant).await?;
    transaction.commit().await?;
    tracing::info!(approval_id = %id, "command waits for approval");
    Ok(Some(id))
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
    principal: &Principal,
    hash: &str,
) -> Result<(), Error> {
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "expired")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(principal.user_id(), principal.credential_id(), hash))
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
    principal: &Principal,
    hash: &str,
) -> Result<Option<Uuid>, Error> {
    let select = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .cond_where(same_command(principal.user_id(), principal.credential_id(), hash))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("expires_at")).gt(Timestamp::now()))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    Ok(match row {
        Some(row) => Some(row.try_get("", "id")?),
        None => None,
    })
}

/// The oldest approval of this command that waits to be used (read through the write connection), for a caller that
/// does not name it (an MCP tool called again).
pub(super) async fn usable_of(
    tenant: &TenantContext,
    principal: &Principal,
    hash: &str,
) -> Result<Option<Uuid>, Error> {
    let select = recent(tenant, principal, hash)
        .column(Alias::new("id"))
        .and_where(Expr::col(Alias::new("status")).eq("approved"))
        .order_by(Alias::new("id"), Order::Asc)
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    row.map(|row| row.try_get("", "id").map_err(Error::from)).transpose()
}

/// How the latest identical command ended, when it was `used` or `rejected` within the last [`LIFETIME_HOURS`]: a caller
/// that never got the answer learns that the command may have run, or why it was rejected.
pub(super) async fn ended_before(
    tenant: &TenantContext,
    principal: &Principal,
    hash: &str,
) -> Result<Option<ApprovalView>, Error> {
    let select = recent(tenant, principal, hash)
        .columns(COLUMNS)
        .and_where(Expr::col(Alias::new("status")).is_in(["used", "rejected"]))
        .order_by(Alias::new("id"), Order::Desc)
        .to_owned();
    let row = tenant.database().write().query_one(&select).await?;
    row.map(|row| brief(&row)).transpose()
}

/// One request of this command and credential that has not run out of time.
//
// `id` là UUIDv7, yêu cầu sống đúng 24 giờ: chặn dưới theo `id` (rộng thêm một giờ cho đồng hồ lệch) để chỉ mục
// `(tenant_id, status, id)` chỉ đọc các dòng một ngày gần đây, dù bảng giữ yêu cầu cũ mãi. Đúng hạn hay chưa vẫn do `expires_at`.
fn recent(
    tenant: &TenantContext,
    principal: &Principal,
    hash: &str,
) -> sea_orm::sea_query::SelectStatement {
    let now = Timestamp::now();
    let oldest = now - SignedDuration::from_hours(LIFETIME_HOURS + 1);
    let millis =
        <u64 as TryFrom<i64>>::try_from(oldest.as_unix_micros() / 1000).unwrap_or_default();
    let first = uuid::Builder::from_unix_timestamp_millis(millis, &[0; 10]).into_uuid();
    SqlQuery::select()
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).gte(first))
        .cond_where(same_command(principal.user_id(), principal.credential_id(), hash))
        .and_where(Expr::col(Alias::new("expires_at")).gt(now))
        .limit(1)
        .to_owned()
}

/// Uses approval `id` for the command with hash `hash` that `principal` sends: once, within the
/// deadline, and only while the person who approved it could still approve it ([`approver_still_decides`]; 409
/// `kernel.approval_approver_revoked` otherwise, and the approval expires for good). Who the command runs as
/// ([`within_approved`]), when the approval could be used (a conditional update: of two simultaneous sends only one gets
/// through). An error leaves the approval as it was, except that one.
//
// Ghi `used` là việc CUỐI: mọi thứ còn có thể hỏng (hỏi quyền người duyệt, đọc cây tổ chức) nằm trước nó. Đánh dấu rồi mới hỏng
// thì lượt duyệt mất mà lệnh chưa chạy, người duyệt phải duyệt lại.
pub(super) async fn consume(
    tenant: &TenantContext,
    id: Uuid,
    principal: Principal,
    hash: &str,
    authenticator: Option<&dyn crate::access::Authenticator>,
    catalog: Option<&crate::access::PermissionCatalog>,
) -> Result<Option<Principal>, Error> {
    let (user_id, credential) = (principal.user_id(), principal.credential_id());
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
             `Autoxide-Approval` (over MCP: call the tool again), and someone who may approve it now decides.",
        ));
    };
    let approval = CommandApproval { id, approved_by, requested_at: request.created_at };
    let requester = requester.unwrap_or_default();
    let bounded =
        within_approved(tenant, principal, &requester, approver, approval, catalog).await?;
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "used")
        .cond_where(usable())
        .to_owned();
    if tenant.database().write().execute(&update).await?.rows_affected() != 1 {
        return Ok(None);
    }
    Ok(Some(bounded))
}

//! Approval requests a module raises itself: activating an eligible role, a command that needs two people,
//! a platform staff member asking to enter a tenant. The same table, list, work inbox and decision endpoints as the
//! commands of AI agents; the module learns the outcome from the event `kernel.approval_decided` (its `kind` and
//! `reference`). The person who asked never decides, and the person who decides confirms who they are (step-up).

use super::*;

/// A request a module raises.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewApproval {
    /// The module's kind of request, `<module>.<name>`, e.g. `auth.role_activation`.
    pub kind: &'static str,
    /// The module's record the request is about (at most 128 characters), e.g. the id of the activation. Always an id
    /// or a code, never an email address ([`raise`] refuses it) or a phone number: it is kept for good.
    pub reference: String,
    /// What is asked, for the person who decides (cut at 600 characters). Kept for good, as the record of what was
    /// decided: name records by their code rather than people. An email address or phone number in it is masked when
    /// that person is erased.
    pub summary: String,
    /// Who asks; they cannot decide it. Always the account that acted (`principal.user_id()`), never an id from a request
    /// body: data kept under an id without an account is deleted ([`PersonalData::people`](crate::privacy::PersonalData::people)).
    pub requested_by: Uuid,
    /// Any of these permissions decides it (at least one); with [`NewApproval::reach`], the person must hold every
    /// one of them the reach holds, as widely.
    pub permissions: Vec<String>,
    /// How long it waits for a decision.
    pub lifetime: crate::time::Duration,
    // Phạm vi người duyệt phải với tới (ảnh chụp `Principal`, như của agent): `None` — có permission ở đâu cũng được.
    requester: Option<String>,
    // Id đặt sẵn (vd id của bản ghi của module): ghi lại lần nữa thì `raise` không tạo yêu cầu thứ hai.
    id: Option<Uuid>,
}

impl NewApproval {
    /// A request of `kind` about `reference`, asked by `requested_by`, decided by a holder of one of
    /// `permissions`; it waits 24 hours.
    pub fn new(
        kind: &'static str,
        reference: impl Into<String>,
        summary: impl Into<String>,
        requested_by: Uuid,
        permissions: Vec<String>,
    ) -> Self {
        NewApproval {
            kind,
            reference: reference.into(),
            summary: summary.into(),
            requested_by,
            permissions,
            lifetime: crate::time::Duration::from_hours(LIFETIME_HOURS),
            requester: None,
            id: None,
        }
    }

    /// Uses `id` for the request (e.g. the id of the module's record), so raising it again — a job run twice — finds
    /// the one already there instead of adding a second.
    #[must_use]
    pub fn with_id(mut self, id: Uuid) -> Self {
        self.id = Some(id);
        self
    }

    /// The person who decides must hold every permission `reach` holds among `permissions`, at least as widely as
    /// `reach` (e.g. the unit of the record the command acts on), not merely somewhere: a branch manager does not
    /// approve for another branch.
    #[must_use]
    pub fn reach(mut self, reach: &Principal) -> Self {
        self.requester = serde_json::to_string(&reach.snapshot()).ok();
        self
    }
}

/// Records `approval` in the module's write transaction `connection` (with the change that needs it), returns the id
/// of the request. Its status, decision and expiry are read like an agent's request (`GET /api/v1/kernel/approvals`).
pub async fn raise<E: crate::db::Executor + ?Sized>(
    connection: &E,
    tenant: &TenantContext,
    approval: NewApproval,
) -> Result<Uuid, Error> {
    if approval.permissions.is_empty() {
        return Err(Error::internal(format!(
            "approval kind `{}` names no permission that decides it",
            approval.kind
        )));
    }
    if mention::holds_email(&approval.reference) {
        return Err(Error::internal(format!(
            "approval kind `{}`: `reference` must be an id or a code, not an email address",
            approval.kind
        )));
    }
    let connection = &crate::db::Via::of(connection);
    let id = approval.id.unwrap_or_else(Uuid::now_v7);
    if approval.id.is_some() {
        let exists = SqlQuery::select()
            .column(Alias::new("id"))
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        if connection.query_one(&exists).await?.is_some() {
            return Ok(id);
        }
    }
    let now = Timestamp::now();
    let expires_at = now + approval.lifetime;
    let insert = SqlQuery::insert()
        .into_table(Alias::new(TABLE))
        .columns([
            "id",
            "tenant_id",
            "requested_by",
            "summary",
            "body_hash",
            "permissions",
            "status",
            "kind",
            "reference",
            "requester",
            "expires_at",
            "created_at",
        ])
        .values_panic([
            id.into(),
            tenant.id().as_uuid().into(),
            approval.requested_by.into(),
            approval.summary.chars().take(600).collect::<String>().into(),
            // Không lệnh nào có băm rỗng: yêu cầu của module không bao giờ được "dùng" qua header của agent.
            String::new().into(),
            serde_json::to_string(&approval.permissions).map_err(Error::internal)?.into(),
            "pending".into(),
            approval.kind.into(),
            approval.reference.chars().take(128).collect::<String>().into(),
            approval.requester.into(),
            expires_at.into(),
            now.into(),
        ])
        .to_owned();
    connection.execute(&insert).await?;
    tracing::info!(approval_id = %id, kind = approval.kind, "approval requested");
    Ok(id)
}

/// Withdraws the module's request `id` while it waits (the person who asked cancelled the module's record): from now
/// on it reads as `expired` and can no longer be decided. Already decided: nothing changes.
pub async fn withdraw<E: crate::db::Executor + ?Sized>(
    connection: &E,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    let connection = &crate::db::Via::of(connection);
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("expires_at"), Timestamp::now())
        // Lưu `expired` (không chỉ dựa vào hạn): máy chủ có đồng hồ chậm vài giây cũng không duyệt được nữa.
        .value(Alias::new("status"), "expired")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("status")).eq("pending"))
        .and_where(Expr::col(Alias::new("kind")).is_not_null())
        .to_owned();
    connection.execute(&update).await?;
    Ok(())
}

/// The person who decided the module's request `id`, with the permissions they held WHEN they decided (the tenant's
/// guardrail and their membership conditions applied, as in that request): a module checks the decision against these,
/// not against what the person holds later or outside a request. `None`: not decided, not the module's kind of request
/// (`kind`), or decided before this was kept.
pub async fn decider<E: crate::db::Executor + ?Sized>(
    connection: &E,
    tenant: &TenantContext,
    kind: &str,
    id: Uuid,
) -> Result<Option<Principal>, Error> {
    let connection = &crate::db::Via::of(connection);
    let select = SqlQuery::select()
        .column(Alias::new("decider"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("kind")).eq(kind))
        .to_owned();
    let Some(row) = connection.query_one(&select).await? else { return Ok(None) };
    let Some(text) = row.try_get::<Option<String>>("", "decider")? else { return Ok(None) };
    let snapshot: crate::access::PrincipalSnapshot =
        serde_json::from_str(&text).map_err(Error::internal)?;
    Ok(Some(snapshot.restore()))
}
